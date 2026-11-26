mod http;
mod llm;
mod stt;
mod tts;

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use awaaz_core_types::context::ScreenContext;
use awaaz_core_types::guide::GuideResponse;
use awaaz_core_types::language::Language;

pub use llm::{AnthropicLlm, GeminiLlm, LlmOptions, OpenAiCompatibleLlm};
pub use stt::{OpenAiCompatibleStt, SttOptions, Transcript, UpliftStt, WavInput};
pub use tts::{AudioFormat, SynthesizedAudio, TtsOptions, UpliftTts};

pub trait LlmProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn guide<'a>(
        &'a self,
        context: &'a ScreenContext,
        options: &'a LlmOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<GuideResponse>> + Send + 'a>>;
}

pub trait SttProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn languages(&self) -> &'static [Language];
    fn transcribe<'a>(
        &'a self,
        wav: &'a WavInput,
        options: &'a SttOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<Transcript>> + Send + 'a>>;
}

pub trait TtsProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn speak<'a>(
        &'a self,
        text: &'a str,
        options: &'a TtsOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<SynthesizedAudio>> + Send + 'a>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    MissingCredential,
    InvalidEndpoint,
    InvalidResponse,
    Http(u16),
    RateLimited,
    PaymentRequired,
    PayloadTooLarge,
    TimedOut,
    Network,
    Unsupported,
    SensitiveScreen,
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::MissingCredential => "The provider API key is missing.",
            Self::InvalidEndpoint => "The provider endpoint is not allowed.",
            Self::InvalidResponse => "The provider returned an invalid response.",
            Self::Http(status) => return write!(f, "The provider returned HTTP status {status}."),
            Self::RateLimited => "The provider rate limit was reached. Please try again shortly.",
            Self::PaymentRequired => "The provider account needs billing set up.",
            Self::PayloadTooLarge => "The audio or provider response is too large.",
            Self::TimedOut => "The provider took too long to respond.",
            Self::Network => "The provider could not be reached.",
            Self::Unsupported => "This provider does not support the requested operation.",
            Self::SensitiveScreen => "Awaaz Cursor cannot guide on a private screen.",
        };
        f.write_str(message)
    }
}

impl std::error::Error for ProviderError {}

pub type ProviderResult<T> = Result<T, ProviderError>;
