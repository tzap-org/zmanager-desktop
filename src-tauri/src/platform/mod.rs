#[cfg(target_os = "windows")]
mod windows;

mod windows_shell_integration;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "macos")]
mod macos;

pub(crate) mod archive_error;
mod job_kind;
mod source_metadata;

pub(crate) use archive_error::map_archive_browser_error;
pub(crate) use source_metadata::{IdentityCache, source_platform_metadata, source_table_column_ids};

mod staged_file_drag;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod windows_drag_path;

#[cfg(target_os = "windows")]
mod windows_overwrite_prompt;

#[cfg(target_os = "macos")]
mod macos_overwrite_prompt;

#[cfg(target_os = "linux")]
mod linux_overwrite_prompt;

mod overwrite_prompt_labels;

#[cfg(unix)]
mod unix_local_time;

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
compile_error!("ZManager Desktop requires a NativePlatform adapter for this operating system");

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use tauri::{Builder, Wry};

use crate::dto::{SystemFileIconDto, SystemFileIconRequestEntry};
use crate::native_launch_inbox::NativeLaunchInbox;

pub(crate) fn recent_finder_extension_log_lines(limit: usize) -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        macos::recent_finder_extension_log_lines(limit)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = limit;
        Vec::new()
    }
}

pub(crate) fn destination_identity(path: &Path) -> String {
    let value = path.to_string_lossy().replace('\\', "/");
    #[cfg(target_os = "windows")]
    {
        value.to_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        value
    }
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultHandlerRequest {
    pub action: DefaultHandlerAction,
    pub extensions: Vec<String>,
    pub bundle_id: String,
    pub handlers: Option<HashMap<String, String>>,
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DefaultHandlerAction {
    Status,
    Set,
    Restore,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultHandlerEntry {
    pub file_extension: String,
    pub content_type: Option<String>,
    pub handler_bundle_id: Option<String>,
    pub is_current_application: bool,
    pub error_code: Option<i32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeFileDragItemKind {
    File,
    Directory,
}

#[derive(Clone, Debug)]
pub struct NativeFileDragCandidate {
    pub entry_path: String,
    pub kind: NativeFileDragItemKind,
    pub size: Option<u64>,
    pub modified_unix_seconds: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct NativeFileDragItem {
    pub entry_path: String,
    pub display_path: String,
    pub kind: NativeFileDragItemKind,
    #[allow(dead_code)]
    pub size: Option<u64>,
    #[allow(dead_code)]
    pub modified_unix_seconds: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeFileDragOutcome {
    #[allow(dead_code)]
    Dropped,
    #[allow(dead_code)]
    Cancelled,
    #[allow(dead_code)]
    NoDrop,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeFileDragStart {
    #[allow(dead_code)]
    Pending { session_id: String },
    #[allow(dead_code)]
    Settled { outcome: NativeFileDragOutcome },
}

pub type NativeFileDragStreamProvider = Arc<dyn Fn(&str, &mut dyn Write) -> Result<u64, NativeFileDragError> + Send + Sync>;

/// Materializes the selected entries in one extraction job. Returns false when
/// batch extraction is unavailable and staging should use the per-file provider.
pub type NativeFileDragBatchProvider = Arc<dyn Fn(&Path, &[NativeFileDragItem]) -> Result<bool, NativeFileDragError> + Send + Sync>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeFileDragErrorKind {
    InvalidRequest,
    UnsafeArchive,
    OperationFailed,
}

#[derive(Debug)]
pub struct NativeFileDragError {
    pub kind: NativeFileDragErrorKind,
    pub message: String,
    pub hint: Option<String>,
}

impl NativeFileDragError {
    pub fn new(message: impl Into<String>, hint: Option<impl Into<String>>) -> Self {
        Self { kind: NativeFileDragErrorKind::OperationFailed, message: message.into(), hint: hint.map(Into::into) }
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self { kind: NativeFileDragErrorKind::InvalidRequest, message: message.into(), hint: None }
    }

    pub fn unsafe_archive(message: impl Into<String>) -> Self {
        Self { kind: NativeFileDragErrorKind::UnsafeArchive, message: message.into(), hint: None }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeCapabilityOperationErrorKind {
    #[allow(dead_code)]
    NotApplicable,
    #[allow(dead_code)]
    Unavailable,
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeCapabilityOperationError {
    pub capability: &'static str,
    pub code: &'static str,
    pub kind: NativeCapabilityOperationErrorKind,
}

impl NativeCapabilityOperationError {
    #[allow(dead_code)]
    pub const fn not_applicable(capability: &'static str) -> Self {
        Self { capability, code: "notApplicable", kind: NativeCapabilityOperationErrorKind::NotApplicable }
    }

    #[allow(dead_code)]
    pub const fn unavailable(capability: &'static str, code: &'static str) -> Self {
        Self { capability, code, kind: NativeCapabilityOperationErrorKind::Unavailable }
    }

    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub const fn failed(capability: &'static str, code: &'static str) -> Self {
        Self { capability, code, kind: NativeCapabilityOperationErrorKind::Failed }
    }
}

impl std::fmt::Display for NativeCapabilityOperationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "native capability {} {} ({})",
            self.capability,
            self.code,
            match self.kind {
                NativeCapabilityOperationErrorKind::NotApplicable => "not applicable",
                NativeCapabilityOperationErrorKind::Unavailable => "unavailable",
                NativeCapabilityOperationErrorKind::Failed => "failed",
            }
        )
    }
}

impl std::error::Error for NativeCapabilityOperationError {}

pub(crate) trait CapabilityInspector {
    fn capability_observations() -> HashMap<crate::native_integration::NativeCapabilityId, crate::native_integration::NativeCapabilityObservation>;
}

pub(crate) trait MainWindowConfigurator {
    fn configure_main_window(window: &tauri::WebviewWindow<Wry>) -> Result<(), tauri::Error>;
}

pub(crate) trait SystemFileIconProvider {
    fn system_file_icons(entries: &[SystemFileIconRequestEntry]) -> Vec<SystemFileIconDto>;
}

pub(crate) trait DefaultHandlerController {
    fn default_handlers(request: &DefaultHandlerRequest) -> Result<Vec<DefaultHandlerEntry>, NativeCapabilityOperationError>;
}

pub(crate) trait SecureFileProtector {
    fn set_owner_only_file_permissions(file: &File) -> Result<(), NativeCapabilityOperationError>;
}

pub(crate) trait DiagnosticLogPolicy {
    fn prefer_user_log_directory() -> bool;
}

pub(crate) trait NativeFileDragAdapter {
    fn prepare_native_file_drag(candidates: &[NativeFileDragCandidate], strip_components: usize) -> Result<Vec<NativeFileDragItem>, NativeFileDragError>;
    fn start_native_file_drag(
        window: &tauri::WebviewWindow<Wry>,
        items: &[NativeFileDragItem],
        stream_provider: NativeFileDragStreamProvider,
        context: NativeFileDragJobContext<'_>,
    ) -> Result<NativeFileDragStart, NativeFileDragError>;
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) struct NativeFileDragJobContext<'a> {
    pub batch_provider: Option<NativeFileDragBatchProvider>,
    pub registry: &'a crate::native_drag_session::NativeDragSessionRegistry,
    pub cancellation: zmanager_core::jobs::CancellationToken,
    pub job_id: &'a str,
    pub job_kind: crate::job_dto::JobKindDto,
    pub job_registry: &'a crate::job_registry::JobRegistry,
}

#[cfg(target_os = "windows")]
type ActivePlatform = windows::WindowsPlatform;

#[cfg(target_os = "linux")]
type ActivePlatform = linux::LinuxPlatform;

#[cfg(target_os = "macos")]
type ActivePlatform = macos::MacOsPlatform;

/// Must run before any X11 display connection is opened. See
/// [`linux::init_x11_threading`] for why.
pub fn prepare_process() {
    #[cfg(target_os = "linux")]
    linux::init_x11_threading();
}

pub fn register_platform_services(builder: Builder<Wry>) -> Builder<Wry> {
    #[cfg(target_os = "macos")]
    {
        macos::register_services(builder)
    }
    #[cfg(not(target_os = "macos"))]
    builder
}

pub fn initialize_native_host(inbox: NativeLaunchInbox, diagnostics: crate::diagnostics::DiagnosticLog) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::initialize_native_host(inbox, diagnostics)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (inbox, diagnostics);
        Ok(())
    }
}

pub fn capability_observations() -> HashMap<crate::native_integration::NativeCapabilityId, crate::native_integration::NativeCapabilityObservation> {
    ActivePlatform::capability_observations()
}

pub fn configure_main_window(window: &tauri::WebviewWindow<Wry>) -> Result<(), tauri::Error> {
    ActivePlatform::configure_main_window(window)
}

pub fn system_file_icons(entries: &[SystemFileIconRequestEntry]) -> Vec<SystemFileIconDto> {
    ActivePlatform::system_file_icons(entries)
}

pub fn default_handlers(request: &DefaultHandlerRequest) -> Result<Vec<DefaultHandlerEntry>, NativeCapabilityOperationError> {
    ActivePlatform::default_handlers(request)
}

pub fn set_owner_only_file_permissions(file: &File) -> std::io::Result<()> {
    ActivePlatform::set_owner_only_file_permissions(file).map_err(|error| std::io::Error::other(format!("{}:{}", error.capability, error.code)))
}

pub fn prefer_user_diagnostic_log_directory() -> bool {
    ActivePlatform::prefer_user_log_directory()
}

pub fn prepare_native_file_drag(candidates: &[NativeFileDragCandidate], strip_components: usize) -> Result<Vec<NativeFileDragItem>, NativeFileDragError> {
    ActivePlatform::prepare_native_file_drag(candidates, strip_components)
}

pub fn start_native_file_drag(
    window: &tauri::WebviewWindow<Wry>,
    items: &[NativeFileDragItem],
    stream_provider: NativeFileDragStreamProvider,
    context: NativeFileDragJobContext<'_>,
) -> Result<NativeFileDragStart, NativeFileDragError> {
    ActivePlatform::start_native_file_drag(window, items, stream_provider, context)
}

/// Localized text for the extraction overwrite prompt. Button labels carry
/// Windows-style `&` mnemonics; other platforms convert them.
pub(crate) struct OverwritePrompt<'a> {
    pub title: &'a str,
    pub instruction: &'a str,
    pub content: &'a str,
    pub replace: &'a str,
    pub replace_all: &'a str,
    pub skip: &'a str,
    pub skip_all: &'a str,
    pub rename_all: &'a str,
    pub cancel: &'a str,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum OverwritePromptChoice {
    Replace,
    ReplaceAll,
    Skip,
    SkipAll,
    RenameAll,
    Cancel,
}

/// Shows every overwrite choice in one native dialog, blocking the calling
/// worker thread until the user answers or `cancellation` fires (which closes
/// the dialog as `Cancel`). The dialog is attached to `owner` only while that
/// window is visible and not minimized. Returns `None` when the dialog could
/// not be shown, so the caller falls back to chained three-button prompts.
pub(crate) fn show_overwrite_prompt(
    prompt: &OverwritePrompt<'_>,
    app: &tauri::AppHandle,
    owner: Option<&tauri::WebviewWindow>,
    cancellation: &zmanager_core::jobs::CancellationToken,
) -> Option<OverwritePromptChoice> {
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        windows_overwrite_prompt::show(prompt, owner, cancellation)
    }
    #[cfg(target_os = "macos")]
    {
        macos_overwrite_prompt::show(prompt, app, owner, cancellation)
    }
    #[cfg(target_os = "linux")]
    {
        linux_overwrite_prompt::show(prompt, app, owner, cancellation)
    }
}

/// Runs `show` on the main thread, where AppKit and GTK UI must live, and
/// blocks the calling worker thread until it returns. `show` owns
/// cancellation: it polls the job's token and closes its dialog as `Cancel`.
#[cfg(not(target_os = "windows"))]
fn run_prompt_on_main_thread(app: &tauri::AppHandle, show: impl FnOnce() -> Option<OverwritePromptChoice> + Send + 'static) -> Option<OverwritePromptChoice> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = sender.send(show());
    })
    .ok()?;
    // A closure dropped unrun (the event loop is shutting down) disconnects
    // the channel, which reads as "could not be shown".
    receiver.recv().ok().flatten()
}

