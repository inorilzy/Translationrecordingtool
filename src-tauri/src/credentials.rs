//! Only opaque vault references belong in settings.json. The file rename is
//! the commit point: nobody loses the previous credentials on a failed save.
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::settings::{load_settings, save_settings, SettingsRecord};

pub const UNCHANGED: &str = "••••••••";

pub fn masked(mut settings: SettingsRecord) -> SettingsRecord {
    settings.credential_id = None;
    for field in [
        &mut settings.api_key,
        &mut settings.api_secret,
        &mut settings.microsoft_translator_key,
        &mut settings.google_api_key,
    ] {
        if !field.is_empty() {
            *field = UNCHANGED.to_owned();
        }
    }
    settings
}

pub fn apply_input(field: &mut String, input: String) {
    if input != UNCHANGED {
        *field = input;
    }
}

#[derive(Default, Serialize, Deserialize, PartialEq)]
struct Keys {
    youdao: String,
    secret: String,
    microsoft: String,
    google: String,
}

impl Keys {
    fn take(settings: &mut SettingsRecord) -> Self {
        use std::mem::take;
        Self {
            youdao: take(&mut settings.api_key),
            secret: take(&mut settings.api_secret),
            microsoft: take(&mut settings.microsoft_translator_key),
            google: take(&mut settings.google_api_key),
        }
    }
    fn restore(self, settings: &mut SettingsRecord) {
        settings.api_key = self.youdao;
        settings.api_secret = self.secret;
        settings.microsoft_translator_key = self.microsoft;
        settings.google_api_key = self.google;
    }
}

pub trait Vault {
    fn read(&self, id: &str) -> Result<Vec<u8>, String>;
    fn write(&self, id: &str, value: &[u8]) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
}

pub struct NativeVault;

#[cfg(any(windows, target_os = "macos"))]
const SERVICE: &str = "com.zhiyu-liu.translation-tool.credentials";

#[cfg(target_os = "macos")]
impl Vault for NativeVault {
    fn read(&self, id: &str) -> Result<Vec<u8>, String> {
        security_framework::passwords::get_generic_password(SERVICE, id)
            .map_err(|_| "无法从钥匙串读取密钥".into())
    }
    fn write(&self, id: &str, value: &[u8]) -> Result<(), String> {
        security_framework::passwords::set_generic_password(SERVICE, id, value)
            .map_err(|_| "无法将密钥写入钥匙串".into())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        security_framework::passwords::delete_generic_password(SERVICE, id)
            .map_err(|_| "无法移除旧的钥匙串项目".into())
    }
}

#[cfg(windows)]
mod windows_vault {
    use super::*;
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_MAX_CREDENTIAL_BLOB_SIZE,
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    fn target(id: &str) -> Vec<u16> {
        format!("{SERVICE}/{id}")
            .encode_utf16()
            .chain(Some(0))
            .collect()
    }
    impl Vault for NativeVault {
        fn read(&self, id: &str) -> Result<Vec<u8>, String> {
            let mut entry: *mut CREDENTIALW = std::ptr::null_mut();
            // SAFETY: CredReadW returns an owned buffer on success. Copy only
            // its declared blob, then release the entire allocation once.
            unsafe {
                if CredReadW(target(id).as_ptr(), CRED_TYPE_GENERIC, 0, &mut entry) == 0
                    || entry.is_null()
                {
                    return Err("无法从 Windows 凭据管理器读取密钥".into());
                }
                let value = if (*entry).CredentialBlob.is_null() || (*entry).CredentialBlobSize == 0
                {
                    Err("Windows 凭据内容为空".into())
                } else {
                    Ok(std::slice::from_raw_parts(
                        (*entry).CredentialBlob,
                        (*entry).CredentialBlobSize as usize,
                    )
                    .to_vec())
                };
                CredFree(entry.cast());
                value
            }
        }
        fn write(&self, id: &str, value: &[u8]) -> Result<(), String> {
            if value.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
                return Err("密钥长度超过 Windows 凭据管理器限制".into());
            }
            let mut name = target(id);
            // SAFETY: optional fields are nullable; name and blob stay alive
            // throughout CredWriteW, which copies rather than owns the input.
            unsafe {
                let mut entry: CREDENTIALW = std::mem::zeroed();
                entry.Type = CRED_TYPE_GENERIC;
                entry.TargetName = name.as_mut_ptr();
                entry.CredentialBlob = value.as_ptr().cast_mut();
                entry.CredentialBlobSize = value.len() as u32;
                entry.Persist = CRED_PERSIST_LOCAL_MACHINE;
                if CredWriteW(&entry, 0) == 0 {
                    return Err("无法写入 Windows 凭据管理器".into());
                }
            }
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            // SAFETY: the NUL-terminated target lives for the duration of the call.
            if unsafe { CredDeleteW(target(id).as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
                return Err("无法移除旧的 Windows 凭据".into());
            }
            Ok(())
        }
    }
}

