use crate::error::{CoreError, CoreResult, ErrorCode};
use crate::ids::AccountId;
use std::collections::HashMap;
use std::sync::Mutex;

const KEYRING_SERVICE: &str = "com.gitlibre.desktop";

/// Keychain entry for the Cursor API key used by local AI features.
pub const CURSOR_API_KEY_SECRET: &str = "ai.cursor.api_key";

/// Stores account secrets outside the JSON config (OS keychain in production).
pub trait SecretStore: Send + Sync {
    fn set_token(&self, account_id: AccountId, token: &str) -> CoreResult<()>;
    fn get_token(&self, account_id: AccountId) -> CoreResult<Option<String>>;
    fn delete_token(&self, account_id: AccountId) -> CoreResult<()>;
    fn set_secret(&self, key: &str, value: &str) -> CoreResult<()>;
    fn get_secret(&self, key: &str) -> CoreResult<Option<String>>;
    fn delete_secret(&self, key: &str) -> CoreResult<()>;
}

/// macOS Keychain / Windows Credential Manager / Linux secret service via `keyring`.
pub struct KeyringSecretStore;

impl KeyringSecretStore {
    pub fn new() -> Self {
        Self
    }

    fn entry(account_id: AccountId) -> CoreResult<keyring::Entry> {
        Self::named_entry(&account_id.to_string())
    }

    fn named_entry(key: &str) -> CoreResult<keyring::Entry> {
        keyring::Entry::new(KEYRING_SERVICE, key).map_err(|e| {
            CoreError::new(
                ErrorCode::KeychainFailed,
                format!("Could not open keychain entry: {e}"),
            )
        })
    }
}

impl Default for KeyringSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for KeyringSecretStore {
    fn set_token(&self, account_id: AccountId, token: &str) -> CoreResult<()> {
        let entry = Self::entry(account_id)?;
        entry.set_password(token).map_err(|e| {
            CoreError::new(
                ErrorCode::KeychainFailed,
                format!("Could not store token in keychain: {e}"),
            )
        })
    }

    fn get_token(&self, account_id: AccountId) -> CoreResult<Option<String>> {
        let entry = Self::entry(account_id)?;
        match entry.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(CoreError::new(
                ErrorCode::KeychainFailed,
                format!("Could not read token from keychain: {e}"),
            )),
        }
    }

    fn delete_token(&self, account_id: AccountId) -> CoreResult<()> {
        self.delete_secret(&account_id.to_string())
    }

    fn set_secret(&self, key: &str, value: &str) -> CoreResult<()> {
        let entry = Self::named_entry(key)?;
        entry.set_password(value).map_err(|e| {
            CoreError::new(
                ErrorCode::KeychainFailed,
                format!("Could not store token in keychain: {e}"),
            )
        })
    }

    fn get_secret(&self, key: &str) -> CoreResult<Option<String>> {
        let entry = Self::named_entry(key)?;
        match entry.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(CoreError::new(
                ErrorCode::KeychainFailed,
                format!("Could not read token from keychain: {e}"),
            )),
        }
    }

    fn delete_secret(&self, key: &str) -> CoreResult<()> {
        let entry = Self::named_entry(key)?;
        match entry.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(CoreError::new(
                ErrorCode::KeychainFailed,
                format!("Could not delete token from keychain: {e}"),
            )),
        }
    }
}

/// In-memory secret store for unit tests (never used for real tokens in production).
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    inner: Mutex<HashMap<String, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MemorySecretStore {
    fn set_token(&self, account_id: AccountId, token: &str) -> CoreResult<()> {
        self.set_secret(&account_id.to_string(), token)
    }

    fn get_token(&self, account_id: AccountId) -> CoreResult<Option<String>> {
        self.get_secret(&account_id.to_string())
    }

    fn delete_token(&self, account_id: AccountId) -> CoreResult<()> {
        self.delete_secret(&account_id.to_string())
    }

    fn set_secret(&self, key: &str, value: &str) -> CoreResult<()> {
        self.inner
            .lock()
            .map_err(|_| CoreError::new(ErrorCode::Internal, "secret store lock poisoned"))?
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn get_secret(&self, key: &str) -> CoreResult<Option<String>> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| CoreError::new(ErrorCode::Internal, "secret store lock poisoned"))?
            .get(key)
            .cloned())
    }

    fn delete_secret(&self, key: &str) -> CoreResult<()> {
        self.inner
            .lock()
            .map_err(|_| CoreError::new(ErrorCode::Internal, "secret store lock poisoned"))?
            .remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_round_trip() {
        let store = MemorySecretStore::new();
        let id = AccountId::new();
        assert!(store.get_token(id).unwrap().is_none());
        store.set_token(id, "secret-token").unwrap();
        assert_eq!(
            store.get_token(id).unwrap().as_deref(),
            Some("secret-token")
        );
        store.delete_token(id).unwrap();
        assert!(store.get_token(id).unwrap().is_none());
    }

    #[test]
    fn memory_named_secret_round_trip() {
        let store = MemorySecretStore::new();
        assert!(store.get_secret(CURSOR_API_KEY_SECRET).unwrap().is_none());
        store
            .set_secret(CURSOR_API_KEY_SECRET, "cursor-test-key")
            .unwrap();
        assert_eq!(
            store.get_secret(CURSOR_API_KEY_SECRET).unwrap().as_deref(),
            Some("cursor-test-key")
        );
        store.delete_secret(CURSOR_API_KEY_SECRET).unwrap();
        assert!(store.get_secret(CURSOR_API_KEY_SECRET).unwrap().is_none());
    }
}
