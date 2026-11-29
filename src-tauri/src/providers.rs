use awaaz_core_types::settings::{AppSettings, LlmProvider, SttProvider, TtsProvider};
use awaaz_providers::{
    AnthropicLlm, GeminiLlm, LlmOptions, LlmProvider as LlmProviderTrait, OpenAiCompatibleLlm,
    OpenAiCompatibleStt, ProviderError, ProviderResult, SttOptions,
    SttProvider as SttProviderTrait, SynthesizedAudio, TtsOptions, TtsProvider as TtsProviderTrait,
    UpliftStt, UpliftTts,
};
use zeroize::Zeroizing;

use crate::secrets::{SecretProvider, SecretStore};

pub struct ProviderSet {
    llm: Box<dyn LlmProviderTrait>,
    stt: Box<dyn SttProviderTrait>,
    tts: TtsBackend,
    llm_options: LlmOptions,
    stt_options: SttOptions,
    tts_options: TtsOptions,
}

pub enum TtsBackend {
    Uplift(Box<dyn TtsProviderTrait>),
    Sapi,
}

impl TtsBackend {
    pub fn uses_sapi(&self) -> bool {
        matches!(self, Self::Sapi)
    }

    pub async fn synthesize(
        &self,
        text: &str,
        options: &TtsOptions,
    ) -> ProviderResult<SynthesizedAudio> {
        match self {
            Self::Uplift(provider) => provider.speak(text, options).await,
            Self::Sapi => Err(ProviderError::Unsupported),
        }
    }
}

impl ProviderSet {
    pub fn new(settings: &AppSettings, secrets: &SecretStore) -> Result<Self, String> {
        Self::build(settings, |provider| secrets.get(provider))
    }

    fn build(
        settings: &AppSettings,
        mut read_key: impl FnMut(SecretProvider) -> Result<Option<Zeroizing<String>>, String>,
    ) -> Result<Self, String> {
        settings.validate().map_err(|error| error.to_string())?;
        let llm = build_llm(settings, &mut read_key)?;
        let stt = build_stt(settings, &mut read_key)?;
        let tts = build_tts(settings, &mut read_key)?;

        Ok(Self {
            llm,
            stt,
            tts,
            llm_options: LlmOptions {
                model: settings.providers.llm_model.clone(),
            },
            stt_options: SttOptions {
                model: settings.providers.stt_model.clone(),
                language: settings.stt_language,
            },
            tts_options: TtsOptions {
                voice_id: settings.providers.voice_id.clone(),
                rate: settings.voice.rate,
            },
        })
    }

    pub fn llm(&self) -> &dyn LlmProviderTrait {
        self.llm.as_ref()
    }

    pub fn stt(&self) -> &dyn SttProviderTrait {
        self.stt.as_ref()
    }

    pub fn llm_options(&self) -> LlmOptions {
        self.llm_options.clone()
    }

    pub fn stt_options(&self) -> SttOptions {
        self.stt_options.clone()
    }

    #[cfg(test)]
    pub fn tts_options(&self) -> TtsOptions {
        self.tts_options.clone()
    }

    #[cfg(test)]
    pub fn uses_sapi(&self) -> bool {
        self.tts.uses_sapi()
    }

    pub async fn synthesize(&self, text: &str) -> ProviderResult<SynthesizedAudio> {
        self.tts.synthesize(text, &self.tts_options).await
    }
}

pub fn create_llm(
    settings: &AppSettings,
    secrets: &SecretStore,
) -> Result<Box<dyn LlmProviderTrait>, String> {
    settings.validate().map_err(|error| error.to_string())?;
    build_llm(settings, &mut |provider| secrets.get(provider))
}

pub fn create_stt(
    settings: &AppSettings,
    secrets: &SecretStore,
) -> Result<Box<dyn SttProviderTrait>, String> {
    settings.validate().map_err(|error| error.to_string())?;
    build_stt(settings, &mut |provider| secrets.get(provider))
}

pub fn create_tts(settings: &AppSettings, secrets: &SecretStore) -> Result<TtsBackend, String> {
    settings.validate().map_err(|error| error.to_string())?;
    build_tts(settings, &mut |provider| secrets.get(provider))
}

