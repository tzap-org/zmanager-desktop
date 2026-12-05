use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::State;

const LOG_DIRECTORY_NAME: &str = "logs";

pub(crate) fn current_thread_id() -> String {
    format!("{}:{:?}", std::process::id(), std::thread::current().id())
}
const LOG_FILE_NAME: &str = "zmanager-diagnostics.log";
const PREVIOUS_LOG_FILE_NAME: &str = "zmanager-diagnostics.previous.log";
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PENDING_EVENTS: usize = 128;
const MAX_FIELDS: usize = 24;
const MAX_NAME_CHARS: usize = 64;
const MAX_STRING_CHARS: usize = 8_192;
const MAX_ERROR_STACK_CHARS: usize = 32_768;
const MAX_RECENT_ENTRIES: usize = 300;

pub(crate) struct DiagnosticHeartbeat {
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl DiagnosticHeartbeat {
    pub(crate) fn start(interval: Duration, mut tick: impl FnMut() + Send + 'static) -> Self {
        let (stop, stopped) = mpsc::channel();
        let worker = thread::spawn(move || {
            while stopped.recv_timeout(interval) == Err(mpsc::RecvTimeoutError::Timeout) {
                tick();
            }
        });
        Self { stop, worker: Some(worker) }
    }
}

impl Drop for DiagnosticHeartbeat {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticEventRequest {
    pub scope: String,
    pub name: String,
    pub level: Option<String>,
    #[serde(default)]
    pub fields: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticLogInfoDto {
    pub enabled: bool,
    pub path: Option<String>,
    pub session_id: String,
    pub location: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticLogTailDto {
    pub entries: Vec<String>,
    pub finder_extension_entries: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DiagnosticLog {
    session_id: Arc<String>,
    process_id: u32,
    verbose_enabled: bool,
    inner: Arc<Mutex<DiagnosticLogState>>,
}

#[derive(Debug, Default)]
struct DiagnosticLogState {
    path: Option<PathBuf>,
    location: Option<&'static str>,
    pending_lines: Vec<String>,
    sequence: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagnosticLogEntry<'a> {
    timestamp_unix_ms: u64,
    session_id: &'a str,
    process_id: u32,
    sequence: u64,
    level: String,
    scope: String,
    name: String,
    fields: BTreeMap<String, Value>,
}

impl DiagnosticLog {
    pub fn new() -> Self {
        Self::from_startup_options(std::env::args_os().skip(1), std::env::var_os("ZMANAGER_VERBOSE_DIAGNOSTICS").as_deref())
    }

    fn from_startup_options(mut arguments: impl Iterator<Item = OsString>, verbose_env: Option<&OsStr>) -> Self {
        let timestamp = unix_timestamp_ms();
        let process_id = std::process::id();
        let verbose_enabled =
            verbose_env.and_then(OsStr::to_str).is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
                || arguments.any(|argument| argument == "--verbose-diagnostics");
        Self {
            session_id: Arc::new(format!("{timestamp}-{process_id}")),
            process_id,
            verbose_enabled,
            inner: Arc::new(Mutex::new(DiagnosticLogState::default())),
        }
    }

    pub fn verbose_enabled(&self) -> bool {
        self.verbose_enabled
    }

    pub fn initialize(&self, user_log_directory: Option<PathBuf>, prefer_user_log_directory: bool) -> io::Result<()> {
        let install_log_directory = std::env::current_exe().ok().and_then(|path| path.parent().map(|parent| parent.join(LOG_DIRECTORY_NAME)));

        self.initialize_with_directories(install_log_directory.as_deref(), user_log_directory.as_deref(), prefer_user_log_directory)
    }

    fn initialize_with_directories(
        &self,
        install_log_directory: Option<&Path>,
        user_log_directory: Option<&Path>,
        prefer_user_log_directory: bool,
    ) -> io::Result<()> {
        if prefer_user_log_directory {
            let directory = user_log_directory.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "user log directory unavailable"))?;
            self.activate(directory, "user")?;
            self.record(
                "diagnostics",
                "initialized",
                fields([("location", Value::String("user".to_string())), ("installationLocationAllowed", Value::Bool(false))]),
            )?;
            return Ok(());
        }

        let primary_result = install_log_directory
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "installation directory unavailable"))
            .and_then(|directory| self.activate(directory, "installation"));

