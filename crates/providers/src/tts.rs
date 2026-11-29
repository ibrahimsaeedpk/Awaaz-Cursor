use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use zeroize::{Zeroize, Zeroizing};

use crate::http::{client_for, endpoint, map_request_error, read_limited};
use crate::{ProviderError, ProviderResult, TtsProvider};

const TTS_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;
const UPLIFT_URL: &str = "https://api.upliftai.org/v1/synthesis/text-to-speech/stream";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioFormat {
    Pcm16Le,
    Wav,
}

#[derive(Clone, Debug)]
pub struct SynthesizedAudio {
    pub format: AudioFormat,
    pub sample_rate: u32,
    pub channels: u16,
    pub bytes: Vec<u8>,
}

impl Drop for SynthesizedAudio {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

impl Zeroize for SynthesizedAudio {
    fn zeroize(&mut self) {
        self.bytes.zeroize();
        self.format = AudioFormat::Pcm16Le;
        self.sample_rate = 0;
        self.channels = 0;
    }
}

#[derive(Clone, Debug)]
pub struct TtsOptions {
    pub voice_id: String,
    pub rate: f32,
}

pub struct UpliftTts {
    api_key: Zeroizing<String>,
}

impl UpliftTts {
    pub fn new(api_key: String) -> ProviderResult<Self> {
        Ok(Self {
            api_key: validated_key(api_key)?,
        })
    }

    async fn request_once(
        &self,
        text: &str,
        options: &TtsOptions,
    ) -> ProviderResult<SynthesizedAudio> {
        validate_request(text, &options.voice_id)?;
        let url = endpoint(UPLIFT_URL, false)?;
        let client = client_for(&url, false).await?;
        let body = serde_json::json!({
            "voiceId": options.voice_id,
            "text": text,
            "outputFormat": "PCM_22050_16"
        });
        let response = client
            .post(url)
            .bearer_auth(self.api_key.as_str())
            .json(&body)
            .send()
            .await
            .map_err(map_request_error)?;
        let sample_rate = response
            .headers()
            .get("x-uplift-ai-sample-rate")
            .and_then(|value| value.to_str().ok())
            .ok_or(ProviderError::InvalidResponse)?
            .parse::<u32>()
            .ok()
            .filter(|rate| (8_000..=48_000).contains(rate))
            .ok_or(ProviderError::InvalidResponse)?;
        let mut bytes = Zeroizing::new(read_limited(response, MAX_AUDIO_BYTES).await?);
        if bytes.is_empty() || bytes.len() % 2 != 0 {
            return Err(ProviderError::InvalidResponse);
        }
        Ok(SynthesizedAudio {
            format: AudioFormat::Pcm16Le,
            sample_rate,
            channels: 1,
            bytes: std::mem::take(&mut *bytes),
        })
    }
}

impl TtsProvider for UpliftTts {
    fn id(&self) -> &'static str {
        "uplift"
    }

    fn speak<'a>(
        &'a self,
        text: &'a str,
        options: &'a TtsOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<SynthesizedAudio>> + Send + 'a>> {
        Box::pin(async move {
            tokio::time::timeout(TTS_TIMEOUT, self.request_once(text, options))
                .await
                .unwrap_or(Err(ProviderError::TimedOut))
        })
    }
}

pub(crate) fn validate_request(text: &str, voice_id: &str) -> ProviderResult<()> {
    if text.trim().is_empty()
        || text.chars().count() > 2500
        || text.chars().any(char::is_control)
        || voice_id.is_empty()
        || voice_id.len() > 128
        || !voice_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return Err(ProviderError::InvalidResponse);
    }
    Ok(())
}

fn validated_key(value: String) -> ProviderResult<Zeroizing<String>> {
    let value = Zeroizing::new(value);
    if value.len() < 8 || value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(ProviderError::MissingCredential);
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::validate_request;
    use zeroize::Zeroize;

    #[test]
    fn bounds_tts_text_and_voice_ids() {
        assert!(validate_request("مدد کریں", "v_8eelc901").is_ok());
        assert!(validate_request("", "v_8eelc901").is_err());
        assert!(validate_request("hello", "bad/voice").is_err());
        assert!(validate_request(&"a".repeat(2501), "v_8eelc901").is_err());
    }

    #[test]
    fn zeroizes_synthesized_audio() {
        let mut audio = super::SynthesizedAudio {
            format: super::AudioFormat::Pcm16Le,
            sample_rate: 22_050,
            channels: 1,
            bytes: vec![7; 32],
        };

        audio.zeroize();

        assert!(audio.bytes.iter().all(|byte| *byte == 0));
        assert_eq!(audio.sample_rate, 0);
        assert_eq!(audio.channels, 0);
    }
}
