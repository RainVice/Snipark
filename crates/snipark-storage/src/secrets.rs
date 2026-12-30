use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::StorageError;

pub const TRANSLATION_API_KEY_ACCOUNT: &str = "translation_api_key";
pub const SYNC_DEVICE_IDENTITY_ACCOUNT: &str = "sync_device_identity";
pub const SYNC_RECOVERY_KEY_ACCOUNT: &str = "sync_recovery_key";
pub const SYNC_WEBDAV_PASSWORD_ACCOUNT: &str = "sync_webdav_password";
pub const SYNC_SERVER_TOKEN_ACCOUNT: &str = "sync_server_token";
const SERVICE_NAME: &str = "Snipark";

pub fn sync_group_key_account(epoch: u64) -> String {
    format!("sync_group_key_epoch_{epoch}")
}

pub trait SecretStore: Send + Sync {
    fn get_secret(&self, account: &str) -> Result<Option<String>, StorageError>;
    fn set_secret(&self, account: &str, value: &str) -> Result<(), StorageError>;
    fn delete_secret(&self, account: &str) -> Result<(), StorageError>;
}

pub fn is_os_keyring_available() -> bool {
    keyring::Entry::store_status().is_ok()
}

/// Uses OS Keychain (macOS), Windows Credential Manager (Windows), or Secret Service (Linux).
#[derive(Debug, Default)]
pub struct OsKeyringSecretStore;

impl SecretStore for OsKeyringSecretStore {
    fn get_secret(&self, account: &str) -> Result<Option<String>, StorageError> {
        let entry = keyring::Entry::new(SERVICE_NAME, account)
            .map_err(|e| StorageError::SecretStore(e.to_string()))?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(StorageError::SecretStore(err.to_string())),
        }
    }

    fn set_secret(&self, account: &str, value: &str) -> Result<(), StorageError> {
        let entry = keyring::Entry::new(SERVICE_NAME, account)
            .map_err(|e| StorageError::SecretStore(e.to_string()))?;
        entry
            .set_password(value)
            .map_err(|e| StorageError::SecretStore(e.to_string()))
    }

    fn delete_secret(&self, account: &str) -> Result<(), StorageError> {
        let entry = keyring::Entry::new(SERVICE_NAME, account)
            .map_err(|e| StorageError::SecretStore(e.to_string()))?;
        match entry.inner.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(StorageError::SecretStore(err.to_string())),
        }
    }
}

/// Deterministic in-memory secret store for automated tests and headless fallback.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    values: Mutex<HashMap<String, String>>,
}

impl SecretStore for MemorySecretStore {
    fn get_secret(&self, account: &str) -> Result<Option<String>, StorageError> {
        let guard = self
            .values
            .lock()
            .map_err(|_| StorageError::SecretStore("lock poisoned".into()))?;
        Ok(guard.get(account).cloned())
    }

    fn set_secret(&self, account: &str, value: &str) -> Result<(), StorageError> {
        let mut guard = self
            .values
            .lock()
            .map_err(|_| StorageError::SecretStore("lock poisoned".into()))?;
        guard.insert(account.to_string(), value.to_string());
        Ok(())
    }

    fn delete_secret(&self, account: &str) -> Result<(), StorageError> {
        let mut guard = self
            .values
            .lock()
            .map_err(|_| StorageError::SecretStore("lock poisoned".into()))?;
        guard.remove(account);
        Ok(())
    }
}
