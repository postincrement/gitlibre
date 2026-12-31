use super::bridge::BridgeClient;
use super::DEFAULT_AI_MODEL;
use crate::dto::{AppErrorDto, CmdResult};
use gitlibre_core::{
    ChangeArea, CommitMessagePromptInput, StagedFileDiff, UNCOMMITTED_COMMIT_ID,
    brief_commit_subject, build_commit_message_prompt, get_commit_file_diff_with_old_path,
    is_staged_change, list_commit_files, read_head_commit_message, sanitize_commit_message,
};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateCommitMessageRequest {
    pub amend: bool,
    pub model: Option<String>,
    pub brief: bool,
}

pub async fn generate_commit_message(
    repo_path: &Path,
    request: GenerateCommitMessageRequest,
    api_key: String,
    bridge: &BridgeClient,
    install_dir: &Path,
    cancel: Arc<AtomicBool>,
    set_active_run: impl Fn(String, String) + Send + Sync,
) -> CmdResult<String> {
    cancel.store(false, Ordering::SeqCst);
    if api_key.trim().is_empty() {
        return Err(AppErrorDto {
            code: "authentication_failed".into(),
            message: "Add a Cursor API key in Settings to generate commit messages.".into(),
        });
    }

    let files = list_commit_files(repo_path, UNCOMMITTED_COMMIT_ID)
        .await
        .map_err(AppErrorDto::from)?;
    let staged: Vec<_> = files
        .into_iter()
        .filter(|file| is_staged_change(file.area))
        .collect();
    if staged.is_empty() && !request.amend {
        return Err(AppErrorDto {
            code: "process_failed".into(),
            message: "Stage changes before generating a commit message.".into(),
        });
    }

    let mut diffs = Vec::new();
    for file in staged {
        let diff = get_commit_file_diff_with_old_path(
            repo_path,
            UNCOMMITTED_COMMIT_ID,
            &file.path,
            file.old_path.as_deref(),
            Some(ChangeArea::Staged),
        )
        .await
        .unwrap_or_default();
        diffs.push(StagedFileDiff {
            status: file.status,
            path: file.path,
            old_path: file.old_path,
            diff,
        });
    }

    let head_message = if request.amend {
        read_head_commit_message(repo_path)
            .await
            .ok()
            .filter(|m| !m.trim().is_empty())
    } else {
        None
    };

    let prompt = build_commit_message_prompt(&CommitMessagePromptInput {
        amend: request.amend,
        brief: request.brief,
        head_message,
        files: diffs,
    });

    let model = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or(DEFAULT_AI_MODEL);

    bridge
        .ensure_started(&api_key, repo_path, install_dir)
        .await?;
    if cancel.load(Ordering::SeqCst) {
        return Err(cancelled());
    }

    let created = bridge
        .unary(
            "SdkAgentService/CreateAgent",
            json!({
                "options": {
                    "model": { "id": model },
                    "apiKey": api_key,
                    "name": "GitLibre commit message",
                    "local": { "cwd": [repo_path.to_string_lossy()] },
                    "tools": { "names": [] }
                }
            }),
        )
        .await?;
    let agent_id = created
        .get("agentId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppErrorDto {
            code: "process_failed".into(),
            message: "Cursor SDK bridge did not return an agent id.".into(),
        })?
        .to_string();

    let run_slot = Arc::new(std::sync::Mutex::new(None::<String>));
    let run_slot_for_cb = run_slot.clone();
    let agent_for_cb = agent_id.clone();
    let raw = bridge
        .send_and_collect_text(&agent_id, &prompt, &cancel, move |run_id| {
            if let Ok(mut slot) = run_slot_for_cb.lock() {
                *slot = Some(run_id.clone());
            }
            set_active_run(agent_for_cb.clone(), run_id);
        })
        .await;

    if cancel.load(Ordering::SeqCst) {
        let run_id = run_slot.lock().ok().and_then(|slot| slot.clone());
        if let Some(run_id) = run_id {
            let _ = bridge.cancel_run(&agent_id, &run_id).await;
        }
        bridge.close_agent(&agent_id).await;
        return Err(cancelled());
    }

    bridge.close_agent(&agent_id).await;
    let raw = raw?;
    let mut message = sanitize_commit_message(&raw);
    if request.brief {
        message = brief_commit_subject(&message);
    }
    if message.is_empty() {
        return Err(AppErrorDto {
            code: "process_failed".into(),
            message: "The Cursor agent returned an empty commit message.".into(),
        });
    }
    Ok(message)
}

fn cancelled() -> AppErrorDto {
    AppErrorDto {
        code: "cancelled".into(),
        message: "Commit message generation was cancelled.".into(),
    }
}

pub fn bridge_install_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("cursor-sdk-bridge")
}