// The product ships Windows and macOS builds. Other targets must never
// silently fall back to saving secrets in cleartext.
#[cfg(not(any(windows, target_os = "macos")))]
impl Vault for NativeVault {
    fn read(&self, _: &str) -> Result<Vec<u8>, String> {
        Err("此平台尚未支持系统凭据库".into())
    }
    fn write(&self, _: &str, _: &[u8]) -> Result<(), String> {
        Err("此平台尚未支持系统凭据库".into())
    }
    fn delete(&self, _: &str) -> Result<(), String> {
        Err("此平台尚未支持系统凭据库".into())
    }
}

fn fetch(vault: &impl Vault, id: &str) -> Result<Keys, String> {
    uuid::Uuid::parse_str(id).map_err(|_| "凭据标识无效")?;
    serde_json::from_slice(&vault.read(id)?).map_err(|_| "系统凭据内容无效".into())
}

pub fn load(path: &Path, vault: &impl Vault) -> Result<SettingsRecord, String> {
    let mut settings = load_settings(path)?;
    if let Some(id) = settings.credential_id.take() {
        fetch(vault, &id)?.restore(&mut settings);
    } else if [
        &settings.api_key,
        &settings.api_secret,
        &settings.microsoft_translator_key,
        &settings.google_api_key,
    ]
    .iter()
    .any(|v| !v.is_empty())
    {
        // Legacy plaintext is replaced only after the vault confirms the write.
        save(path, &settings, vault)?;
    }
    Ok(settings)
}

pub fn save(path: &Path, settings: &SettingsRecord, vault: &impl Vault) -> Result<(), String> {
    let current = load_settings(path)?;
    let previous = current.credential_id.as_deref();
    let mut public = settings.clone();
    let keys = Keys::take(&mut public);
    let existing = previous.map(|id| fetch(vault, id)).transpose()?;
    if existing.as_ref() == Some(&keys) {
        public.credential_id = current.credential_id;
        return save_settings(path, &public);
    }
    public.credential_id = if keys == Keys::default() {
        None
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        let bytes = serde_json::to_vec(&keys).map_err(|_| "无法编码密钥")?;
        vault.write(&id, &bytes)?;
        Some(id)
    };
    if let Err(error) = save_settings(path, &public) {
        if let Some(id) = public.credential_id {
            let _ = vault.delete(&id);
        }
        return Err(error);
    }
    if let Some(id) = previous {
        if vault.delete(id).is_err() {
            tracing::warn!("旧凭据未能移除，请检查系统凭据库");
        }
    }
    Ok(())
}

#[cfg(test)]
#[derive(Default)]
pub struct MemoryVault(pub std::cell::RefCell<std::collections::HashMap<String, Vec<u8>>>);

#[cfg(test)]
impl Vault for MemoryVault {
    fn read(&self, id: &str) -> Result<Vec<u8>, String> {
        self.0.borrow().get(id).cloned().ok_or("locked".into())
    }
    fn write(&self, id: &str, value: &[u8]) -> Result<(), String> {
        self.0.borrow_mut().insert(id.to_string(), value.to_owned());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.borrow_mut().remove(id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_masks_rotates_and_clears_without_storing_raw_keys() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let vault = MemoryVault::default();
        let mut settings = SettingsRecord {
            api_key: "fixture-app".into(),
            api_secret: "fixture-secret".into(),
            microsoft_translator_key: "fixture-microsoft".into(),
            google_api_key: "fixture-google".into(),
            ..SettingsRecord::default()
        };
        save_settings(&dir, &settings).unwrap();
        assert_eq!(load(&dir, &vault).unwrap(), settings);
        let disk = std::fs::read_to_string(dir.join("settings.json")).unwrap();
        assert!(!disk.contains("fixture-"));
        let view = serde_json::to_string(&masked(settings.clone())).unwrap();
        assert!(!view.contains("fixture-") && !view.contains("credentialId"));
        apply_input(&mut settings.api_secret, UNCHANGED.to_owned());
        assert_eq!(settings.api_secret, "fixture-secret");
        settings.theme = "dark".into();
        save(&dir, &settings, &vault).unwrap();
        let first_id = load_settings(&dir).unwrap().credential_id.unwrap();
        apply_input(&mut settings.api_secret, "replacement".into());
        save(&dir, &settings, &vault).unwrap();
        assert!(!vault.0.borrow().contains_key(&first_id));
        assert_eq!(vault.0.borrow().len(), 1);
        assert_eq!(load(&dir, &vault).unwrap(), settings);
        let before = std::fs::read(dir.join("settings.json")).unwrap();
        let locked = MemoryVault::default();
        assert!(load(&dir, &locked).is_err());
        assert!(save(&dir, &SettingsRecord::default(), &locked).is_err());
        assert_eq!(before, std::fs::read(dir.join("settings.json")).unwrap());
        save(&dir, &SettingsRecord::default(), &vault).unwrap();
        assert!(vault.0.borrow().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
