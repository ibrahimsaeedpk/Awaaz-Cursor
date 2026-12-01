use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{CoreError, CoreResult};
use crate::language::Language;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplyLanguage {
    Auto,
    Urdu,
    English,
    RomanUrdu,
}

impl ReplyLanguage {
    pub fn resolve(self, spoken_language: Language) -> Language {
        match self {
            Self::Auto => spoken_language,
            Self::Urdu => Language::Urdu,
            Self::English => Language::English,
            Self::RomanUrdu => Language::RomanUrdu,
        }
    }
}

pub const SETTINGS_VERSION: u16 = 1;
pub const MAX_BLOCKED_APPS: usize = 64;
pub const MAX_MODEL_ID_LEN: usize = 128;
pub const MAX_ENDPOINT_LEN: usize = 2048;
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-opus-5-5";

/// Anthropic model IDs that the API no longer serves. Saved settings that still
/// name one of these are moved to [`DEFAULT_ANTHROPIC_MODEL`] on load, otherwise
/// every guide request would fail with a not-found error.
const RETIRED_ANTHROPIC_MODELS: &[&str] = &[
    "claude-sonnet-4-5",
    "claude-sonnet-4-5-20250929",
    "claude-opus-4-1",
    "claude-opus-4-1-20250805",
    "claude-sonnet-4-0",
    "claude-sonnet-4-20250514",
    "claude-opus-4-0",
    "claude-opus-4-20250514",
    "claude-2.0",
    "claude-2.1",
];

