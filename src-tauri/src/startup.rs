use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegCreateKeyW, RegDeleteValueW,
    RegOpenKeyExW, RegSetValueExW,
};
use windows::core::PCWSTR;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Awaaz Cursor";
const EXECUTABLE_NAME: &str = "awaaz-cursor.exe";
const MAX_MODULE_PATH: usize = 32_768;

struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

pub fn set_start_with_windows(enabled: bool) -> Result<(), String> {
    if !enabled {
        let Some(key) = open_run_key()? else {
            return Ok(());
        };
        let value_name = wide(RUN_VALUE);
        let result = unsafe { RegDeleteValueW(key.0, PCWSTR::from_raw(value_name.as_ptr())) };
        return match result {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
            _ => Err("Startup settings could not be removed.".to_owned()),
        };
    }

    let executable = current_executable_path()?;
    let command = quoted_run_value(&executable)?;
    let key = match open_run_key()? {
        Some(key) => key,
        None => create_run_key()?,
    };
    let value_name = wide(RUN_VALUE);
    let data: Vec<u8> = command
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let result = unsafe {
        RegSetValueExW(
            key.0,
            PCWSTR::from_raw(value_name.as_ptr()),
            None,
            REG_SZ,
            Some(data.as_slice()),
        )
    };
    match result {
        ERROR_SUCCESS => Ok(()),
        _ => Err("Startup settings could not be updated.".to_owned()),
    }
}

fn current_executable_path() -> Result<PathBuf, String> {
    let mut buffer = vec![0u16; MAX_MODULE_PATH];
    let length = unsafe { GetModuleFileNameW(None, &mut buffer) };
    if length == 0 || length as usize >= buffer.len() {
        return Err("The executable path could not be determined.".to_owned());
    }
    let path = String::from_utf16(&buffer[..length as usize])
        .map_err(|_| "The executable path is invalid.".to_owned())?;
    let path = PathBuf::from(path);
    validate_executable_path(&path)?;
    Ok(path)
}

fn validate_executable_path(path: &Path) -> Result<(), String> {
    let text = path
        .to_str()
        .ok_or_else(|| "The executable path is invalid.".to_owned())?;
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| "The executable path is invalid.".to_owned())?;
    if !path.is_absolute()
        || !name.eq_ignore_ascii_case(EXECUTABLE_NAME)
        || text
            .chars()
            .any(|character| character == '"' || character.is_control())
    {
        return Err("The executable path is invalid.".to_owned());
    }
    Ok(())
}

fn quoted_run_value(path: &Path) -> Result<String, String> {
    validate_executable_path(path)?;
    let text = path
        .to_str()
        .ok_or_else(|| "The executable path is invalid.".to_owned())?;
    Ok(format!("\"{text}\""))
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_run_key() -> Result<Option<RegistryKey>, String> {
    let subkey = wide(RUN_KEY);
    let mut key = HKEY(std::ptr::null_mut());
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(subkey.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    match result {
        ERROR_SUCCESS => Ok(Some(RegistryKey(key))),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        _ => Err("Startup settings could not be opened.".to_owned()),
    }
}

fn create_run_key() -> Result<RegistryKey, String> {
    let subkey = wide(RUN_KEY);
    let mut key = HKEY(std::ptr::null_mut());
    let result = unsafe {
        RegCreateKeyW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(subkey.as_ptr()),
            &mut key,
        )
    };
    match result {
        ERROR_SUCCESS => Ok(RegistryKey(key)),
        _ => Err("Startup settings could not be created.".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::quoted_run_value;
    use std::path::Path;

    #[test]
    fn quotes_an_absolute_application_path() {
        let path = Path::new(r"C:\Program Files\Awaaz Cursor\awaaz-cursor.exe");
        assert_eq!(
            quoted_run_value(path).unwrap(),
            r#""C:\Program Files\Awaaz Cursor\awaaz-cursor.exe""#
        );
    }

    #[test]
    fn accepts_the_windows_executable_name_case_insensitively() {
        let path = Path::new(r"C:\Awaaz Cursor\AWAAZ-CURSOR.EXE");
        assert!(quoted_run_value(path).is_ok());
    }

    #[test]
    fn rejects_relative_paths() {
        assert!(quoted_run_value(Path::new("awaaz-cursor.exe")).is_err());
    }

    #[test]
    fn rejects_other_executables() {
        let path = Path::new(r"C:\Program Files\Awaaz Cursor\other.exe");
        assert!(quoted_run_value(path).is_err());
    }

    #[test]
    fn rejects_quotes_and_control_characters() {
        let quoted = Path::new(r#"C:\Apps\"quoted\awaaz-cursor.exe"#);
        let controlled = Path::new("C:\\Apps\\line\nbreak\\awaaz-cursor.exe");
        assert!(quoted_run_value(quoted).is_err());
        assert!(quoted_run_value(controlled).is_err());
    }
}
