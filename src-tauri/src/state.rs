use crate::watch::ActiveWatch;
use gitlibre_core::{ConfigStore, FetchCoordinator, KeyringSecretStore, RepositoryId, SecretStore};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Clone, Default)]
pub struct LiveRepoState {
    pub is_fetching: bool,
    pub last_error: Option<String>,
    pub last_fetch_summary: Option<String>,
}

pub struct AppState {
    pub store: Mutex<ConfigStore>,
    pub coordinator: FetchCoordinator,
    pub live: Mutex<HashMap<RepositoryId, LiveRepoState>>,
    pub secrets: Box<dyn SecretStore>,
    pub repo_watch: Mutex<Option<ActiveWatch>>,
}

impl AppState {
    pub fn new(store: ConfigStore) -> Self {
        Self {
            store: Mutex::new(store),
            coordinator: FetchCoordinator::new(),
            live: Mutex::new(HashMap::new()),
            secrets: Box::new(KeyringSecretStore::new()),
            repo_watch: Mutex::new(None),
        }
    }
}