        if primary_result.is_ok() {
            self.record(
                "diagnostics",
                "initialized",
                fields([("location", Value::String("installation".to_string())), ("primaryLocationAvailable", Value::Bool(true))]),
            )?;
            return Ok(());
        }

        let Some(user_log_directory) = user_log_directory else {
            return primary_result;
        };
        let primary_error_kind = primary_result.as_ref().err().map(|error| format!("{:?}", error.kind())).unwrap_or_else(|| "Unknown".to_string());
        self.activate(user_log_directory, "userFallback")?;
        self.record(
            "diagnostics",
            "initialized",
            fields([
                ("location", Value::String("userFallback".to_string())),
                ("primaryLocationAvailable", Value::Bool(false)),
                ("primaryErrorKind", Value::String(primary_error_kind)),
            ]),
        )
    }

    pub fn record(&self, scope: impl Into<String>, name: impl Into<String>, fields: BTreeMap<String, Value>) -> io::Result<()> {
        self.record_with_level("info", scope, name, fields)
    }

    pub fn record_verbose(&self, scope: impl Into<String>, name: impl Into<String>, fields: BTreeMap<String, Value>) -> io::Result<()> {
        self.record_with_level("debug", scope, name, fields)
    }

    pub fn record_with_level(&self, level: &str, scope: impl Into<String>, name: impl Into<String>, fields: BTreeMap<String, Value>) -> io::Result<()> {
        if level == "debug" && !self.verbose_enabled {
            return Ok(());
        }
        let mut state = self.inner.lock().expect("diagnostic log lock poisoned");
        state.sequence = state.sequence.saturating_add(1);
        let entry = DiagnosticLogEntry {
            timestamp_unix_ms: unix_timestamp_ms(),
            session_id: &self.session_id,
            process_id: self.process_id,
            sequence: state.sequence,
            level: match level {
                "debug" | "info" | "warn" | "error" => level.to_string(),
                _ => "info".to_string(),
            },
            scope: sanitize_name(scope.into()),
            name: sanitize_name(name.into()),
            fields: sanitize_fields(fields),
        };
        let line = serde_json::to_string(&entry).map_err(|error| io::Error::other(format!("unable to serialize diagnostic event: {error}")))?;

        if let Some(path) = state.path.as_deref() {
            append_line(path, &line)?;
        } else {
            if state.pending_lines.len() == MAX_PENDING_EVENTS {
                state.pending_lines.remove(0);
            }
            state.pending_lines.push(line);
        }
        Ok(())
    }

    pub fn recent_lines(&self, limit: usize) -> io::Result<Vec<String>> {
        let state = self.inner.lock().expect("diagnostic log lock poisoned");
        let Some(path) = state.path.as_deref() else {
            return Ok(Vec::new());
        };
        let limit = limit.clamp(1, MAX_RECENT_ENTRIES);
        let previous_path = path.with_file_name(PREVIOUS_LOG_FILE_NAME);
        let mut lines = Vec::new();
        for source in [&previous_path, path] {
            if !source.exists() {
                continue;
            }
            let contents = fs::read_to_string(source)?;
            lines.extend(contents.lines().map(str::to_owned));
        }
        if lines.len() > limit {
            lines.drain(..lines.len() - limit);
        }
        Ok(lines)
    }

    pub fn info(&self) -> DiagnosticLogInfoDto {
        let state = self.inner.lock().expect("diagnostic log lock poisoned");
        DiagnosticLogInfoDto {
            enabled: state.path.is_some(),
            path: state.path.as_ref().map(|path| path.to_string_lossy().to_string()),
            session_id: (*self.session_id).clone(),
            location: state.location.unwrap_or("unavailable").to_string(),
        }
    }

