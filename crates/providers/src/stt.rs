use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use awaaz_core_types::language::Language;
use bytes::Bytes;
use reqwest::multipart::{Form, Part};
use zeroize::{Zeroize, Zeroizing};

use crate::http::{append_path, client_for, endpoint, map_request_error, read_json_limited};
use crate::{ProviderError, ProviderResult, SttProvider};

const STT_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_WAV_BYTES: usize = 25 * 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const UPLIFT_URL: &str = "https://api.upliftai.org/v1/transcribe/speech-to-text";

#[derive(Clone, Debug)]
pub struct WavInput {
    pub bytes: Bytes,
}

impl Drop for WavInput {
    fn drop(&mut self) {
        let bytes = std::mem::take(&mut self.bytes);
        if let Ok(mut unique) = bytes.try_into_mut() {
            unique.zeroize();
        }
    }
}

impl WavInput {
    pub fn new(bytes: Vec<u8>) -> ProviderResult<Self> {
        let mut bytes = Zeroizing::new(bytes);
        if bytes.len() < 44
            || bytes.len() > MAX_WAV_BYTES
            || bytes.get(0..4) != Some(b"RIFF")
            || bytes.get(8..12) != Some(b"WAVE")
        {
            return Err(ProviderError::PayloadTooLarge);
        }
        Ok(Self {
            bytes: Bytes::from(std::mem::take(&mut *bytes)),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transcript {
    pub text: String,
    pub language: Option<Language>,
}

#[derive(Clone, Debug)]
pub struct SttOptions {
    pub model: String,
    pub language: Option<Language>,
}

pub struct UpliftStt {
    api_key: Zeroizing<String>,
}

impl UpliftStt {
    pub fn new(api_key: String) -> ProviderResult<Self> {
        Ok(Self {
            api_key: validated_key(api_key)?,
        })
    }

    async fn request_once(
        &self,
        wav: &WavInput,
        options: &SttOptions,
    ) -> ProviderResult<Transcript> {
        validate_model(&options.model)?;
        if options.language == Some(Language::English) {
            return Err(ProviderError::Unsupported);
        }
        let url = endpoint(UPLIFT_URL, false)?;
        let client = client_for(&url, false).await?;
        let form = Form::new()
            .part(
                "file",
                Part::stream_with_length(
                    reqwest::Body::from(wav.bytes.clone()),
                    wav.bytes.len() as u64,
                )
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .map_err(|_| ProviderError::InvalidResponse)?,
            )
            .text("model", options.model.clone())
            .text("language", "ur");
        let response = client
            .post(url)
            .bearer_auth(self.api_key.as_str())
            .multipart(form)
            .send()
            .await
            .map_err(map_request_error)?;
        transcript_from_response(response).await
    }
}

impl SttProvider for UpliftStt {
    fn id(&self) -> &'static str {
        "uplift"
    }

    fn languages(&self) -> &'static [Language] {
        &[Language::Urdu]
    }

    fn transcribe<'a>(
        &'a self,
        wav: &'a WavInput,
        options: &'a SttOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<Transcript>> + Send + 'a>> {
        Box::pin(async move {
            tokio::time::timeout(STT_TIMEOUT, self.request_once(wav, options))
                .await
                .unwrap_or(Err(ProviderError::TimedOut))
        })
    }
}

pub struct OpenAiCompatibleStt {
    base_url: String,
    api_key: Option<Zeroizing<String>>,
    allow_private: bool,
}

impl OpenAiCompatibleStt {
    pub fn new(
        base_url: String,
        api_key: Option<String>,
        allow_private: bool,
    ) -> ProviderResult<Self> {
        let mut supplied_key = api_key.map(Zeroizing::new);
        endpoint(&base_url, allow_private)?;
        let api_key = supplied_key
            .take()
            .filter(|key| !key.trim().is_empty())
            .map(|mut key| validated_key(std::mem::take(&mut *key)))
            .transpose()?;
        if api_key.is_none() && !allow_private {
            return Err(ProviderError::MissingCredential);
        }
        Ok(Self {
            base_url,
            api_key,
            allow_private,
        })
    }

    async fn request_once(
        &self,
        wav: &WavInput,
        options: &SttOptions,
    ) -> ProviderResult<Transcript> {
        validate_model(&options.model)?;
        let url = append_path(
            &self.base_url,
            self.allow_private,
            &["audio", "transcriptions"],
        )?;
        let client = client_for(&url, self.allow_private).await?;
        let mut form = Form::new()
            .part(
                "file",
                Part::stream_with_length(
                    reqwest::Body::from(wav.bytes.clone()),
                    wav.bytes.len() as u64,
                )
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .map_err(|_| ProviderError::InvalidResponse)?,
            )
            .text("model", options.model.clone());
        if let Some(language) = options.language {
            form = form.text(
                "language",
                match language {
                    Language::Urdu | Language::RomanUrdu => "ur",
                    Language::English => "en",
                },
            );
        }
        let mut request = client.post(url).multipart(form);
        if let Some(api_key) = &self.api_key {
            request = request.bearer_auth(api_key.as_str());
        }
        let response = request.send().await.map_err(map_request_error)?;
        transcript_from_response(response).await
    }
}

impl SttProvider for OpenAiCompatibleStt {
    fn id(&self) -> &'static str {
        "openai_compatible"
    }

    fn languages(&self) -> &'static [Language] {
        &[Language::Urdu, Language::English, Language::RomanUrdu]
    }

