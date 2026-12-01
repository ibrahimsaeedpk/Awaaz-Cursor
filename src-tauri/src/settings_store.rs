use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use awaaz_core_types::settings::{AppSettings, normalize_process_name};
use tauri::{AppHandle, Manager};

use crate::audio::{AudioPlayer, Microphone};
use crate::input::{InputConfig, InputHooks};
use crate::secrets::SecretStore;
use crate::session::SessionController;
use crate::session_model::SessionHistory;
use tempfile::NamedTempFile;

const MAX_SETTINGS_BYTES: u64 = 64 * 1024;

pub struct AppState {
    pub settings: Mutex<AppSettings>,
    pub store: SettingsStore,
    pub secrets: SecretStore,
    pub session: SessionController,
    pub input_config: Arc<RwLock<InputConfig>>,
    pub input_hooks: Mutex<Option<InputHooks>>,
    pub microphone: Arc<Microphone>,
    pub audio_player: Arc<AudioPlayer>,
    pub history: Arc<Mutex<SessionHistory>>,
}

impl AppState {
    pub fn settings_snapshot(&self) -> Result<AppSettings, String> {
        self.settings
            .lock()
            .map(|settings| settings.clone())
            .map_err(|_| "Application settings are unavailable.".to_owned())
    }
}

pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(app: &AppHandle) -> Result<Self, String> {
        let directory = app
            .path()
            .app_data_dir()
            .map_err(|_| "The application data directory is unavailable.".to_owned())?;
        fs::create_dir_all(&directory)
            .map_err(|_| "The application data directory could not be created.".to_owned())?;
        Ok(Self {
            path: directory.join("settings.json"),
        })
    }

    pub fn load_or_default(&self) -> AppSettings {
        self.load().unwrap_or_default()
    }

    pub fn load(&self) -> Result<AppSettings, String> {
        let metadata = fs::metadata(&self.path)
            .map_err(|_| "Settings have not been configured yet.".to_owned())?;
        if metadata.len() > MAX_SETTINGS_BYTES {
            return Err("Settings file exceeds the safe size limit.".to_owned());
        }
        let bytes = fs::read(&self.path).map_err(|_| "Settings could not be read.".to_owned())?;
        let mut settings: AppSettings = serde_json::from_slice(&bytes)
            .map_err(|_| "Settings file is not valid JSON.".to_owned())?;
        let migrated = settings.migrate_retired_models();
        settings
            .validate()
            .map_err(|error| format!("Settings validation failed: {error}"))?;
        if migrated {
            // Best effort: the migrated value is already in memory, and the next
            // save from the UI writes it again if this write fails.
            let _ = self.save(&settings);
        }
        Ok(settings)
    }

    pub fn save(&self, settings: &AppSettings) -> Result<(), String> {
        settings
            .validate()
            .map_err(|error| format!("Settings validation failed: {error}"))?;
        let bytes = serde_json::to_vec_pretty(settings)
            .map_err(|_| "Settings could not be encoded.".to_owned())?;
        if bytes.len() as u64 > MAX_SETTINGS_BYTES {
            return Err("Settings exceed the safe size limit.".to_owned());
        }

        let parent = self
            .path
            .parent()
            .ok_or_else(|| "Settings path has no parent directory.".to_owned())?;
        let mut temporary = NamedTempFile::new_in(parent)
            .map_err(|_| "A temporary settings file could not be created.".to_owned())?;
        temporary
            .write_all(&bytes)
            .and_then(|_| temporary.as_file().sync_all())
            .map_err(|_| "Settings could not be written safely.".to_owned())?;
        temporary
            .persist(&self.path)
            .map_err(|_| "Settings could not be committed.".to_owned())?;
        Ok(())
    }

    pub fn parse_import(&self, input: &str) -> Result<AppSettings, String> {
        if input.len() as u64 > MAX_SETTINGS_BYTES {
            return Err("Imported settings exceed the safe size limit.".to_owned());
        }
        let mut settings: AppSettings = serde_json::from_str(input)
            .map_err(|_| "Imported settings are not valid JSON.".to_owned())?;
        settings.migrate_retired_models();
        settings
            .validate()
            .map_err(|error| format!("Imported settings validation failed: {error}"))?;
        Ok(settings)
    }
}

pub fn is_process_blocked(process_name: &str, settings: &AppSettings) -> bool {
    let Ok(normalized) = normalize_process_name(process_name) else {
        return true;
    };
    settings
        .privacy
        .blocked_apps
        .iter()
        .filter_map(|app| normalize_process_name(app).ok())
        .any(|app| app == normalized)
}

#[cfg(test)]
mod tests {
    use super::is_process_blocked;
    use awaaz_core_types::settings::AppSettings;

    #[test]
    fn blocks_default_sensitive_apps_case_insensitively() {
        let settings = AppSettings::default();
        assert!(is_process_blocked("KeePass.exe", &settings));
        assert!(is_process_blocked("WindowsSecurity.exe", &settings));
        assert!(!is_process_blocked("chrome.exe", &settings));
    }

    #[test]
    fn blocks_untrusted_process_names() {
        let settings = AppSettings::default();
        assert!(is_process_blocked("..\\keepass.exe", &settings));
    }
}
