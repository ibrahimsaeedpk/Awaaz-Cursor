use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    InvalidSettings(String),
    InvalidContext(String),
    InvalidGuide(String),
    InvalidTarget(String),
    SensitiveScreen,
    ContentTooLarge,
    Provider(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSettings(message)
            | Self::InvalidContext(message)
            | Self::InvalidGuide(message)
            | Self::InvalidTarget(message) => write!(f, "{message}"),
            Self::SensitiveScreen => {
                f.write_str("This screen is protected and cannot be captured.")
            }
            Self::ContentTooLarge => f.write_str("The request exceeds the safe content limit."),
            Self::Provider(message) => write!(f, "Provider request failed: {message}"),
        }
    }
}

impl std::error::Error for CoreError {}

pub type CoreResult<T> = Result<T, CoreError>;