    fn transcribe<'a>(
        &'a self,
        wav: &'a WavInput,
        options: &'a SttOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<Transcript>> + Send + 'a>> {
        Box::pin(async move {
            tokio::time::timeout(STT_TIMEOUT, self.request_once(wav, options))
                .await
                .unwrap_or(Err(ProviderError::TimedOut))
        })
    }
}

async fn transcript_from_response(response: reqwest::Response) -> ProviderResult<Transcript> {
    let value = read_json_limited(response, MAX_RESPONSE_BYTES).await?;
    let text = value["text"]
        .as_str()
        .ok_or(ProviderError::InvalidResponse)?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() || text.chars().count() > 2000 || text.chars().any(char::is_control) {
        return Err(ProviderError::InvalidResponse);
    }
    let language = detect_language(&text);
    Ok(Transcript { text, language })
}

pub(crate) fn detect_language(text: &str) -> Option<Language> {
    let mut urdu = 0usize;
    let mut latin = 0usize;
    for character in text.chars() {
        if ('\u{0600}'..='\u{06ff}').contains(&character)
            || ('\u{0750}'..='\u{077f}').contains(&character)
            || ('\u{fb50}'..='\u{fdff}').contains(&character)
            || ('\u{fe70}'..='\u{feff}').contains(&character)
        {
            urdu += 1;
        } else if character.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    match (urdu, latin) {
        (urdu, _) if urdu > 0 => Some(Language::Urdu),
        (0, latin) if latin > 0 => Some(Language::English),
        _ => None,
    }
}

fn validated_key(value: String) -> ProviderResult<Zeroizing<String>> {
    let value = Zeroizing::new(value);
    if value.len() < 8 || value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(ProviderError::MissingCredential);
    }
    Ok(value)
}

fn validate_model(model: &str) -> ProviderResult<()> {
    if model.is_empty()
        || model.len() > 128
        || model
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(ProviderError::InvalidEndpoint);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{WavInput, detect_language};
    use awaaz_core_types::language::Language;

    #[test]
    fn rejects_non_wav_audio() {
        assert!(WavInput::new(vec![0; 44]).is_err());
    }

    #[test]
    fn local_provider_constructor_preserves_explicit_endpoint_credentials() {
        let provider = super::OpenAiCompatibleStt::new(
            "http://127.0.0.1:8080/v1".to_owned(),
            Some("stored-cloud-key".to_owned()),
            true,
        )
        .unwrap();

        assert!(provider.api_key.is_some());
    }

    #[test]
    fn detects_urdu_and_english_transcripts() {
        assert_eq!(detect_language("میری مدد کریں"), Some(Language::Urdu));
        assert_eq!(detect_language("Please help me"), Some(Language::English));
        assert_eq!(detect_language("12345"), None);
    }
}
