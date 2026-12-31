use crate::ai::bridge::BridgeClient;
use crate::watch::ActiveWatch;
use gitlibre_core::{ConfigStore, FetchCoordinator, KeyringSecretStore, RepositoryId, SecretStore};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Default)]
pub struct LiveRepoState {
    pub is_fetching: bool,
    pub last_error: Option<String>,
    pub last_fetch_summary: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ActiveAiRun {
    pub agent_id: String,
    pub run_id: String,
}

pub struct AppState {
    pub store: Mutex<ConfigStore>,
    pub coordinator: FetchCoordinator,
    pub live: Mutex<HashMap<RepositoryId, LiveRepoState>>,
    pub secrets: Box<dyn SecretStore>,
    pub repo_watch: Mutex<Option<ActiveWatch>>,
    pub config_dir: PathBuf,
    pub ai_bridge: BridgeClient,
    pub ai_cancel: Arc<AtomicBool>,
    pub ai_login_cancel: Arc<AtomicBool>,
    pub ai_run: Mutex<Option<ActiveAiRun>>,
    pub ai_key_cache: Mutex<Option<String>>,
}

impl AppState {
    pub fn new(store: ConfigStore, config_dir: PathBuf) -> Self {
        Self {
            store: Mutex::new(store),
            coordinator: FetchCoordinator::new(),
            live: Mutex::new(HashMap::new()),
            secrets: Box::new(KeyringSecretStore::new()),
            repo_watch: Mutex::new(None),
            config_dir,
            ai_bridge: BridgeClient::new(),
            ai_cancel: Arc::new(AtomicBool::new(false)),
            ai_login_cancel: Arc::new(AtomicBool::new(false)),
            ai_run: Mutex::new(None),
            ai_key_cache: Mutex::new(None),
        }
    }

    pub fn cursor_api_key(&self) -> crate::dto::CmdResult<Option<String>> {
        if let Some(key) = self.cached_ai_key() {
            return Ok(Some(key));
        }
        if let Ok(Some(key)) = crate::ai::cursor_api_key(self.secrets.as_ref()) {
            if !key.trim().is_empty() {
                self.cache_ai_key(&key);
                return Ok(Some(key));
            }
        }
        if let Some(key) = read_fallback_ai_key(&self.config_dir) {
            self.cache_ai_key(&key);
            return Ok(Some(key));
        }
        Ok(None)
    }

    pub fn set_cursor_api_key(&self, key: &str) -> crate::dto::CmdResult<()> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return Err(crate::dto::AppErrorDto {
                code: "invalid_account".into(),
                message: "Cursor API key cannot be empty.".into(),
            });
        }
        self.cache_ai_key(trimmed);

        let keychain_ok = crate::ai::set_cursor_api_key(self.secrets.as_ref(), trimmed).is_ok()
            && keychain_readback_matches(self.secrets.as_ref(), trimmed);
        if keychain_ok {
            let _ = fs::remove_file(fallback_ai_key_path(&self.config_dir));
            return Ok(());
        }

        write_fallback_ai_key(&self.config_dir, trimmed).map_err(|e| crate::dto::AppErrorDto {
            code: "keychain_failed".into(),
            message: format!(
                "GitLibre could not persist the Cursor API key in the keychain or local fallback store: {e}"
            ),
        })?;
        Ok(())
    }

    pub fn clear_cursor_api_key(&self) -> crate::dto::CmdResult<()> {
        crate::ai::clear_cursor_api_key(self.secrets.as_ref())?;
        let _ = fs::remove_file(fallback_ai_key_path(&self.config_dir));
        if let Ok(mut cache) = self.ai_key_cache.lock() {
            *cache = None;
        }
        Ok(())
    }

    fn cached_ai_key(&self) -> Option<String> {
        self.ai_key_cache.lock().ok().and_then(|cache| {
            cache
                .as_ref()
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty())
        })
    }

    fn cache_ai_key(&self, key: &str) {
        if let Ok(mut cache) = self.ai_key_cache.lock() {
            *cache = Some(key.trim().to_string());
        }
    }

    pub fn has_cursor_api_key(&self) -> crate::dto::CmdResult<bool> {
        Ok(self.cursor_api_key()?.is_some())
    }
}

fn fallback_ai_key_path(config_dir: &Path) -> PathBuf {
    config_dir.join("ai.cursor.api_key")
}

fn read_fallback_ai_key(config_dir: &Path) -> Option<String> {
    fs::read_to_string(fallback_ai_key_path(config_dir))
        .ok()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

fn write_fallback_ai_key(config_dir: &Path, key: &str) -> std::io::Result<()> {
    fs::create_dir_all(config_dir)?;
    let path = fallback_ai_key_path(config_dir);
    fs::write(&path, key)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn keychain_readback_matches(secrets: &dyn SecretStore, expected: &str) -> bool {
    for _ in 0..5 {
        if crate::ai::cursor_api_key(secrets)
            .ok()
            .flatten()
            .as_deref()
            .map(str::trim)
            == Some(expected)
        {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}