    fn activate(&self, directory: &Path, location: &'static str) -> io::Result<()> {
        fs::create_dir_all(directory)?;
        let path = directory.join(LOG_FILE_NAME);
        rotate_if_needed(&path, 0)?;
        OpenOptions::new().create(true).append(true).open(&path)?;

        let mut state = self.inner.lock().expect("diagnostic log lock poisoned");
        for line in &state.pending_lines {
            append_line(&path, line)?;
        }
        state.pending_lines.clear();
        state.path = Some(path);
        state.location = Some(location);
        Ok(())
    }
}

#[tauri::command]
pub fn record_diagnostic_event(request: DiagnosticEventRequest, state: State<'_, DiagnosticLog>) -> Result<(), crate::error::CommandErrorDto> {
    state
        .record_with_level(request.level.as_deref().unwrap_or("info"), request.scope, request.name, request.fields)
        .map_err(|_| crate::error::CommandErrorDto::io_error("Unable to write diagnostics", true))
}

#[tauri::command]
pub fn diagnostic_log_info(state: State<'_, DiagnosticLog>) -> DiagnosticLogInfoDto {
    state.info()
}

#[tauri::command]
pub fn diagnostic_log_tail(state: State<'_, DiagnosticLog>) -> Result<DiagnosticLogTailDto, crate::error::CommandErrorDto> {
    state
        .recent_lines(MAX_RECENT_ENTRIES)
        .map(|entries| DiagnosticLogTailDto { entries, finder_extension_entries: crate::platform::recent_finder_extension_log_lines(MAX_RECENT_ENTRIES) })
        .map_err(|_| crate::error::CommandErrorDto::io_error("Unable to read diagnostics", true))
}

pub fn fields<const N: usize>(entries: [(&str, Value); N]) -> BTreeMap<String, Value> {
    entries.into_iter().map(|(key, value)| (key.to_string(), value)).collect()
}

fn append_line(path: &Path, line: &str) -> io::Result<()> {
    rotate_if_needed(path, line.len().saturating_add(1) as u64)?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    // Keep each JSON record and its delimiter in one append operation. Several
    // isolated quick-action processes can write this same diagnostics file at
    // once, so splitting these writes can merge adjacent process records.
    let mut record = Vec::with_capacity(line.len() + 1);
    record.extend_from_slice(line.as_bytes());
    record.push(b'\n');
    file.write_all(&record)?;
    file.flush()
}

fn rotate_if_needed(path: &Path, incoming_bytes: u64) -> io::Result<()> {
    let current_bytes = fs::metadata(path).map(|metadata| metadata.len()).unwrap_or(0);
    if current_bytes.saturating_add(incoming_bytes) <= MAX_LOG_BYTES {
        return Ok(());
    }

    let previous_path = path.with_file_name(PREVIOUS_LOG_FILE_NAME);
    if previous_path.exists() {
        fs::remove_file(&previous_path)?;
    }
    if path.exists() {
        fs::rename(path, previous_path)?;
    }
    Ok(())
}

fn sanitize_fields(input: BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    input
        .into_iter()
        .take(MAX_FIELDS)
        .map(|(key, value)| {
            let safe_key = sanitize_name(key);
            let safe_value = if is_sensitive_key(&safe_key) {
                Value::String("[REDACTED]".to_string())
            } else if is_path_key(&safe_key) {
                Value::String("[REDACTED_PATH]".to_string())
            } else {
                let max_chars = if safe_key == "errorStack" { MAX_ERROR_STACK_CHARS } else { MAX_STRING_CHARS };
                sanitize_value(value, max_chars)
            };
            (safe_key, safe_value)
        })
        .collect()
}

fn sanitize_value(value: Value, max_string_chars: usize) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value,
        Value::String(value) => Value::String(sanitize_diagnostic_text(value, max_string_chars)),
        Value::Array(_) | Value::Object(_) => Value::String("[UNSUPPORTED]".to_string()),
    }
}

