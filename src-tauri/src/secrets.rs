use std::collections::HashMap;
use std::sync::Mutex;

use keyring_core::{Entry, Error as KeyringError};
use windows_native_keyring_store::Store;
use zeroize::Zeroizing;

const SERVICE_NAME: &str = "AwaazCursor";
const MIN_KEY_LEN: usize = 8;
const MAX_KEY_LEN: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SecretProvider {
    Llm,
    Stt,
    Tts,
}

impl SecretProvider {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "llm" => Ok(Self::Llm),
            "stt" => Ok(Self::Stt),
            "tts" => Ok(Self::Tts),
            _ => Err("Unknown provider. Expected llm, stt, or tts.".to_owned()),
        }
    }

    const fn account(self) -> &'static str {
        match self {
            Self::Llm => "llm",
            Self::Stt => "stt",
            Self::Tts => "tts",
        }
    }

    const fn target(self) -> &'static str {
        match self {
            Self::Llm => "AwaazCursor.llm",
            Self::Stt => "AwaazCursor.stt",
            Self::Tts => "AwaazCursor.tts",
        }
    }
}

#[derive(Debug)]
pub struct SecretStore {
    access: Mutex<()>,
}

impl SecretStore {
    pub fn new() -> Result<Self, String> {
        let store =
            Store::new().map_err(|_| "Windows Credential Manager is unavailable.".to_owned())?;
        keyring_core::set_default_store(store);
        Ok(Self {
            access: Mutex::new(()),
        })
    }

    fn entry(provider: SecretProvider) -> Result<Entry, String> {
        let modifiers = HashMap::from([("target", provider.target()), ("persistence", "Local")]);
        Entry::new_with_modifiers(SERVICE_NAME, provider.account(), &modifiers)
            .map_err(|_| "Windows Credential Manager is unavailable.".to_owned())
    }

    pub fn set(&self, provider: SecretProvider, api_key: &str) -> Result<(), String> {
        if api_key.len() < MIN_KEY_LEN
            || api_key.len() > MAX_KEY_LEN
            || api_key.chars().any(char::is_control)
        {
            return Err("API key has an invalid length or contains control characters.".to_owned());
        }

        let _access = self
            .access
            .lock()
            .map_err(|_| "Credential storage is busy.".to_owned())?;
        Self::entry(provider)?
            .set_password(api_key)
            .map_err(|_| "The API key could not be saved in Windows Credential Manager.".to_owned())
    }

    pub fn get(&self, provider: SecretProvider) -> Result<Option<Zeroizing<String>>, String> {
        let _access = self
            .access
            .lock()
            .map_err(|_| "Credential storage is busy.".to_owned())?;
        match Self::entry(provider)?.get_password() {
            Ok(key) => Ok(Some(Zeroizing::new(key))),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(_) => {
                Err("The API key could not be read from Windows Credential Manager.".to_owned())
            }
        }
    }

    pub fn delete(&self, provider: SecretProvider) -> Result<(), String> {
        let _access = self
            .access
            .lock()
            .map_err(|_| "Credential storage is busy.".to_owned())?;
        match Self::entry(provider)?.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(_) => {
                Err("The API key could not be removed from Windows Credential Manager.".to_owned())
            }
        }
    }

    pub fn has_key(&self, provider: SecretProvider) -> Result<bool, String> {
        Ok(self.get(provider)?.is_some())
    }
}