/// `time` in the user's local time zone (`YYYY-MM-DD HH:MM:SS`), when the
/// platform can convert it.
pub(crate) fn format_local_time(time: std::time::SystemTime) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        windows_overwrite_prompt::format_local_time(time)
    }
    #[cfg(unix)]
    {
        unix_local_time::format_local_time(time)
    }
}

/// Owned inputs for [`run_native_file_drag`], bundled so the dispatch can move
/// them onto a blocking thread on Windows.
pub struct NativeFileDragRun {
    pub batch_provider: Option<NativeFileDragBatchProvider>,
    pub window: tauri::WebviewWindow<Wry>,
    pub items: Vec<NativeFileDragItem>,
    pub drag_registry: crate::native_drag_session::NativeDragSessionRegistry,
    pub job_registry: crate::job_registry::JobRegistry,
    pub cancellation: zmanager_core::jobs::CancellationToken,
    pub job_id: String,
    pub job_kind: crate::job_dto::JobKindDto,
}

/// Runs [`start_native_file_drag`] to completion, choosing the execution
/// strategy the running platform requires.
///
/// Windows staging and `DoDragDrop` are synchronous, so that work runs on a
/// blocking thread to keep the disposable task window responsive while the
/// archive is materialized and Explorer owns the drag loop. Other platforms
/// drive the native drag loop from the async runtime directly.
pub async fn run_native_file_drag(run: NativeFileDragRun, stream_provider: NativeFileDragStreamProvider) -> Result<NativeFileDragStart, NativeFileDragError> {
    let batch_provider = run.batch_provider;
    let NativeFileDragRun { window, items, drag_registry, job_registry, cancellation, job_id, job_kind, .. } = run;
    #[cfg(target_os = "windows")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            start_native_file_drag(
                &window,
                &items,
                stream_provider,
                NativeFileDragJobContext { batch_provider, registry: &drag_registry, cancellation, job_id: &job_id, job_kind, job_registry: &job_registry },
            )
        })
        .await
        .unwrap_or_else(|error| Err(NativeFileDragError::new(format!("Windows drag worker stopped unexpectedly: {error}"), Some("Try dragging again."))))
    }
    #[cfg(not(target_os = "windows"))]
    {
        start_native_file_drag(
            &window,
            &items,
            stream_provider,
            NativeFileDragJobContext { batch_provider, registry: &drag_registry, cancellation, job_id: &job_id, job_kind, job_registry: &job_registry },
        )
    }
}