fn is_retired_anthropic_model(model: &str) -> bool {
    RETIRED_ANTHROPIC_MODELS.contains(&model) || model.starts_with("claude-3-")
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmProvider {
    Anthropic,
    Gemini,
    OpenAiCompatible,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SttProvider {
    Uplift,
    OpenAiCompatible,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsProvider {
    Uplift,
    WindowsSapi,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderSettings {
    pub llm: LlmProvider,
    pub llm_model: String,
    pub stt: SttProvider,
    pub stt_model: String,
    pub tts: TtsProvider,
    pub voice_id: String,
    #[serde(default)]
    pub openai_compatible_base_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VoiceSettings {
    pub rate: f32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OverlaySettings {
    pub dim: bool,
    pub caption_size: u8,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrivacySettings {
    pub send_screenshots: bool,
    pub blocked_apps: Vec<String>,
    pub local_only: bool,
    pub telemetry: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppSettings {
    pub version: u16,
    pub ui_language: Language,
    pub reply_language: ReplyLanguage,
    #[serde(default)]
    pub stt_language: Option<Language>,
    pub hotkey: String,
    pub providers: ProviderSettings,
    pub voice: VoiceSettings,
    pub overlay: OverlaySettings,
    pub privacy: PrivacySettings,
    pub start_with_windows: bool,
    pub onboarding_complete: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            ui_language: Language::Urdu,
            reply_language: ReplyLanguage::Auto,
            stt_language: None,
            hotkey: "Ctrl+Alt+Space".to_owned(),
            providers: ProviderSettings {
                llm: LlmProvider::Anthropic,
                llm_model: DEFAULT_ANTHROPIC_MODEL.to_owned(),
                stt: SttProvider::Uplift,
                stt_model: "scribe-mini".to_owned(),
                tts: TtsProvider::Uplift,
                voice_id: "v_8eelc901".to_owned(),
                openai_compatible_base_url: None,
            },
            voice: VoiceSettings { rate: 1.0 },
            overlay: OverlaySettings {
                dim: true,
                caption_size: 20,
            },
            privacy: PrivacySettings {
                send_screenshots: true,
                blocked_apps: default_blocked_apps(),
                local_only: false,
                telemetry: false,
            },
            start_with_windows: false,
            onboarding_complete: false,
        }
    }
}

pub fn default_blocked_apps() -> Vec<String> {
    [
        "keepass.exe",
        "1password.exe",
        "bitwarden.exe",
        "dashlane.exe",
        "lastpass.exe",
        "windowssecurity.exe",
        "securityhealthsso.exe",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

impl AppSettings {
    /// Replaces a retired Anthropic model ID with the current default.
    /// Returns `true` when the settings were changed.
    pub fn migrate_retired_models(&mut self) -> bool {
        if self.providers.llm == LlmProvider::Anthropic
            && is_retired_anthropic_model(&self.providers.llm_model)
        {
            self.providers.llm_model = DEFAULT_ANTHROPIC_MODEL.to_owned();
            return true;
        }
        false
    }

    pub fn validate(&self) -> CoreResult<()> {
        if self.version != SETTINGS_VERSION {
            return Err(CoreError::InvalidSettings(
                "Unsupported settings version.".to_owned(),
            ));
        }

        validate_hotkey(&self.hotkey)?;
        validate_model_id("LLM", &self.providers.llm_model)?;
        validate_model_id("STT", &self.providers.stt_model)?;
        validate_voice_id(&self.providers.voice_id)?;

        if !matches!(self.voice.rate, 0.8 | 1.0 | 1.2) {
            return Err(CoreError::InvalidSettings(
                "Speech rate must be 0.8, 1.0, or 1.2.".to_owned(),
            ));
        }

        if !(18..=28).contains(&self.overlay.caption_size) {
            return Err(CoreError::InvalidSettings(
                "Caption size must be between 18 and 28 pixels.".to_owned(),
            ));
        }

        if self.privacy.blocked_apps.len() > MAX_BLOCKED_APPS {
            return Err(CoreError::InvalidSettings(
                "Too many blocked applications.".to_owned(),
            ));
        }

        let mut normalized_apps = BTreeSet::new();
        for app in &self.privacy.blocked_apps {
            let normalized = normalize_process_name(app)?;
            if !normalized_apps.insert(normalized) {
                return Err(CoreError::InvalidSettings(
                    "Blocked application names must be unique.".to_owned(),
                ));
            }
        }

        if let Some(endpoint) = &self.providers.openai_compatible_base_url {
            validate_provider_endpoint(endpoint, self.privacy.local_only)?;
        } else if self.privacy.local_only {
            return Err(CoreError::InvalidSettings(
                "Local-only mode requires an OpenAI-compatible local endpoint.".to_owned(),
            ));
        }

        if self.privacy.local_only {
            if self.providers.llm != LlmProvider::OpenAiCompatible {
                return Err(CoreError::InvalidSettings(
                    "Local-only mode requires the OpenAI-compatible LLM provider.".to_owned(),
                ));
            }
            if self.providers.stt != SttProvider::OpenAiCompatible
                || self.providers.tts != TtsProvider::WindowsSapi
            {
                return Err(CoreError::InvalidSettings(
                    "Local-only mode requires a local STT endpoint and Windows SAPI TTS."
                        .to_owned(),
                ));
            }
        }

        Ok(())
    }
}

pub fn normalize_process_name(name: &str) -> CoreResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(CoreError::InvalidSettings(
            "Blocked application names must be 1 to 128 characters.".to_owned(),
        ));
    }
    if trimmed.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || trimmed.chars().any(char::is_control)
    {
        return Err(CoreError::InvalidSettings(
            "Blocked application entries must be executable file names only.".to_owned(),
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '))
    {
        return Err(CoreError::InvalidSettings(
            "Blocked application names contain unsupported characters.".to_owned(),
        ));
    }

    Ok(trimmed.to_ascii_lowercase())
}

pub fn validate_hotkey(hotkey: &str) -> CoreResult<()> {
    if hotkey.is_empty() || hotkey.len() > 64 || hotkey.chars().any(char::is_control) {
        return Err(CoreError::InvalidSettings(
            "Hotkey must be 1 to 64 printable characters.".to_owned(),
        ));
    }

    let parts: Vec<_> = hotkey.split('+').map(str::trim).collect();
    if parts.len() < 2 || parts.iter().any(|part| part.is_empty()) {
        return Err(CoreError::InvalidSettings(
            "Hotkey must contain at least two keys separated by '+'.".to_owned(),
        ));
    }

    let allowed_modifiers = ["ctrl", "alt", "shift", "win"];
    let mut seen_modifiers = BTreeSet::new();
    for part in &parts[..parts.len() - 1] {
        let modifier = part.to_ascii_lowercase();
        if !allowed_modifiers.contains(&modifier.as_str()) || !seen_modifiers.insert(modifier) {
            return Err(CoreError::InvalidSettings(
                "Hotkey must contain unique supported modifiers and one main key.".to_owned(),
            ));
        }
    }
    let main_key = parts.last().copied().unwrap_or_default();
    if main_key.is_empty()
        || allowed_modifiers.contains(&main_key.to_ascii_lowercase().as_str())
        || !main_key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    {
        return Err(CoreError::InvalidSettings(
            "Hotkey main key is invalid.".to_owned(),
        ));
    }

    Ok(())
}

fn validate_model_id(label: &str, model: &str) -> CoreResult<()> {
    if model.is_empty()
        || model.len() > MAX_MODEL_ID_LEN
        || model.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(CoreError::InvalidSettings(format!(
            "{label} model ID must be 1 to {MAX_MODEL_ID_LEN} non-whitespace characters."
        )));
    }
    Ok(())
}

fn validate_voice_id(voice: &str) -> CoreResult<()> {
    if voice.is_empty()
        || voice.len() > MAX_MODEL_ID_LEN
        || !voice
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(CoreError::InvalidSettings(
            "Voice ID contains unsupported characters.".to_owned(),
        ));
    }
    Ok(())
}

pub fn validate_provider_endpoint(endpoint: &str, allow_local: bool) -> CoreResult<()> {
    if endpoint.is_empty() || endpoint.len() > MAX_ENDPOINT_LEN {
        return Err(CoreError::InvalidSettings(
            "Provider endpoint has an invalid length.".to_owned(),
        ));
    }

    let url = Url::parse(endpoint).map_err(|_| {
        CoreError::InvalidSettings("Provider endpoint is not a valid URL.".to_owned())
    })?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(CoreError::InvalidSettings(
            "Provider endpoint must not contain credentials or fragments.".to_owned(),
        ));
    }

    let host = url
        .host_str()
        .ok_or_else(|| CoreError::InvalidSettings("Provider endpoint has no host.".to_owned()))?;
    let is_loopback = matches!(host, "localhost" | "127.0.0.1" | "::1");
    let is_https = url.scheme() == "https";
    let is_local_http = allow_local && is_loopback && url.scheme() == "http";
    if !is_https && !is_local_http {
        return Err(CoreError::InvalidSettings(
            "Provider endpoints must use HTTPS unless local-only mode is enabled.".to_owned(),
        ));
    }

    let private_host = match url.host() {
        Some(url::Host::Ipv4(ip)) => {
            ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified()
        }
        Some(url::Host::Ipv6(ip)) => {
            ip.is_unique_local()
                || ip.is_loopback()
                || ip.is_unspecified()
                || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
        _ => false,
    };
    if private_host && !(allow_local && is_loopback) {
        return Err(CoreError::InvalidSettings(
            "Private provider addresses require local-only mode.".to_owned(),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_anthropic_models_move_to_the_current_default() {
        let mut settings = AppSettings::default();
        settings.providers.llm_model = "claude-sonnet-4-5".to_owned();
        assert!(settings.migrate_retired_models());
        assert_eq!(settings.providers.llm_model, DEFAULT_ANTHROPIC_MODEL);

        settings.providers.llm_model = "claude-3-5-haiku-20241022".to_owned();
        assert!(settings.migrate_retired_models());

        settings.providers.llm_model = "claude-sonnet-5-5".to_owned();
        assert!(!settings.migrate_retired_models());
        assert_eq!(settings.providers.llm_model, "claude-sonnet-5-5");
    }

    #[test]
    fn model_migration_leaves_other_providers_alone() {
        let mut settings = AppSettings::default();
        settings.providers.llm = LlmProvider::OpenAiCompatible;
        settings.providers.llm_model = "claude-sonnet-4-5".to_owned();
        assert!(!settings.migrate_retired_models());
    }

    #[test]
    fn settings_without_a_spoken_language_keep_auto_detection() {
        let mut stored = serde_json::to_value(AppSettings::default()).unwrap();
        stored
            .as_object_mut()
            .unwrap()
            .remove("sttLanguage")
            .unwrap();

        let restored: AppSettings = serde_json::from_value(stored).unwrap();

        assert_eq!(restored.stt_language, None);
        assert_eq!(restored.reply_language, ReplyLanguage::Auto);
        restored.validate().unwrap();
    }

    #[test]
    fn a_locked_spoken_language_is_serialized_in_camel_case() {
        let settings = AppSettings {
            stt_language: Some(Language::English),
            ..AppSettings::default()
        };

        let stored = serde_json::to_value(settings).unwrap();
        let restored: AppSettings = serde_json::from_value(stored.clone()).unwrap();

        assert_eq!(stored["sttLanguage"], "english");
        assert_eq!(restored.stt_language, Some(Language::English));
    }
}
