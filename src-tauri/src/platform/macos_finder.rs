use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::dto::{FinderConnectionResultDto, FinderIntegrationAction, FinderIntegrationDto, FinderProviderDto};

use super::{FINDER_EXTENSION_BUNDLE_ID, NATIVE_DIAGNOSTICS, icon_operation_callback, zmanager_macos_finder_integration};

const INSTALLED_APP: &str = "/Applications/ZManager.app";
const FINDER_EXTENSION: &str = "/Contents/PlugIns/ZManagerFinderExtension.appex";
const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostStatus {
    this_copy: Option<String>,
    default_handler: Option<String>,
    handler_state: String,
    other_copies: Vec<String>,
    sandboxed: bool,
    test: Option<FinderConnectionResultDto>,
}

impl HostStatus {
    fn snapshot(self, providers: Option<Vec<FinderProviderDto>>, repair: Option<&'static str>) -> FinderIntegrationDto {
        FinderIntegrationDto {
            this_copy: self.this_copy,
            default_handler: self.default_handler,
            handler_state: self.handler_state,
            providers,
            repair,
            test: self.test,
        }
    }
}

fn native<T: DeserializeOwned>(action: &str, token: Option<&str>) -> Result<T, String> {
    let request = serde_json::to_vec(&serde_json::json!({ "action": action, "token": token })).map_err(|_| "requestEncodingFailed")?;
    let mut response = Vec::new();
    let code =
        unsafe { zmanager_macos_finder_integration(request.as_ptr(), request.len(), Some(icon_operation_callback), (&mut response as *mut Vec<u8>).cast()) };
    if code != 0 {
        return Err("nativeOperationFailed".into());
    }
    serde_json::from_slice(&response).map_err(|_| "responseDecodingFailed".into())
}

pub(super) fn acknowledge(token: &str) -> bool {
    if !token.starts_with("finder-test-") {
        return false;
    }
    let received = native::<bool>("acknowledge", Some(token)).unwrap_or(false);
    if let Some(log) = NATIVE_DIAGNOSTICS.get() {
        let _ = log.record("finderIntegration", "testCallback", crate::diagnostics::fields([("acknowledged", serde_json::json!(received))]));
    }
    true
}

fn providers_from(output: &str) -> Option<Vec<FinderProviderDto>> {
    if output.trim() == "(no matches)" {
        return Some(Vec::new());
    }
    let mut entries = Vec::new();
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        if let Some(summary) = line.trim().strip_prefix('(').and_then(|line| line.strip_suffix(')')) {
            let (count, label) = summary.split_once(' ')?;
            if matches!(label, "plug-in" | "plug-ins") && count.parse::<usize>().ok()? == entries.len() {
                continue;
            }
            return None;
        }

        // The first three columns are registration metadata. Tabs beyond those
        // columns are part of the path and must survive the lookup.
        let mut columns = line.splitn(4, '\t');
        let mut registration = columns.next()?.split_ascii_whitespace();
        let (entry, election) = match registration.next()? {
            "+" => (registration.next()?, "enabled"),
            "-" => (registration.next()?, "disabled"),
            "!" | "=" | "?" => (registration.next()?, "unknown"),
            entry => (entry, "unknown"),
        };
        if entry.split('(').next()? != FINDER_EXTENSION_BUNDLE_ID {
            return None;
        }
        let extension_path = columns.nth(2)?;
        let app_path = extension_path.strip_suffix(FINDER_EXTENSION)?;
        if !Path::new(app_path).is_absolute() {
            return None;
        }
        entries.push(FinderProviderDto { app_path: app_path.into(), extension_path: extension_path.into(), election });
    }
    (!entries.is_empty()).then_some(entries)
}

fn providers() -> Option<Vec<FinderProviderDto>> {
    let output = Command::new("/usr/bin/pluginkit").args(["-m", "-A", "-D", "-v", "-i", FINDER_EXTENSION_BUNDLE_ID]).output().ok()?;
    let stdout = std::str::from_utf8(&output.stdout).ok()?;
    if output.status.success() || stdout.trim() == "(no matches)" { providers_from(stdout) } else { None }
}

fn canonical_provider_enabled(entries: &[FinderProviderDto], query_enabled: impl FnOnce() -> Option<bool>) -> Option<bool> {
    let [entry] = entries else { return None };
    if entry.app_path != INSTALLED_APP {
        return None;
    }
    match entry.election {
        "enabled" => Some(true),
        "disabled" => Some(false),
        _ => query_enabled(),
    }
}

