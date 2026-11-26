use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::Manager;

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 1024;
const MAX_IDENTIFIER_LENGTH: usize = 64;

pub struct DiagnosticLog {
    path: PathBuf,
    backup_path: PathBuf,
    access: Mutex<()>,
}

pub struct DiagnosticEvent {
    pub timestamp_ms: i64,
    pub session_id: String,
    pub stage: &'static str,
    pub provider: &'static str,
    pub elapsed_ms: u64,
    pub ok: bool,
    pub element_count: usize,
    pub had_image: bool,
    pub error_code: &'static str,
}

#[derive(Serialize)]
struct EventRecord<'a> {
    timestamp_ms: i64,
    session_id: &'a str,
    stage: &'a str,
    provider: &'a str,
    elapsed_ms: u64,
    ok: bool,
    element_count: usize,
    had_image: bool,
    error_code: &'a str,
}

impl DiagnosticLog {
    pub fn new(app: &tauri::AppHandle) -> Result<Self, String> {
        let directory = app
            .path()
            .app_data_dir()
            .map_err(|_| "Diagnostic logging is unavailable.".to_owned())?
            .join("logs");
        fs::create_dir_all(&directory)
            .map_err(|_| "Diagnostic logs could not be initialized.".to_owned())?;
        let path = directory.join("awaaz.log");
        let backup_path = directory.join("awaaz.log.1");
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|_| "The diagnostic log could not be opened.".to_owned())?;
        Ok(Self {
            path,
            backup_path,
            access: Mutex::new(()),
        })
    }

    pub fn record(&self, event: DiagnosticEvent) {
        let Some(line) = serialize_event(&event) else {
            return;
        };
        let Ok(_access) = self.access.lock() else {
            return;
        };
        if rotate_if_needed(&self.path, &self.backup_path, line.len() as u64).is_err() {
            return;
        }
        let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        else {
            return;
        };
        if file.write_all(&line).is_err() {
            return;
        }
        let _ = file.flush();
    }
}

fn serialize_event(event: &DiagnosticEvent) -> Option<Vec<u8>> {
    if !valid_session_id(&event.session_id)
        || event.stage.is_empty()
        || !valid_token(event.stage)
        || !valid_token(event.provider)
        || !valid_token(event.error_code)
    {
        return None;
    }
    let record = EventRecord {
        timestamp_ms: event.timestamp_ms,
        session_id: event.session_id.as_str(),
        stage: event.stage,
        provider: event.provider,
        elapsed_ms: event.elapsed_ms,
        ok: event.ok,
        element_count: event.element_count,
        had_image: event.had_image,
        error_code: event.error_code,
    };
    let mut line = serde_json::to_vec(&record).ok()?;
    if line.len() >= MAX_EVENT_BYTES {
        return None;
    }
    line.push(b'\n');
    Some(line)
}

fn valid_session_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_IDENTIFIER_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn valid_token(value: &str) -> bool {
    value.len() <= MAX_IDENTIFIER_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_' || byte == b'-')
}

fn rotate_if_needed(path: &Path, backup_path: &Path, incoming_len: u64) -> std::io::Result<()> {
    let current_len = match fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !should_rotate(current_len, incoming_len) {
        return Ok(());
    }
    match fs::remove_file(backup_path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::rename(path, backup_path)
}

fn should_rotate(current_len: u64, incoming_len: u64) -> bool {
    current_len >= MAX_LOG_BYTES || current_len.saturating_add(incoming_len) > MAX_LOG_BYTES
}

#[cfg(test)]
mod tests {
    use super::{DiagnosticEvent, MAX_EVENT_BYTES, MAX_LOG_BYTES, serialize_event, should_rotate};
    use serde_json::Value;

    fn valid_event() -> DiagnosticEvent {
        DiagnosticEvent {
            timestamp_ms: 1_700_000_000_123,
            session_id: "Session-01".to_owned(),
            stage: "screen-capture",
            provider: "openai",
            elapsed_ms: 321,
            ok: true,
            element_count: 4,
            had_image: false,
            error_code: "none",
        }
    }

    #[test]
    fn serializes_only_the_approved_diagnostic_fields() {
        let line = serialize_event(&valid_event()).unwrap();
        assert_eq!(line.last(), Some(&b'\n'));
        let value: Value = serde_json::from_slice(&line).unwrap();
        let expected = serde_json::json!({
            "timestamp_ms": 1_700_000_000_123_i64,
            "session_id": "Session-01",
            "stage": "screen-capture",
            "provider": "openai",
            "elapsed_ms": 321_u64,
            "ok": true,
            "element_count": 4_usize,
            "had_image": false,
            "error_code": "none"
        });
        assert_eq!(value, expected);
    }

    #[test]
    fn accepts_absent_provider_and_error_code() {
        let mut event = valid_event();
        event.provider = "";
        event.error_code = "";
        let line = serialize_event(&event).unwrap();
        let value: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(value["provider"], "");
        assert_eq!(value["error_code"], "");
    }

    #[test]
    fn rejects_sensitive_values_and_invalid_identifiers() {
        let mut event = valid_event();
        event.session_id = "device name".to_owned();
        assert!(serialize_event(&event).is_none());

        let mut event = valid_event();
        event.stage = "ScreenContext";
        assert!(serialize_event(&event).is_none());

        let mut event = valid_event();
        event.provider = "https://example.test";
        assert!(serialize_event(&event).is_none());

        let mut event = valid_event();
        event.error_code = "api_key=secret";
        assert!(serialize_event(&event).is_none());

        let mut event = valid_event();
        event.session_id = "session_01".to_owned();
        assert!(serialize_event(&event).is_none());

        let mut event = valid_event();
        event.stage = "";
        assert!(serialize_event(&event).is_none());

        let mut event = valid_event();
        event.session_id = "a".repeat(65);
        assert!(serialize_event(&event).is_none());

        let mut event = valid_event();
        event.provider = "provider1";
        assert!(serialize_event(&event).is_none());
    }

    #[test]
    fn bounds_the_complete_json_line() {
        let mut event = valid_event();
        event.timestamp_ms = i64::MAX;
        event.session_id = "A".repeat(64);
        let stage: &'static str = Box::leak("a".repeat(64).into_boxed_str());
        let provider: &'static str = Box::leak("b".repeat(64).into_boxed_str());
        let error_code: &'static str = Box::leak("c".repeat(64).into_boxed_str());
        event.stage = stage;
        event.provider = provider;
        event.elapsed_ms = u64::MAX;
        event.element_count = usize::MAX;
        event.error_code = error_code;
        let line = serialize_event(&event).unwrap();
        assert!(line.len() <= MAX_EVENT_BYTES);
        assert_eq!(line.iter().filter(|byte| **byte == b'\n').count(), 1);
        assert!(serde_json::from_slice::<Value>(&line).is_ok());
    }

    #[test]
    fn rotates_before_a_write_would_exceed_the_limit() {
        assert!(!should_rotate(MAX_LOG_BYTES - 1, 1));
        assert!(should_rotate(MAX_LOG_BYTES - 1, 2));
        assert!(should_rotate(MAX_LOG_BYTES, 1));
        assert!(should_rotate(u64::MAX, 1));
    }
}