fn sanitize_diagnostic_text(mut value: String, max_chars: usize) -> String {
    for variable in ["HOME", "USERPROFILE"] {
        if let Some(home) = std::env::var_os(variable).filter(|path| !path.is_empty()) {
            let home = home.to_string_lossy();
            if !home.is_empty() {
                value = value.replace(home.as_ref(), "<home>");
            }
        }
    }
    for marker in ["password", "passphrase", "secret", "token", "authorization", "api_key", "api-key"] {
        let mut cursor = 0;
        loop {
            let lower = value.to_ascii_lowercase();
            let Some(start) = lower[cursor..].find(marker).map(|offset| cursor + offset) else { break };
            let mut value_start = start + marker.len();
            while value.as_bytes().get(value_start).is_some_and(u8::is_ascii_whitespace) {
                value_start += 1;
            }
            if !matches!(value.as_bytes().get(value_start), Some(b'=' | b':')) {
                cursor = start + marker.len();
                if cursor >= value.len() {
                    break;
                }
                continue;
            }
            value_start += 1;
            while value.as_bytes().get(value_start).is_some_and(u8::is_ascii_whitespace) {
                value_start += 1;
            }
            let mut value_end = value_start;
            while value.as_bytes().get(value_end).is_some_and(|byte| !byte.is_ascii_whitespace() && !matches!(*byte, b',' | b';')) {
                value_end += 1;
            }
            if value_end == value_start {
                cursor = value_start;
                if cursor >= value.len() {
                    break;
                }
                continue;
            }
            value.replace_range(value_start..value_end, "[REDACTED]");
            cursor = value_start + "[REDACTED]".len();
            if cursor >= value.len() {
                break;
            }
        }
    }
    let lower = value.to_ascii_lowercase();
    if let Some(start) = lower.find("bearer ") {
        let token_start = start + "bearer ".len();
        let mut token_end = token_start;
        while value.as_bytes().get(token_end).is_some_and(|byte| !byte.is_ascii_whitespace() && !matches!(*byte, b',' | b';')) {
            token_end += 1;
        }
        if token_end > token_start {
            value.replace_range(token_start..token_end, "[REDACTED]");
        }
    }
    value.chars().take(max_chars).collect()
}

