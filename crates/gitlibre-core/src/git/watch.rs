use crate::error::CoreResult;
use crate::git::session::open_repo;
use std::path::{Path, PathBuf};

/// Directories the desktop watcher should observe for one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoWatchRoots {
    pub workdir: PathBuf,
    pub gitdir: PathBuf,
}

pub fn repo_watch_roots(repo_path: &Path) -> CoreResult<RepoWatchRoots> {
    let repo = open_repo(repo_path)?;
    let workdir = repo
        .workdir()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| repo_path.to_path_buf());
    Ok(RepoWatchRoots {
        workdir: canonical_or(workdir),
        gitdir: canonical_or(repo.path().to_path_buf()),
    })
}

/// Classify a batch of changed paths.
///
/// Returns `None` when nothing GitLibre shows has changed. Otherwise returns
/// whether any change can affect history or branch names (`refs`).
pub fn classify_repo_changes(repo_path: &Path, paths: &[PathBuf]) -> CoreResult<Option<bool>> {
    let repo = open_repo(repo_path)?;
    let roots = RepoWatchRoots {
        workdir: canonical_or(
            repo.workdir()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| repo_path.to_path_buf()),
        ),
        gitdir: canonical_or(repo.path().to_path_buf()),
    };
    let mut relevant = false;
    let mut refs = false;
    for path in paths {
        match classify_one(&repo, &roots, path) {
            WatchHint::Ignore => {}
            WatchHint::Worktree => relevant = true,
            WatchHint::Refs => {
                relevant = true;
                refs = true;
            }
        }
    }
    Ok(relevant.then_some(refs))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchHint {
    Ignore,
    Worktree,
    Refs,
}

fn classify_one(repo: &git2::Repository, roots: &RepoWatchRoots, path: &Path) -> WatchHint {
    let path = canonical_or(path.to_path_buf());
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".lock"))
    {
        return WatchHint::Ignore;
    }
    if let Ok(rel) = path.strip_prefix(&roots.gitdir) {
        return classify_git_path(rel);
    }
    if path == roots.gitdir {
        return WatchHint::Refs;
    }
    let Ok(rel) = path.strip_prefix(&roots.workdir) else {
        return WatchHint::Ignore;
    };
    if rel.as_os_str().is_empty() {
        return WatchHint::Worktree;
    }
    if rel == Path::new(".git") {
        return WatchHint::Refs;
    }
    if repo.is_path_ignored(rel).unwrap_or(false) {
        return WatchHint::Ignore;
    }
    WatchHint::Worktree
}

fn classify_git_path(rel: &Path) -> WatchHint {
    let mut parts = rel.components();
    let Some(first) = parts.next() else {
        return WatchHint::Refs;
    };
    let first = first.as_os_str().to_string_lossy();
    match first.as_ref() {
        "objects" | "logs" | "hooks" | "lfs" => WatchHint::Ignore,
        "HEAD" | "ORIG_HEAD" | "FETCH_HEAD" | "MERGE_HEAD" | "CHERRY_PICK_HEAD" | "REVERT_HEAD"
        | "packed-refs" | "refs" | "rebase-merge" | "rebase-apply" | "sequencer" => WatchHint::Refs,
        "index" | "config" | "info" | "MERGE_MSG" | "MERGE_MODE" => WatchHint::Worktree,
        _ => WatchHint::Ignore,
    }
}

fn canonical_or(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil;
    use std::fs;

    #[test]
    fn classifies_worktree_git_and_ignored_paths() {
        let dir = tempfile::tempdir().unwrap();
        let repo = testutil::init_repo(dir.path());
        testutil::commit_file(&repo, "a.txt", "base\n", "base");
        fs::write(dir.path().join(".gitignore"), "ignored.txt\n").unwrap();
        drop(repo);

        let roots = repo_watch_roots(dir.path()).unwrap();
        assert_eq!(roots.workdir, dir.path().canonicalize().unwrap());

        let changed = classify_repo_changes(dir.path(), &[dir.path().join("a.txt")]).unwrap();
        assert_eq!(changed, Some(false));

        let ignored = classify_repo_changes(dir.path(), &[dir.path().join("ignored.txt")]).unwrap();
        assert_eq!(ignored, None);

        let head = classify_repo_changes(dir.path(), &[roots.gitdir.join("HEAD")]).unwrap();
        assert_eq!(head, Some(true));

        let object = classify_repo_changes(
            dir.path(),
            &[roots.gitdir.join("objects").join("ab").join("cdef")],
        )
        .unwrap();
        assert_eq!(object, None);

        let lock = classify_repo_changes(dir.path(), &[roots.gitdir.join("index.lock")]).unwrap();
        assert_eq!(lock, None);
    }
}
