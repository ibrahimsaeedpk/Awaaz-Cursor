use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Urdu,
    English,
    RomanUrdu,
}

impl Language {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Urdu => "ur",
            Self::English => "en",
            Self::RomanUrdu => "ur-Latn",
        }
    }

    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Urdu)
    }
}