fn finder_sync_enabled() -> Option<bool> {
    match unsafe { super::zmanager_macos_finder_sync_status() } {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn is_ready(host: &HostStatus, enabled: Option<bool>) -> bool {
    host.default_handler.as_deref() == Some(INSTALLED_APP) && enabled == Some(true)
}

fn repair(host: &HostStatus, entries: Option<&[FinderProviderDto]>) -> &'static str {
    let Some(entries) = entries else { return "inventoryUnavailable" };
    if !host.other_copies.is_empty() || entries.iter().any(|entry| entry.app_path != INSTALLED_APP && Path::new(&entry.app_path).try_exists().unwrap_or(true)) {
        return "multipleCopies";
    }
    if host.this_copy.as_deref() != Some(INSTALLED_APP) {
        return "openInstalledCopy";
    }
    let enabled = canonical_provider_enabled(entries, finder_sync_enabled);
    if is_ready(host, enabled) {
        return "repaired";
    }
    if host.sandboxed || enabled == Some(false) || entries.iter().any(|entry| entry.election == "disabled") {
        return if super::open_shell_integration_settings(crate::dto::ShellIntegrationSettingsTarget::FinderSync).is_ok() {
            "settingsOpened"
        } else {
            "incomplete"
        };
    }
    let verify = Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict", INSTALLED_APP]).output();
    if !verify.is_ok_and(|output| output.status.success()) {
        return "incomplete";
    }
    // Reassert this verified, canonical bundle only. Existing copies are left
    // intact and their registrations are never selected for mutation here.
    let registered = Command::new(LSREGISTER).arg("-f").arg(INSTALLED_APP).output();
    let launched = registered.is_ok_and(|output| output.status.success())
        && Command::new("/usr/bin/open")
            .args(["-n", "-W", "-a", INSTALLED_APP, "--args", "--postinstall"])
            .output()
            .is_ok_and(|output| output.status.success());
    if launched {
        for _ in 0..8 {
            if native::<HostStatus>("status", None)
                .is_ok_and(|host| is_ready(&host, providers().and_then(|entries| canonical_provider_enabled(&entries, finder_sync_enabled))))
            {
                return "repaired";
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    "incomplete"
}

pub(super) fn run(action: FinderIntegrationAction) -> Result<FinderIntegrationDto, String> {
    let mut host = native::<HostStatus>("status", None)?;
    let mut entries = providers();
    let repair = match action {
        FinderIntegrationAction::Status => None,
        FinderIntegrationAction::StartTest => {
            host = native("startTest", None)?;
            if let Some(log) = NATIVE_DIAGNOSTICS.get() {
                let _ = log.record("finderIntegration", "testStarted", crate::diagnostics::fields([]));
            }
            None
        }
        FinderIntegrationAction::Repair => {
            let result = repair(&host, entries.as_deref());
            if let Some(log) = NATIVE_DIAGNOSTICS.get() {
                let _ = log.record("finderIntegration", "repair", crate::diagnostics::fields([("result", serde_json::json!(result))]));
            }
            host = native("status", None)?;
            entries = providers();
            Some(result)
        }
    };
    Ok(host.snapshot(entries, repair))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_inventory_preserves_both_paths_and_elections() {
        let output = format!(
            "+    {FINDER_EXTENSION_BUNDLE_ID}(1.2.11)\tA\tdate\t/Applications/ZManager.app{FINDER_EXTENSION}\n-    {FINDER_EXTENSION_BUNDLE_ID}(1.2.11)\tB\tdate\t/Applications/ZManager 2.app{FINDER_EXTENSION}\n (2 plug-ins)"
        );
        let entries = providers_from(&output).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].app_path, INSTALLED_APP);
        assert_eq!(entries[0].election, "enabled");
        assert_eq!(entries[1].app_path, "/Applications/ZManager 2.app");
        assert_eq!(entries[1].election, "disabled");
        assert!(providers_from("  (no matches)").unwrap().is_empty());
        assert!(providers_from(FINDER_EXTENSION_BUNDLE_ID).is_none());
        assert!(providers_from("PlugInKit did not return inventory").is_none());
        let path_with_tab = format!("+    {FINDER_EXTENSION_BUNDLE_ID}(1.2.11)\tA\tdate\t/Applications/Test\tCopy.app{FINDER_EXTENSION}");
        let entries = providers_from(&path_with_tab).unwrap();
        assert_eq!(entries[0].app_path, "/Applications/Test\tCopy.app");
    }

    #[test]
    fn finder_repair_refuses_to_reassign_an_installed_duplicate() {
        let host = HostStatus {
            this_copy: Some(INSTALLED_APP.into()),
            default_handler: Some("/Applications/ZManager 2.app".into()),
            handler_state: "resolved".into(),
            other_copies: vec!["/Applications/ZManager 2.app".into()],
            sandboxed: false,
            test: None,
        };
        assert_eq!(repair(&host, Some(&[])), "multipleCopies");
    }

    #[test]
    fn finder_repair_recognizes_an_enabled_canonical_provider_with_default_election() {
        let output = format!("     {FINDER_EXTENSION_BUNDLE_ID}(1.2.11)\tA\tdate\t{INSTALLED_APP}{FINDER_EXTENSION}");
        let entries = providers_from(&output).unwrap();
        let host = HostStatus {
            this_copy: Some(INSTALLED_APP.into()),
            default_handler: Some(INSTALLED_APP.into()),
            handler_state: "resolved".into(),
            other_copies: Vec::new(),
            sandboxed: false,
            test: None,
        };
        assert!(is_ready(&host, canonical_provider_enabled(&entries, || Some(true))));
        assert!(!is_ready(&host, canonical_provider_enabled(&entries, || Some(false))));
        assert!(!is_ready(&host, canonical_provider_enabled(&entries, || None)));
    }
}
