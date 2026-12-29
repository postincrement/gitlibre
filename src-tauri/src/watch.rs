use crate::dto::RepoChangedEvent;
use crate::state::AppState;
use gitlibre_core::{CoreError, RepositoryId, classify_repo_changes, repo_watch_roots};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const DEBOUNCE: Duration = Duration::from_millis(400);
const MAX_WAIT: Duration = Duration::from_millis(1200);

pub struct ActiveWatch {
    pub repository_id: RepositoryId,
    _watcher: RecommendedWatcher,
}

pub fn start_watch(
    app: AppHandle,
    state: &AppState,
    repository_id: RepositoryId,
    repo_path: PathBuf,
) -> Result<(), CoreError> {
    stop_watch(state, None);
    if !repo_path.exists() {
        return Ok(());
    }
    let roots = repo_watch_roots(&repo_path)?;
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher = RecommendedWatcher::new(
        move |result| {
            let _ = tx.send(result);
        },
        Config::default(),
    )
    .map_err(|err| CoreError::process_failed(format!("Could not watch the repository: {err}")))?;
    watcher
        .watch(&roots.workdir, RecursiveMode::Recursive)
        .map_err(|err| {
            CoreError::process_failed(format!("Could not watch the repository: {err}"))
        })?;
    if !roots.gitdir.starts_with(&roots.workdir) {
        watcher
            .watch(&roots.gitdir, RecursiveMode::Recursive)
            .map_err(|err| {
                CoreError::process_failed(format!("Could not watch the repository: {err}"))
            })?;
    }

    let watch_path = repo_path.clone();
    std::thread::spawn(move || debounce_loop(app, repository_id, watch_path, rx));

    let mut slot = state
        .repo_watch
        .lock()
        .map_err(|_| CoreError::process_failed("Repository watch lock was poisoned"))?;
    *slot = Some(ActiveWatch {
        repository_id,
        _watcher: watcher,
    });
    Ok(())
}

pub fn stop_watch(state: &AppState, repository_id: Option<RepositoryId>) {
    let Ok(mut slot) = state.repo_watch.lock() else {
        return;
    };
    let should_stop = match (slot.as_ref(), repository_id) {
        (Some(active), Some(id)) => active.repository_id == id,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if should_stop {
        *slot = None;
    }
}

fn debounce_loop(
    app: AppHandle,
    repository_id: RepositoryId,
    repo_path: PathBuf,
    rx: mpsc::Receiver<notify::Result<Event>>,
) {
    let mut pending = Vec::new();
    let mut first: Option<Instant> = None;
    loop {
        match rx.recv_timeout(DEBOUNCE) {
            Ok(Ok(event)) => {
                if matches!(event.kind, EventKind::Access(_)) {
                    continue;
                }
                if first.is_none() {
                    first = Some(Instant::now());
                }
                pending.extend(event.paths);
                if first.is_some_and(|started| started.elapsed() >= MAX_WAIT) {
                    flush(&app, repository_id, &repo_path, &mut pending);
                    first = None;
                }
            }
            Ok(Err(_)) => {}
            Err(RecvTimeoutError::Timeout) => {
                if !pending.is_empty() {
                    flush(&app, repository_id, &repo_path, &mut pending);
                    first = None;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn flush(
    app: &AppHandle,
    repository_id: RepositoryId,
    repo_path: &PathBuf,
    pending: &mut Vec<PathBuf>,
) {
    let paths = std::mem::take(pending);
    let Ok(Some(refs_changed)) = classify_repo_changes(repo_path, &paths) else {
        return;
    };
    let _ = app.emit(
        "repo-changed",
        RepoChangedEvent {
            repository_id,
            refs_changed,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitlibre_core::classify_repo_changes;
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn watcher_notices_a_worktree_edit() {
        let dir = tempfile::tempdir().unwrap();
        let mut opts = git2::RepositoryInitOptions::new();
        opts.initial_head("main");
        let repo = git2::Repository::init_opts(dir.path(), &opts).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "test@example.com").unwrap();
        fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        drop(cfg);
        drop(repo);

        let roots = repo_watch_roots(dir.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut watcher = RecommendedWatcher::new(
            move |result| {
                let _ = tx.send(result);
            },
            Config::default(),
        )
        .unwrap();
        watcher
            .watch(&roots.workdir, RecursiveMode::Recursive)
            .unwrap();

        fs::write(dir.path().join("a.txt"), "two\n").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw = false;
        while Instant::now() < deadline {
            if let Ok(Ok(event)) = rx.recv_timeout(Duration::from_millis(200)) {
                if classify_repo_changes(dir.path(), &event.paths)
                    .unwrap()
                    .is_some()
                {
                    saw = true;
                    break;
                }
            }
        }
        assert!(saw, "expected a filesystem event for the edited file");
    }
}