fn sanitize_name(value: String) -> String {
    value
        .chars()
        .take(MAX_NAME_CHARS)
        .map(|character| if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') { character } else { '_' })
        .collect()
}

fn is_sensitive_key(key: &str) -> bool {
    let normalized = normalized_key(key);
    // "key" subsumes the narrower "privatekey"/"apikey" spellings, and "auth"
    // catches bearer tokens arriving as `auth`/`authorization`. Over-redacting a
    // diagnostic field is cheap; leaking a credential into a log file is not.
    ["password", "passphrase", "secret", "credential", "key", "token", "auth"].iter().any(|sensitive| normalized.contains(sensitive))
}

fn is_path_key(key: &str) -> bool {
    let normalized = normalized_key(key);
    normalized.contains("path") && !normalized.ends_with("pathcount")
}

fn normalized_key(key: &str) -> String {
    key.chars().filter(|character| character.is_ascii_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn unix_timestamp_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis().min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("zmanager-diagnostics-{name}-{}-{}", std::process::id(), unix_timestamp_ms()))
    }

    #[test]
    fn buffers_startup_events_then_writes_json_lines() {
        let log = DiagnosticLog::new();
        log.record("startup", "classified", fields([("action", Value::String("compressZip".to_string()))])).unwrap();

        let directory = unique_temp_directory("buffer");
        log.activate(&directory, "installation").unwrap();
        let content = fs::read_to_string(directory.join(LOG_FILE_NAME)).unwrap();
        let event: Value = serde_json::from_str(content.lines().next().unwrap()).unwrap();

        assert_eq!(event["scope"], "startup");
        assert_eq!(event["name"], "classified");
        assert_eq!(event["fields"]["action"], "compressZip");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn heartbeat_releases_worker_state_when_create_panics() {
        let (sender, receiver) = mpsc::channel();
        let result = std::panic::catch_unwind(|| {
            let _heartbeat = DiagnosticHeartbeat::start(Duration::from_secs(60), move || {
                let _ = sender.send(());
            });
            panic!("simulated create worker panic");
        });
        assert!(result.is_err());
        assert_eq!(receiver.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn startup_controls_enable_debug_for_buffered_and_live_events() {
        let cases = [
            ("default", None, None, false),
            ("disabled", Some("0"), None, false),
            ("invalid", Some("debug"), None, false),
            ("env", Some("1"), None, true),
            ("env-alias", Some(" YES "), None, true),
            ("flag", None, Some("--verbose-diagnostics"), true),
            ("flag-with-disabled-env", Some("0"), Some("--verbose-diagnostics"), true),
        ];
        for (name, verbose_env, argument, expected_verbose) in cases {
            let directory = unique_temp_directory(name);
            let log = DiagnosticLog::from_startup_options(argument.into_iter().map(OsString::from), verbose_env.map(OsStr::new));
            log.record("startup", "info", fields([])).unwrap();
            log.record_verbose("startup", "debug", fields([])).unwrap();
            log.activate(&directory, "user").unwrap();
            log.record_with_level("warn", "runtime", "warn", fields([])).unwrap();
            log.record_with_level("error", "runtime", "error", fields([])).unwrap();
            log.record_with_level("debug", "runtime", "debug", fields([])).unwrap();

            let levels: Vec<String> =
                log.recent_lines(10).unwrap().iter().map(|line| serde_json::from_str::<Value>(line).unwrap()["level"].as_str().unwrap().to_owned()).collect();
            fs::remove_dir_all(directory).unwrap();
            let expected = if expected_verbose { vec!["info", "debug", "warn", "error", "debug"] } else { vec!["info", "warn", "error"] };
            assert_eq!(levels, expected, "{name}");
        }
    }

    #[test]
    fn rollover_replaces_the_previous_file_and_keeps_both_generations_in_the_tail() {
        let directory = unique_temp_directory("rollover");
        let log = DiagnosticLog::new();
        log.activate(&directory, "user").unwrap();
        let previous_path = directory.join(PREVIOUS_LOG_FILE_NAME);
        fs::write(&previous_path, "{\"name\":\"expired\"}\n").unwrap();
        let mut active_line = String::from("{\"name\":\"beforeRollover\"}");
        active_line.extend(std::iter::repeat_n(' ', MAX_LOG_BYTES as usize - active_line.len() - 1));
        active_line.push('\n');
        fs::write(directory.join(LOG_FILE_NAME), &active_line).unwrap();

        log.record("diagnostics", "afterRollover", fields([("password", Value::String("test-secret".into()))])).unwrap();

        let previous = fs::read_to_string(previous_path).unwrap();
        let lines = log.recent_lines(10).unwrap();
        fs::remove_dir_all(directory).unwrap();
        assert_eq!(previous, active_line);
        assert_eq!(lines.len(), 2);
        let before: Value = serde_json::from_str(&lines[0]).unwrap();
        let after: Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(before["name"], "beforeRollover");
        assert_eq!(after["name"], "afterRollover");
        assert_eq!(after["fields"]["password"], "[REDACTED]");
        assert!(!lines[1].contains("test-secret"));
    }

    #[test]
    fn persists_error_levels_and_returns_recent_events_for_export() {
        let directory = unique_temp_directory("recent-events");
        let log = DiagnosticLog::new();
        log.activate(&directory, "user").unwrap();
        log.record_with_level(
            "error",
            "contextMenu",
            "actionDispatchFailed",
            fields([("action", Value::String("compressTzap".to_string())), ("errorStack", Value::String("stack frame".to_string()))]),
        )
        .unwrap();

        let lines = log.recent_lines(10).unwrap();
        let event: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
        assert_eq!(event["level"], "error");
        assert_eq!(event["fields"]["action"], "compressTzap");
        assert_eq!(event["fields"]["errorStack"], "stack frame");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn redacts_sensitive_fields_and_rejects_nested_payloads() {
        let sanitized = sanitize_fields(fields([
            ("password", Value::String("do-not-write".to_string())),
            ("requestToken", Value::String("opaque-token".to_string())),
            ("auth", Value::String("bearer-credential".to_string())),
            ("key", Value::String("api-key-material".to_string())),
            ("archivePath", Value::String("C:/private/file.zip".to_string())),
            ("archiveEntry", Value::String("nested/failed-file.bin".to_string())),
            ("metadata", serde_json::json!({ "nested": true })),
        ]));

        assert_eq!(sanitized["password"], "[REDACTED]");
        assert_eq!(sanitized["requestToken"], "[REDACTED]");
        assert_eq!(sanitized["auth"], "[REDACTED]");
        assert_eq!(sanitized["key"], "[REDACTED]");
        assert_eq!(sanitized["archivePath"], "[REDACTED_PATH]");
        assert_eq!(sanitized["archiveEntry"], "nested/failed-file.bin");
        assert_eq!(sanitized["metadata"], "[UNSUPPORTED]");
        assert!(!serde_json::to_string(&sanitized).unwrap().contains("do-not-write"));
        assert!(!serde_json::to_string(&sanitized).unwrap().contains("opaque-token"));
        assert!(!serde_json::to_string(&sanitized).unwrap().contains("C:/private/file.zip"));
    }

    #[test]
    fn redacts_credentials_embedded_in_error_text() {
        let sanitized =
            sanitize_fields(fields([("errorMessage", Value::String("request failed password=hunter2 Authorization=secret Bearer abc123".to_string()))]));
        assert_eq!(sanitized["errorMessage"], "request failed password=[REDACTED] Authorization=[REDACTED] Bearer [REDACTED]");
    }

    #[test]
    fn preserves_long_error_stacks_without_expanding_other_fields() {
        let sanitized = sanitize_fields(fields([
            ("errorStack", Value::String("s".repeat(MAX_ERROR_STACK_CHARS + 1))),
            ("description", Value::String("d".repeat(MAX_ERROR_STACK_CHARS + 1))),
        ]));

        assert_eq!(sanitized["errorStack"].as_str().unwrap().chars().count(), MAX_ERROR_STACK_CHARS);
        assert_eq!(sanitized["description"].as_str().unwrap().chars().count(), MAX_STRING_CHARS);
    }

    #[test]
    fn uses_reported_user_fallback_when_install_directory_is_not_writable() {
        let root = unique_temp_directory("fallback");
        fs::create_dir_all(&root).unwrap();
        let blocked_install_directory = root.join("blocked-install-directory");
        fs::write(&blocked_install_directory, "not a directory").unwrap();
        let fallback_directory = root.join("user-logs");
        let log = DiagnosticLog::new();

        log.initialize_with_directories(Some(&blocked_install_directory), Some(&fallback_directory), false).unwrap();

        let info = log.info();
        assert!(info.enabled);
        assert_eq!(info.location, "userFallback");
        assert_eq!(info.path, Some(fallback_directory.join(LOG_FILE_NAME).to_string_lossy().to_string()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn signed_bundle_policy_uses_user_directory_even_when_install_directory_is_writable() {
        let root = unique_temp_directory("signed-bundle");
        let install_directory = root.join("application-bundle");
        let user_directory = root.join("user-logs");
        let log = DiagnosticLog::new();

        log.initialize_with_directories(Some(&install_directory), Some(&user_directory), true).unwrap();

        let info = log.info();
        assert!(info.enabled);
        assert_eq!(info.location, "user");
        assert_eq!(info.path, Some(user_directory.join(LOG_FILE_NAME).to_string_lossy().to_string()));
        assert!(!install_directory.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