pub fn handle_run_event(event: &tauri::RunEvent, inbox: &NativeLaunchInbox) {
    #[cfg(target_os = "macos")]
    macos::handle_run_event(event, inbox);
    #[cfg(not(target_os = "macos"))]
    let _ = (event, inbox);
}

/// Wait for the macOS App Group container to become usable. Non-macOS targets
/// have no App Group and report success immediately.
pub fn wait_for_app_group(timeout: std::time::Duration) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::wait_for_app_group(timeout)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = timeout;
        true
    }
}

/// Diagnostic log directory used by the headless `--postinstall` launch.
pub fn postinstall_diagnostic_log_directory() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    {
        macos::postinstall_diagnostic_log_directory()
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// First-run shell-integration checklist for the running platform.
///
/// Platforms whose shell integration needs no user approval report a complete
/// checklist with no steps.
pub fn shell_integration_setup() -> crate::dto::ShellIntegrationSetupDto {
    #[cfg(target_os = "macos")]
    {
        macos::shell_integration_setup()
    }
    #[cfg(not(target_os = "macos"))]
    {
        crate::dto::ShellIntegrationSetupDto { complete: true, steps: Vec::new() }
    }
}

/// Open the OS settings page holding the shell-integration switches.
pub fn open_shell_integration_settings(target: Option<crate::dto::ShellIntegrationSettingsTarget>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::open_shell_integration_settings(target.unwrap_or(crate::dto::ShellIntegrationSettingsTarget::Extensions))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = target;
        Err("shell integration settings are not applicable on this platform".to_owned())
    }
}

