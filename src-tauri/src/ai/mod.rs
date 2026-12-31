pub(crate) mod bridge;
pub(crate) mod login;
mod runner;

pub use runner::{GenerateCommitMessageRequest, bridge_install_dir, generate_commit_message};

use crate::dto::{AppErrorDto, CmdResult};
use gitlibre_core::{CURSOR_API_KEY_SECRET, SecretStore};

pub const DEFAULT_AI_MODEL: &str = "composer-2.5";

pub fn cursor_api_key(secrets: &dyn SecretStore) -> CmdResult<Option<String>> {
    secrets
        .get_secret(CURSOR_API_KEY_SECRET)
        .map_err(AppErrorDto::from)
}

pub fn set_cursor_api_key(secrets: &dyn SecretStore, key: &str) -> CmdResult<()> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err(AppErrorDto {
            code: "invalid_account".into(),
            message: "Cursor API key cannot be empty.".into(),
        });
    }
    secrets
        .set_secret(CURSOR_API_KEY_SECRET, trimmed)
        .map_err(AppErrorDto::from)
}

pub fn clear_cursor_api_key(secrets: &dyn SecretStore) -> CmdResult<()> {
    secrets
        .delete_secret(CURSOR_API_KEY_SECRET)
        .map_err(AppErrorDto::from)
}