fn build_llm(
    settings: &AppSettings,
    read_key: &mut impl FnMut(SecretProvider) -> Result<Option<Zeroizing<String>>, String>,
) -> Result<Box<dyn LlmProviderTrait>, String> {
    let local_only = settings.privacy.local_only;
    match settings.providers.llm {
        LlmProvider::Anthropic => Ok(Box::new(
            AnthropicLlm::new(required_key(read_key(SecretProvider::Llm)?)?)
                .map_err(|error| error.to_string())?,
        )),
        LlmProvider::Gemini => Ok(Box::new(
            GeminiLlm::new(required_key(read_key(SecretProvider::Llm)?)?)
                .map_err(|error| error.to_string())?,
        )),
        LlmProvider::OpenAiCompatible => {
            let key = if local_only {
                None
            } else {
                read_key(SecretProvider::Llm)?
            };
            Ok(Box::new(
                OpenAiCompatibleLlm::new(
                    base_url(settings)?,
                    optional_key(key, local_only)?,
                    local_only,
                )
                .map_err(|error| error.to_string())?,
            ))
        }
    }
}

fn build_stt(
    settings: &AppSettings,
    read_key: &mut impl FnMut(SecretProvider) -> Result<Option<Zeroizing<String>>, String>,
) -> Result<Box<dyn SttProviderTrait>, String> {
    let local_only = settings.privacy.local_only;
    match settings.providers.stt {
        SttProvider::Uplift => Ok(Box::new(
            UpliftStt::new(required_key(read_key(SecretProvider::Stt)?)?)
                .map_err(|error| error.to_string())?,
        )),
        SttProvider::OpenAiCompatible => {
            let key = if local_only {
                None
            } else {
                read_key(SecretProvider::Stt)?
            };
            Ok(Box::new(
                OpenAiCompatibleStt::new(
                    base_url(settings)?,
                    optional_key(key, local_only)?,
                    local_only,
                )
                .map_err(|error| error.to_string())?,
            ))
        }
    }
}

fn build_tts(
    settings: &AppSettings,
    read_key: &mut impl FnMut(SecretProvider) -> Result<Option<Zeroizing<String>>, String>,
) -> Result<TtsBackend, String> {
    match settings.providers.tts {
        TtsProvider::Uplift => Ok(TtsBackend::Uplift(Box::new(
            UpliftTts::new(required_key(read_key(SecretProvider::Tts)?)?)
                .map_err(|error| error.to_string())?,
        ))),
        TtsProvider::WindowsSapi => Ok(TtsBackend::Sapi),
    }
}

fn base_url(settings: &AppSettings) -> Result<String, String> {
    settings
        .providers
        .openai_compatible_base_url
        .clone()
        .ok_or_else(|| ProviderError::InvalidEndpoint.to_string())
}

fn required_key(key: Option<Zeroizing<String>>) -> Result<String, String> {
    let mut key = key
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ProviderError::MissingCredential.to_string())?;
    Ok(std::mem::take(&mut *key))
}

