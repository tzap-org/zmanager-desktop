use crate::dto::WindowsShellIntegrationStatusDto;

#[cfg(windows)]
mod native {
    use std::{
        ffi::OsStr,
        fs, io,
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
        ptr::null_mut,
        time::Duration,
    };

    use serde::Deserialize;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HWND, WAIT_ABANDONED, WAIT_OBJECT_0},
        System::{
            SystemInformation::IMAGE_FILE_MACHINE_UNKNOWN,
            Threading::{CreateMutexW, IsWow64Process2, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, ReleaseMutex, WaitForSingleObject},
        },
        UI::{
            Shell::SHChangeNotify,
            WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
        },
    };
    use winreg::{RegKey, RegValue, enums::*};

    use super::WindowsShellIntegrationStatusDto;

    const OWNER_KEY: &str = "Software\\ZManager\\ShellIntegration";
    const ARCHIVE_CLSID: &str = "{D5BA8F7A-BB17-4C40-BB7B-28E971B37288}";
    const CREATE_CLSID: &str = "{5AF01874-4485-4FCF-B31A-37918614B6C5}";
    const HANDLER_KEYS: [&str; 3] = [
        "Software\\Classes\\*\\shellex\\ContextMenuHandlers\\ZManager",
        "Software\\Classes\\Directory\\shellex\\ContextMenuHandlers\\ZManager",
        "Software\\Classes\\Folder\\shellex\\ContextMenuHandlers\\ZManager",
    ];
    const BACKGROUND_MENU: &str = "Software\\Classes\\Directory\\Background\\shell\\ZManager";
    const BACKGROUND_COMMANDS: &str = "Software\\Classes\\ZManager.Desktop.ContextMenu.CreateBackground";
    const SHELL_ACTIONS: &str = include_str!("../../../manifests/shell-actions.json");
    const MUTATED_REGISTRY_ROOTS: &[&str] = &[
        "Software\\Classes\\CLSID\\{D5BA8F7A-BB17-4C40-BB7B-28E971B37288}",
        "Software\\Classes\\CLSID\\{5AF01874-4485-4FCF-B31A-37918614B6C5}",
        HANDLER_KEYS[0],
        HANDLER_KEYS[1],
        HANDLER_KEYS[2],
        BACKGROUND_MENU,
        BACKGROUND_COMMANDS,
        OWNER_KEY,
    ];

    struct RegistryTree {
        values: Vec<(String, RegValue)>,
        children: Vec<(String, RegistryTree)>,
    }

    struct RegistrySnapshot(Vec<(&'static str, Option<RegistryTree>)>);

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Owner {
        kind: String,
        executable: PathBuf,
        dll: PathBuf,
        request_version: u32,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum State {
        Disabled,
        EnabledThisCopy(Owner),
        EnabledOtherCopy(Owner),
        Stale(Owner),
        Inconsistent,
        UnknownOwner,
        IncompatibleArchitecture(Owner),
        InspectionFailed,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Manifest {
        request_version: u32,
        actions: Vec<Action>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Action {
        canonical_label: String,
        native_verb: String,
        compatibility_aliases: Vec<String>,
        context_menu_contexts: Vec<String>,
        native_surfaces: Vec<String>,
        context_menu_order: Option<u32>,
    }

    fn hkcu() -> RegKey {
        RegKey::predef(HKEY_CURRENT_USER)
    }

    fn open_read(path: &str) -> io::Result<Option<RegKey>> {
        match hkcu().open_subkey_with_flags(path, KEY_READ) {
            Ok(key) => Ok(Some(key)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    impl RegistrySnapshot {
        fn capture() -> io::Result<Self> {
            MUTATED_REGISTRY_ROOTS
                .iter()
                .map(|path| {
                    let tree = open_read(path)?.map(|key| capture_tree(&key)).transpose()?;
                    Ok((*path, tree))
                })
                .collect::<io::Result<Vec<_>>>()
                .map(Self)
        }

        fn restore(&self) -> io::Result<()> {
            for (path, tree) in &self.0 {
                match hkcu().delete_subkey_all(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                if let Some(tree) = tree {
                    let (root, _) = hkcu().create_subkey(path)?;
                    restore_tree(&root, tree)?;
                }
            }
            Ok(())
        }
    }

    fn capture_tree(key: &RegKey) -> io::Result<RegistryTree> {
        let values = key.enum_values().collect::<io::Result<Vec<_>>>()?;
        let children = key
            .enum_keys()
            .map(|name| {
                let name = name?;
                let child = key.open_subkey_with_flags(&name, KEY_READ)?;
                Ok((name, capture_tree(&child)?))
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(RegistryTree { values, children })
    }

    fn restore_tree(key: &RegKey, tree: &RegistryTree) -> io::Result<()> {
        for (name, value) in &tree.values {
            key.set_raw_value(name, value)?;
        }
        for (name, child_tree) in &tree.children {
            let (child, _) = key.create_subkey(name)?;
            restore_tree(&child, child_tree)?;
        }
        Ok(())
    }

    fn value(path: &str, name: &str) -> io::Result<Option<String>> {
        let Some(key) = open_read(path)? else { return Ok(None) };
        match key.get_value(name) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn dword_value(path: &str, name: &str) -> io::Result<Option<u32>> {
        let Some(key) = open_read(path)? else { return Ok(None) };
        match key.get_value(name) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn current_paths() -> io::Result<(PathBuf, PathBuf)> {
        let executable = std::env::current_exe()?;
        let directory = executable.parent().ok_or_else(|| io::Error::other("current executable has no parent directory"))?;
        let dll = directory.join("zmanager-shell-extension.dll");
        Ok((executable, dll))
    }

    fn normal(path: &Path) -> String {
        path.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
    }

    fn same_path(left: &Path, right: &Path) -> bool {
        normal(left) == normal(right)
    }

    fn root_dll_path(clsid: &str) -> String {
        format!("Software\\Classes\\CLSID\\{clsid}\\InprocServer32")
    }

    fn known_actions() -> Vec<Action> {
        let manifest: Manifest = serde_json::from_str(SHELL_ACTIONS).expect("shell action manifest is validated at build time");
        let mut actions =
            manifest
                .actions
                .into_iter()
                .filter(|action| {
                    action.context_menu_contexts.iter().any(|context| context == "container")
                        && action.native_surfaces.iter().any(|surface| surface == "windowsExplorer")
                })
                .collect::<Vec<_>>();
        actions.sort_by_key(|action| action.context_menu_order.unwrap_or(u32::MAX));
        actions
    }

    fn machine_for(path: &Path) -> io::Result<Option<u16>> {
        let bytes = fs::read(path)?;
        if bytes.len() < 64 || &bytes[..2] != b"MZ" {
            return Ok(None);
        }
        let offset = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
        if bytes.len() < offset + 6 || &bytes[offset..offset + 4] != b"PE\0\0" {
            return Ok(None);
        }
        Ok(Some(u16::from_le_bytes(bytes[offset + 4..offset + 6].try_into().unwrap())))
    }

    fn effective_process_machine(process_machine: u16, native_machine: u16) -> u16 {
        if process_machine != IMAGE_FILE_MACHINE_UNKNOWN { process_machine } else { native_machine }
    }

    fn explorer_machine() -> io::Result<u16> {
        let shell_window: HWND = unsafe { GetShellWindow() };
        if shell_window.is_null() {
            return Err(io::Error::other("Windows shell window is unavailable"));
        }

        let mut process_id = 0;
        if unsafe { GetWindowThreadProcessId(shell_window, &mut process_id) } == 0 || process_id == 0 {
            return Err(io::Error::other("could not identify the Windows shell process"));
        }

        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }

        let mut process_machine = IMAGE_FILE_MACHINE_UNKNOWN;
        let mut native_machine = IMAGE_FILE_MACHINE_UNKNOWN;
        let queried = unsafe { IsWow64Process2(process, &mut process_machine, &mut native_machine) } != 0;
        let error = (!queried).then(io::Error::last_os_error);
        unsafe { CloseHandle(process) };
        if let Some(error) = error {
            return Err(error);
        }

        Ok(effective_process_machine(process_machine, native_machine))
    }

    fn metadata_owner() -> io::Result<Option<Owner>> {
        let Some(key) = open_read(OWNER_KEY)? else { return Ok(None) };
        let kind = key.get_value::<String, _>("OwnerKind").ok();
        let executable = key.get_value::<String, _>("OwnerExecutable").ok();
        let dll = key.get_value::<String, _>("OwnerDll").ok();
        let request_version = key.get_value::<u32, _>("OwnerRequestVersion").unwrap_or(1);
        Ok(match (kind, executable, dll) {
            (Some(kind), Some(executable), Some(dll)) => Some(Owner { kind, executable: executable.into(), dll: dll.into(), request_version }),
            _ => None,
        })
    }

    fn infer_owner(dll: &Path) -> Option<Owner> {
        let executable = dll.parent()?.join("zmanager-desktop.exe");
        if !dll.file_name()?.eq_ignore_ascii_case("zmanager-shell-extension.dll") {
            return None;
        }
        let metadata = metadata_owner().ok().flatten().filter(|owner| same_path(&owner.dll, dll) && same_path(&owner.executable, &executable));
        let (kind, request_version) = metadata
            .map(|owner| (owner.kind, owner.request_version))
            .unwrap_or_else(|| (if is_installed_copy(&executable) { "installer" } else { "portable" }.to_owned(), 1));
        Some(Owner { kind, executable, dll: dll.to_path_buf(), request_version })
    }

    fn is_installed_copy(executable: &Path) -> bool {
        let installed = value("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\zmanager-desktop", "InstallLocation").ok().flatten();
        installed.is_some_and(|path| install_location_matches(executable, &path))
    }

    fn install_location_matches(executable: &Path, install_location: &str) -> bool {
        let install_location = install_location.trim().trim_matches('"');
        executable.parent().is_some_and(|parent| same_path(Path::new(install_location), parent))
    }

    fn inspect_raw(current_executable: &Path, current_dll: &Path) -> io::Result<State> {
        let archive = value(&root_dll_path(ARCHIVE_CLSID), "")?;
        let create = value(&root_dll_path(CREATE_CLSID), "")?;
        let mut any = archive.is_some()
            || create.is_some()
            || open_read(&root_dll_path(ARCHIVE_CLSID))?.is_some()
            || open_read(&root_dll_path(CREATE_CLSID))?.is_some()
            || open_read(BACKGROUND_COMMANDS)?.is_some();
        for path in HANDLER_KEYS {
            any |= value(path, "")?.is_some();
        }
        any |= open_read(BACKGROUND_MENU)?.is_some();
        if !any {
            return Ok(State::Disabled);
        }

        let (Some(archive), Some(create)) = (archive, create) else { return Ok(State::Inconsistent) };
        if !archive.eq_ignore_ascii_case(&create) {
            return Ok(State::Inconsistent);
        }
        let Some(owner) = infer_owner(Path::new(&archive)) else { return Ok(State::UnknownOwner) };

        let expected_handler = CREATE_CLSID;
        for path in HANDLER_KEYS {
            match value(path, "")? {
                Some(handler) if handler.eq_ignore_ascii_case(expected_handler) => {}
                Some(_) => return Ok(State::UnknownOwner),
                None => return Ok(State::Inconsistent),
            }
        }

        let menu_icon = value(BACKGROUND_MENU, "Icon")?;
        let subcommands = value(BACKGROUND_MENU, "ExtendedSubCommandsKey")?;
        if menu_icon.as_deref().is_none_or(|icon| !same_path(Path::new(icon), &owner.executable))
            || subcommands.as_deref() != Some("ZManager.Desktop.ContextMenu.CreateBackground")
        {
            return Ok(State::Inconsistent);
        }

        for (index, action) in known_actions().iter().enumerate() {
            let verb = format!("{:02}{}", index + 1, action.native_verb);
            let base = format!("{BACKGROUND_COMMANDS}\\shell\\{verb}");
            let command = value(&format!("{base}\\command"), "")?;
            let icon = value(&base, "Icon")?;
            let expected_command = format!(
                "\"{}\" --quick-action {} --path \"%V\"",
                owner.executable.display(),
                action.compatibility_aliases.first().map(String::as_str).unwrap_or("")
            );
            if value(&base, "MUIVerb")?.as_deref() != Some(action.canonical_label.as_str())
                || icon.as_deref().is_none_or(|icon| !same_path(Path::new(icon), &owner.executable))
                || command.as_deref().is_none_or(|command| !command.eq_ignore_ascii_case(&expected_command))
            {
                return Ok(State::Inconsistent);
            }
        }

        if !owner.executable.is_file() || !owner.dll.is_file() {
            return Ok(State::Stale(owner));
        }
        if machine_for(&owner.dll)? != Some(explorer_machine()?) {
            return Ok(State::IncompatibleArchitecture(owner));
        }
        if same_path(&owner.executable, current_executable) && same_path(&owner.dll, current_dll) {
            Ok(State::EnabledThisCopy(owner))
        } else {
            Ok(State::EnabledOtherCopy(owner))
        }
    }

    fn state_owner(state: &State) -> Option<&Owner> {
        match state {
            State::EnabledThisCopy(owner) | State::EnabledOtherCopy(owner) | State::Stale(owner) | State::IncompatibleArchitecture(owner) => Some(owner),
            _ => None,
        }
    }

    fn status_from(state: State, current_executable: &Path, current_dll: &Path, detail: Option<String>) -> WindowsShellIntegrationStatusDto {
        let owner = state_owner(&state);
        let state_name = match &state {
            State::Disabled => "disabled",
            State::EnabledThisCopy(_) => "enabledThisCopy",
            State::EnabledOtherCopy(_) => "enabledOtherCopy",
            State::Stale(_) => "staleRegistration",
            State::Inconsistent => "inconsistentRegistration",
            State::UnknownOwner => "unknownOwner",
            State::IncompatibleArchitecture(_) => "incompatibleArchitecture",
            State::InspectionFailed => "inspectionFailed",
        };
        let previous_owner_executable = value(OWNER_KEY, "PreviousOwnerExecutable").ok().flatten();
        let explorer_refresh_may_be_pending = dword_value(OWNER_KEY, "PendingLoadedRequestVersion").ok().flatten().is_some();
        WindowsShellIntegrationStatusDto {
            state: state_name.to_owned(),
            current_executable: current_executable.to_string_lossy().into_owned(),
            current_dll: current_dll.to_string_lossy().into_owned(),
            registered_executable: owner.map(|owner| owner.executable.to_string_lossy().into_owned()),
            registered_dll: owner.map(|owner| owner.dll.to_string_lossy().into_owned()),
            owner_kind: owner.map(|owner| owner.kind.clone()),
            previous_owner_executable,
            explorer_refresh_may_be_pending,
            detail,
        }
    }

    pub(super) fn status() -> Result<WindowsShellIntegrationStatusDto, String> {
        let _mutex = ShellMutex::acquire(Duration::from_secs(30))?;
        let (executable, dll) = current_paths().map_err(|error| format!("resolve current executable paths: {error}"))?;
        match inspect_raw(&executable, &dll) {
            Ok(state) => Ok(status_from(state, &executable, &dll, None)),
            Err(error) => Ok(status_from(State::InspectionFailed, &executable, &dll, Some(format!("registry inspection failed: {error}")))),
        }
    }

    pub(super) fn enable(take_over: bool) -> Result<WindowsShellIntegrationStatusDto, String> {
        let _mutex = ShellMutex::acquire(Duration::from_secs(30))?;
        let (executable, dll) = current_paths().map_err(|error| error.to_string())?;
        if !executable.is_file() || !dll.is_file() {
            return Err("The app executable and sibling shell-extension DLL are required.".to_owned());
        }
        let explorer_machine = explorer_machine().map_err(|error| format!("identify Explorer architecture: {error}"))?;
        if machine_for(&dll).map_err(|error| error.to_string())? != Some(explorer_machine) {
            return Err("This shell-extension DLL cannot be loaded by Explorer on this system.".to_owned());
        }
        let state = inspect_raw(&executable, &dll).map_err(|error| error.to_string())?;
        let source = match &state {
            State::Disabled => None,
            State::EnabledThisCopy(_) => {
                drop(_mutex);
                return status();
            }
            State::EnabledOtherCopy(owner) if take_over => Some(owner.clone()),
            State::EnabledOtherCopy(_) => return Err("another ZManager copy owns the menu; confirm the switch first".to_owned()),
            State::Stale(_) if take_over => None,
            State::Stale(_) => return Err("the registered copy is stale; confirm recovery before replacing it".to_owned()),
            State::IncompatibleArchitecture(_) if take_over => None,
            State::UnknownOwner | State::Inconsistent if take_over => None,
            State::IncompatibleArchitecture(_) | State::UnknownOwner | State::Inconsistent | State::InspectionFailed => {
                return Err("the current registration needs explicit recovery before it can be changed".to_owned());
            }
        };
        let kind = if is_installed_copy(&executable) { "installer" } else { "portable" };
        let target = Owner { kind: kind.to_owned(), executable, dll, request_version: manifest_version() };
        let save_source = source.as_ref().is_some_and(|owner| owner.executable.is_file() && owner.dll.is_file());
        change_owner(source, Some(target), save_source)?;
        drop(_mutex);
        status()
    }

    pub(super) fn disable(restore_previous: bool) -> Result<WindowsShellIntegrationStatusDto, String> {
        let _mutex = ShellMutex::acquire(Duration::from_secs(30))?;
        let (executable, dll) = current_paths().map_err(|error| error.to_string())?;
        let state = inspect_raw(&executable, &dll).map_err(|error| error.to_string())?;
        let (source, target) = match state {
            State::Disabled => {
                drop(_mutex);
                return status();
            }
            State::EnabledThisCopy(owner) => {
                let target = if restore_previous { read_previous_owner()? } else { None };
                (owner, target)
            }
            State::Stale(owner) if !restore_previous => (owner, None),
            _ => return Err("this copy does not own the current Explorer registration".to_owned()),
        };
        let target = match target {
            Some(previous) if previous.executable.is_file() && previous.dll.is_file() => {
                let explorer_machine = explorer_machine().map_err(|error| format!("identify Explorer architecture: {error}"))?;
                (machine_for(&previous.dll).ok().flatten() == Some(explorer_machine)).then_some(previous)
            }
            _ => None,
        };
        change_owner(Some(source), target, false)?;
        drop(_mutex);
        status()
    }

    fn manifest_version() -> u32 {
        serde_json::from_str::<Manifest>(SHELL_ACTIONS).expect("shell action manifest is validated at build time").request_version
    }

    fn read_previous_owner() -> Result<Option<Owner>, String> {
        let Some(key) = open_read(OWNER_KEY).map_err(|error| error.to_string())? else { return Ok(None) };
        let kind = key.get_value::<String, _>("PreviousOwnerKind").ok();
        let executable = key.get_value::<String, _>("PreviousOwnerExecutable").ok();
        let dll = key.get_value::<String, _>("PreviousOwnerDll").ok();
        let request_version = key.get_value::<u32, _>("PreviousOwnerRequestVersion").unwrap_or(1);
        Ok(match (kind, executable, dll) {
            (Some(kind), Some(executable), Some(dll)) => Some(Owner { kind, executable: executable.into(), dll: dll.into(), request_version }),
            _ => None,
        })
    }

    fn change_owner(source: Option<Owner>, target: Option<Owner>, save_source_as_fallback: bool) -> Result<(), String> {
        let snapshot = RegistrySnapshot::capture().map_err(|error| format!("snapshot shell-integration registry: {error}"))?;
        let result = (|| {
            match &target {
                Some(owner) => write_registration(owner)?,
                None => clear_registration()?,
            }
            let (executable, dll) = current_paths().map_err(|error| error.to_string())?;
            let live = inspect_raw(&executable, &dll).map_err(|error| format!("could not verify the new registration: {error}"))?;
            let committed = match (&target, &live) {
                (Some(target), state) => state_owner(state).is_some_and(|owner| same_owner_path(owner, target)),
                (None, State::Disabled) => true,
                _ => false,
            };
            if !committed {
                return Err("registry verification failed".to_owned());
            }
            finish_metadata(&source, &target, save_source_as_fallback)
        })();
        if let Err(error) = result {
            return match snapshot.restore() {
                Ok(()) => Err(format!("{error}; the previous registry values were restored")),
                Err(rollback_error) => Err(format!("{error}; registry rollback failed: {rollback_error}")),
            };
        }
        notify_shell();
        Ok(())
    }

    fn finish_metadata(source: &Option<Owner>, target: &Option<Owner>, save_source_as_fallback: bool) -> Result<(), String> {
        if let Some(target) = target {
            if save_source_as_fallback {
                if let Some(source) = source {
                    write_fallback(source)?;
                }
            } else {
                clear_fallback()?;
            }
            write_owner_metadata(target)?;
            let (key, _) = hkcu().create_subkey(OWNER_KEY).map_err(|error| error.to_string())?;
            key.set_value("InstalledRequestVersion", &target.request_version).map_err(|error| error.to_string())?;
        } else {
            clear_owner_metadata()?;
            clear_fallback()?;
        }
        record_pending_loaded_protocol(source.as_ref())
    }

    fn same_owner_path(left: &Owner, right: &Owner) -> bool {
        left.kind == right.kind && same_path(&left.executable, &right.executable) && same_path(&left.dll, &right.dll)
    }

    fn write_registration(owner: &Owner) -> Result<(), String> {
        let root = hkcu();
        if let Ok(commands) = root.open_subkey_with_flags(BACKGROUND_COMMANDS, KEY_READ | KEY_WRITE)
            && let Ok(shell) = commands.open_subkey_with_flags("shell", KEY_READ | KEY_WRITE)
        {
            for (index, action) in known_actions().iter().enumerate() {
                let name = format!("{:02}{}", index + 1, action.native_verb);
                let _ = shell.delete_subkey_all(name);
            }
        }
        for clsid in [ARCHIVE_CLSID, CREATE_CLSID] {
            let (class, _) = root.create_subkey(format!("Software\\Classes\\CLSID\\{clsid}")).map_err(|error| format!("create COM class: {error}"))?;
            class.set_value("", &"ZManager Shell Extension").map_err(|error| format!("write COM class name: {error}"))?;
            let (server, _) =
                root.create_subkey(format!("Software\\Classes\\CLSID\\{clsid}\\InprocServer32")).map_err(|error| format!("create COM server key: {error}"))?;
            server.set_value("", &owner.dll.to_string_lossy().to_string()).map_err(|error| format!("write COM server path: {error}"))?;
            server.set_value("ThreadingModel", &"Apartment").map_err(|error| format!("write COM threading model: {error}"))?;
        }
        for path in HANDLER_KEYS {
            let (handler, _) = root.create_subkey(path).map_err(|error| format!("create context-menu handler: {error}"))?;
            handler.set_value("", &CREATE_CLSID).map_err(|error| format!("write context-menu handler: {error}"))?;
        }
        let (menu, _) = root.create_subkey(BACKGROUND_MENU).map_err(|error| format!("create folder-background menu: {error}"))?;
        menu.set_value("MUIVerb", &"ZManager").map_err(|error| error.to_string())?;
        menu.set_value("Icon", &owner.executable.to_string_lossy().to_string()).map_err(|error| error.to_string())?;
        menu.set_value("ExtendedSubCommandsKey", &"ZManager.Desktop.ContextMenu.CreateBackground").map_err(|error| error.to_string())?;
        menu.set_value("MultiSelectModel", &"Player").map_err(|error| error.to_string())?;
        for (index, action) in known_actions().iter().enumerate() {
            let verb = format!("{:02}{}", index + 1, action.native_verb);
            let key = format!("{BACKGROUND_COMMANDS}\\shell\\{verb}");
            let (entry, _) = root.create_subkey(&key).map_err(|error| format!("create background action: {error}"))?;
            entry.set_value("MUIVerb", &action.canonical_label).map_err(|error| error.to_string())?;
            entry.set_value("Icon", &owner.executable.to_string_lossy().to_string()).map_err(|error| error.to_string())?;
            entry.set_value("MultiSelectModel", &"Player").map_err(|error| error.to_string())?;
            let alias = action.compatibility_aliases.first().ok_or_else(|| "shell action has no compatibility alias".to_owned())?;
            let (command_key, _) = root.create_subkey(format!("{key}\\command")).map_err(|error| error.to_string())?;
            let command = format!("\"{}\" --quick-action {} --path \"%V\"", owner.executable.display(), alias);
            command_key.set_value("", &command).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn clear_registration() -> Result<(), String> {
        let root = hkcu();
        for path in [
            format!("Software\\Classes\\CLSID\\{ARCHIVE_CLSID}"),
            format!("Software\\Classes\\CLSID\\{CREATE_CLSID}"),
            HANDLER_KEYS[0].to_owned(),
            HANDLER_KEYS[1].to_owned(),
            HANDLER_KEYS[2].to_owned(),
            BACKGROUND_MENU.to_owned(),
            BACKGROUND_COMMANDS.to_owned(),
        ] {
            match root.delete_subkey_all(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("remove ZManager Explorer registration: {error}")),
            }
        }
        Ok(())
    }

    fn clear_metadata(name: &str) -> Result<(), String> {
        let (key, _) = hkcu().create_subkey(OWNER_KEY).map_err(|error| error.to_string())?;
        match key.delete_value(name) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn write_owner_metadata(owner: &Owner) -> Result<(), String> {
        let (key, _) = hkcu().create_subkey(OWNER_KEY).map_err(|error| error.to_string())?;
        key.set_value("OwnerKind", &owner.kind).map_err(|error| error.to_string())?;
        key.set_value("OwnerExecutable", &owner.executable.to_string_lossy().to_string()).map_err(|error| error.to_string())?;
        key.set_value("OwnerDll", &owner.dll.to_string_lossy().to_string()).map_err(|error| error.to_string())?;
        key.set_value("OwnerRequestVersion", &owner.request_version).map_err(|error| error.to_string())?;
        Ok(())
    }

    fn write_fallback(owner: &Owner) -> Result<(), String> {
        let (key, _) = hkcu().create_subkey(OWNER_KEY).map_err(|error| error.to_string())?;
        key.set_value("PreviousOwnerKind", &owner.kind).map_err(|error| error.to_string())?;
        key.set_value("PreviousOwnerExecutable", &owner.executable.to_string_lossy().to_string()).map_err(|error| error.to_string())?;
        key.set_value("PreviousOwnerDll", &owner.dll.to_string_lossy().to_string()).map_err(|error| error.to_string())?;
        key.set_value("PreviousOwnerRequestVersion", &owner.request_version).map_err(|error| error.to_string())?;
        Ok(())
    }

    fn clear_fallback() -> Result<(), String> {
        for name in ["PreviousOwnerKind", "PreviousOwnerExecutable", "PreviousOwnerDll", "PreviousOwnerRequestVersion"] {
            clear_metadata(name)?;
        }
        Ok(())
    }

    fn clear_owner_metadata() -> Result<(), String> {
        for name in ["OwnerKind", "OwnerExecutable", "OwnerDll", "OwnerRequestVersion", "InstalledRequestVersion"] {
            clear_metadata(name)?;
        }
        Ok(())
    }

    fn record_pending_loaded_protocol(source: Option<&Owner>) -> Result<(), String> {
        if let Some(source) = source {
            let current = dword_value(OWNER_KEY, "PendingLoadedRequestVersion").map_err(|error| error.to_string())?;
            if current.is_none() {
                let (key, _) = hkcu().create_subkey(OWNER_KEY).map_err(|error| error.to_string())?;
                key.set_value("PendingLoadedRequestVersion", &source.request_version).map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    struct ShellMutex(windows_sys::Win32::Foundation::HANDLE);

    impl ShellMutex {
        fn acquire(timeout: Duration) -> Result<Self, String> {
            let name: Vec<u16> = OsStr::new("Local\\ZManagerShellIntegration").encode_wide().chain(Some(0)).collect();
            let handle = unsafe { CreateMutexW(null_mut(), 0, name.as_ptr()) };
            if handle.is_null() {
                return Err("could not create shell-integration mutex".to_owned());
            }
            let wait = unsafe { WaitForSingleObject(handle, timeout.as_millis().min(u32::MAX as u128) as u32) };
            if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
                unsafe { CloseHandle(handle) };
                return Err("another shell-integration change is in progress".to_owned());
            }
            Ok(Self(handle))
        }
    }

    impl Drop for ShellMutex {
        fn drop(&mut self) {
            unsafe {
                ReleaseMutex(self.0);
                CloseHandle(self.0);
            }
        }
    }

    fn notify_shell() {
        unsafe { SHChangeNotify(0x08000000, 0x2000, null_mut(), null_mut()) };
    }

    #[cfg(test)]
    mod tests {
        use std::path::Path;

        use super::{effective_process_machine, explorer_machine, known_actions};
        use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_UNKNOWN;

        #[test]
        fn reports_translated_shell_process_architecture() {
            assert_eq!(effective_process_machine(0x8664, 0xAA64), 0x8664);
        }

        #[test]
        fn reports_native_shell_process_architecture() {
            assert_eq!(effective_process_machine(IMAGE_FILE_MACHINE_UNKNOWN, 0xAA64), 0xAA64);
            assert_eq!(effective_process_machine(IMAGE_FILE_MACHINE_UNKNOWN, 0x8664), 0x8664);
        }

        #[test]
        fn resolves_the_running_windows_shell_process_architecture() {
            assert!(matches!(explorer_machine().unwrap(), 0x014c | 0x8664 | 0xAA64));
        }

        #[test]
        fn background_registration_only_uses_windows_explorer_actions() {
            let actions = known_actions();
            assert!(actions.iter().all(|action| action.native_surfaces.iter().any(|surface| surface == "windowsExplorer")));
            assert!(!actions.iter().any(|action| action.native_verb == "AddToAar"));
        }

        #[test]
        fn installed_copy_path_comparison_accepts_nsis_quoted_install_location() {
            let install_location = r#""C:\Users\frankzhu\AppData\Local\ZManager""#;
            let executable = Path::new(r"C:\Users\frankzhu\AppData\Local\ZManager\zmanager-desktop.exe");
            assert!(super::install_location_matches(executable, install_location));
        }
    }
}

#[cfg(windows)]
pub fn status() -> Result<WindowsShellIntegrationStatusDto, String> {
    native::status()
}

#[cfg(not(windows))]
pub fn status() -> Result<WindowsShellIntegrationStatusDto, String> {
    Ok(WindowsShellIntegrationStatusDto {
        state: "unsupported".to_owned(),
        current_executable: String::new(),
        current_dll: String::new(),
        registered_executable: None,
        registered_dll: None,
        owner_kind: None,
        previous_owner_executable: None,
        explorer_refresh_may_be_pending: false,
        detail: None,
    })
}

#[cfg(windows)]
pub fn enable(take_over: bool) -> Result<WindowsShellIntegrationStatusDto, String> {
    native::enable(take_over)
}

#[cfg(not(windows))]
pub fn enable(_take_over: bool) -> Result<WindowsShellIntegrationStatusDto, String> {
    Err("Windows shell integration is not available on this platform".to_owned())
}

#[cfg(windows)]
pub fn disable(restore_previous: bool) -> Result<WindowsShellIntegrationStatusDto, String> {
    native::disable(restore_previous)
}

#[cfg(not(windows))]
pub fn disable(_restore_previous: bool) -> Result<WindowsShellIntegrationStatusDto, String> {
    Err("Windows shell integration is not available on this platform".to_owned())
}