pub fn macos_finder_integration(action: crate::dto::FinderIntegrationAction) -> Result<crate::dto::FinderIntegrationDto, String> {
    #[cfg(target_os = "macos")]
    {
        macos::macos_finder_integration(action)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = action;
        Err("Finder integration is only available on macOS".into())
    }
}

pub fn windows_shell_integration_status() -> Result<crate::dto::WindowsShellIntegrationStatusDto, String> {
    windows_shell_integration::status()
}

pub fn enable_windows_shell_integration(take_over: bool) -> Result<crate::dto::WindowsShellIntegrationStatusDto, String> {
    windows_shell_integration::enable(take_over)
}

pub fn disable_windows_shell_integration(restore_previous: bool) -> Result<crate::dto::WindowsShellIntegrationStatusDto, String> {
    windows_shell_integration::disable(restore_previous)
}

pub fn shutdown() {
    #[cfg(target_os = "macos")]
    macos::shutdown();
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    staged_file_drag::cleanup_retained_drag_roots();
}

#[allow(dead_code)]
pub fn quick_action_registers_single_instance(is_normal_singleton: bool) -> bool {
    if cfg!(target_os = "linux") { true } else { is_normal_singleton }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn shell_integration_setup_requires_no_action_on_this_platform() {
        let setup = shell_integration_setup();
        assert!(setup.complete && setup.steps.is_empty());
        assert_eq!(open_shell_integration_settings(None), Err("shell integration settings are not applicable on this platform".to_owned()));
    }

    #[test]
    fn active_platform_declares_each_cross_platform_capability_family() {
        fn assert_platform<T>()
        where
            T: CapabilityInspector
                + MainWindowConfigurator
                + SystemFileIconProvider
                + DefaultHandlerController
                + SecureFileProtector
                + DiagnosticLogPolicy
                + NativeFileDragAdapter,
        {
        }

        assert_platform::<ActivePlatform>();
    }

    #[cfg(unix)]
    #[test]
    fn successful_secure_file_protection_enforces_owner_only_mode() {
        use std::os::unix::fs::PermissionsExt as _;

        let path = std::env::temp_dir().join(format!("zmanager-secure-file-contract-{}", std::process::id()));
        let file = std::fs::OpenOptions::new().create(true).truncate(true).write(true).open(&path).expect("test file should be created");
        set_owner_only_file_permissions(&file).expect("owner-only protection should succeed");
        let mode = std::fs::metadata(&path).expect("protected file should exist").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_file(path);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_secure_file_protection_never_reports_false_success() {
        let path = std::env::temp_dir().join(format!("zmanager-secure-file-contract-{}", std::process::id()));
        let file = std::fs::File::create(&path).expect("test file should be created");
        let error = ActivePlatform::set_owner_only_file_permissions(&file).expect_err("missing ACL implementation must be explicit");
        assert_eq!(error.kind, NativeCapabilityOperationErrorKind::Unavailable);
        let _ = std::fs::remove_file(path);
    }
}