fn optional_key(
    key: Option<Zeroizing<String>>,
    allow_missing: bool,
) -> Result<Option<String>, String> {
    let key = key.filter(|value| !value.trim().is_empty());
    if key.is_none() && !allow_missing {
        return Err(ProviderError::MissingCredential.to_string());
    }
    Ok(key.map(|mut value| std::mem::take(&mut *value)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use awaaz_core_types::language::Language;
    use awaaz_core_types::settings::{PrivacySettings, ProviderSettings};

    fn key() -> Option<Zeroizing<String>> {
        Some(Zeroizing::new("test-key-value".to_owned()))
    }

    fn cloud_keys(provider: SecretProvider) -> Result<Option<Zeroizing<String>>, String> {
        Ok(match provider {
            SecretProvider::Llm | SecretProvider::Stt | SecretProvider::Tts => key(),
        })
    }

    #[test]
    fn selects_cloud_providers_and_preserves_options() {
        let mut settings = AppSettings::default();
        settings.providers.llm_model = "claude-test".to_owned();
        settings.providers.stt_model = "scribe-test".to_owned();
        settings.providers.voice_id = "voice_test".to_owned();
        settings.voice.rate = 1.2;

        let providers = ProviderSet::build(&settings, cloud_keys).unwrap();

        assert_eq!(providers.llm().id(), "anthropic");
        assert_eq!(providers.stt().id(), "uplift");
        assert!(!providers.uses_sapi());
        assert_eq!(providers.llm_options().model, "claude-test");
        assert_eq!(providers.stt_options().model, "scribe-test");
        assert_eq!(providers.stt_options().language, None);
        assert_eq!(providers.tts_options().voice_id, "voice_test");
        assert_eq!(providers.tts_options().rate, 1.2);
    }

    #[test]
    fn preserves_a_locked_spoken_language_in_stt_options() {
        let settings = AppSettings {
            stt_language: Some(Language::Urdu),
            ..AppSettings::default()
        };

        let providers = ProviderSet::build(&settings, cloud_keys).unwrap();

        assert_eq!(providers.stt_options().language, Some(Language::Urdu));
    }

    #[test]
    fn selects_local_providers_without_credentials() {
        let mut settings = AppSettings::default();
        settings.privacy = PrivacySettings {
            local_only: true,
            ..settings.privacy
        };
        settings.providers = ProviderSettings {
            llm: LlmProvider::OpenAiCompatible,
            stt: SttProvider::OpenAiCompatible,
            tts: TtsProvider::WindowsSapi,
            openai_compatible_base_url: Some("http://127.0.0.1:8080/v1".to_owned()),
            ..settings.providers
        };
        let mut reads = Vec::new();

        let providers = ProviderSet::build(&settings, |provider| {
            reads.push(provider);
            Ok(None)
        })
        .unwrap();

        assert_eq!(providers.llm().id(), "openai_compatible");
        assert_eq!(providers.stt().id(), "openai_compatible");
        assert!(providers.uses_sapi());
        assert!(reads.is_empty());
    }

    #[test]
    fn local_only_mode_never_reads_stored_cloud_credentials() {
        let mut settings = AppSettings::default();
        settings.privacy = PrivacySettings {
            local_only: true,
            ..settings.privacy
        };
        settings.providers = ProviderSettings {
            llm: LlmProvider::OpenAiCompatible,
            stt: SttProvider::OpenAiCompatible,
            tts: TtsProvider::WindowsSapi,
            openai_compatible_base_url: Some("http://127.0.0.1:8080/v1".to_owned()),
            ..settings.providers
        };

        let providers = ProviderSet::build(&settings, |_| {
            panic!("local-only mode must not read cloud credentials")
        })
        .unwrap();

        assert_eq!(providers.llm().id(), "openai_compatible");
        assert_eq!(providers.stt().id(), "openai_compatible");
        assert!(providers.uses_sapi());
    }

    #[test]
    fn sapi_does_not_read_the_tts_credential() {
        let mut settings = AppSettings::default();
        settings.providers.tts = TtsProvider::WindowsSapi;

        let providers = ProviderSet::build(&settings, |provider| {
            if provider == SecretProvider::Tts {
                panic!("SAPI must not read the TTS credential");
            }
            cloud_keys(provider)
        })
        .unwrap();

        assert!(providers.uses_sapi());
    }

    #[test]
    fn rejects_missing_cloud_credentials() {
        let error = ProviderSet::build(&AppSettings::default(), |_| Ok(None))
            .err()
            .expect("expected construction to fail");
        assert_eq!(error, ProviderError::MissingCredential.to_string());
    }

    #[test]
    fn requires_an_openai_compatible_base_url() {
        let mut settings = AppSettings::default();
        settings.providers.llm = LlmProvider::OpenAiCompatible;
        settings.providers.openai_compatible_base_url = None;

        let error = ProviderSet::build(&settings, cloud_keys)
            .err()
            .expect("expected construction to fail");
        assert_eq!(error, ProviderError::InvalidEndpoint.to_string());
    }
}
