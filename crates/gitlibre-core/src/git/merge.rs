use crate::error::{CoreError, CoreResult, ErrorCode};
use crate::git::identity::{CommitIdentity, commit_signature};
use crate::git::session::{blocking, map_git2, open_repo};
use crate::git::transport::conflicted_paths_in;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Result of merging one local branch into the current branch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MergeOutcome {
    pub summary: String,
    pub has_conflicts: bool,
    pub conflicted_paths: Vec<String>,
}

/// Merge the local branch `name` into the branch that is currently checked out.
///
/// A fast-forward moves the current branch. Any other merge creates a merge
/// commit when the result is clean, and leaves the repository merging when
/// there are conflicts.
pub async fn merge_local_branch(
    repo_path: &Path,
    name: &str,
    identity: Option<CommitIdentity>,
) -> CoreResult<MergeOutcome> {
    let path = repo_path.to_path_buf();
    let name = name.trim().to_string();
    if name.is_empty() || name.contains('\0') {
        return Err(CoreError::new(ErrorCode::Internal, "Invalid branch name"));
    }
    blocking(move || merge_local_branch_at(&path, &name, identity.as_ref())).await
}

fn merge_local_branch_at(
    path: &Path,
    name: &str,
    identity: Option<&CommitIdentity>,
) -> CoreResult<MergeOutcome> {
    let repo = open_repo(path)?;
    if repo.state() != git2::RepositoryState::Clean {
        return Err(CoreError::process_failed(
            "A merge or rebase is already in progress.",
        ));
    }
    let head = repo.head().map_err(map_git2)?;
    if !head.is_branch() {
        return Err(CoreError::process_failed(
            "Checkout a branch before merging.",
        ));
    }
    let current = head.shorthand().unwrap_or("HEAD").to_string();
    if current == name {
        return Err(CoreError::process_failed(
            "This branch is already checked out.",
        ));
    }
    let branch = repo
        .find_branch(name, git2::BranchType::Local)
        .map_err(|err| {
            if err.code() == git2::ErrorCode::NotFound {
                CoreError::process_failed(format!("Branch {name} was not found."))
            } else {
                map_git2(err)
            }
        })?;
    let their_commit = branch.get().peel_to_commit().map_err(map_git2)?;
    let their_oid = their_commit.id();
    let annotated = repo.find_annotated_commit(their_oid).map_err(map_git2)?;
    let (analysis, _) = repo.merge_analysis(&[&annotated]).map_err(map_git2)?;
    if analysis.is_up_to_date() {
        return Ok(MergeOutcome {
            summary: "Already up to date".into(),
            has_conflicts: false,
            conflicted_paths: Vec::new(),
        });
    }
    if analysis.is_unborn() {
        return Err(CoreError::process_failed(
            "Cannot merge into a branch with no commits.",
        ));
    }
    if analysis.is_fast_forward() {
        fast_forward(&repo, &current, their_oid)?;
        return Ok(MergeOutcome {
            summary: "Fast-forward".into(),
            has_conflicts: false,
            conflicted_paths: Vec::new(),
        });
    }

    repo.merge(&[&annotated], None, None)
        .map_err(merge_failed)?;
    let conflicts = conflicted_paths_in(&repo)?;
    if !conflicts.is_empty() {
        return Ok(MergeOutcome {
            summary: format!("Merge finished with {} conflict(s)", conflicts.len()),
            has_conflicts: true,
            conflicted_paths: conflicts,
        });
    }

    let mut index = repo.index().map_err(map_git2)?;
    let tree_id = index.write_tree_to(&repo).map_err(map_git2)?;
    let tree = repo.find_tree(tree_id).map_err(map_git2)?;
    let signature = commit_signature(&repo, identity)?;
    let head_commit = repo
        .head()
        .map_err(map_git2)?
        .peel_to_commit()
        .map_err(map_git2)?;
    let their = repo.find_commit(their_oid).map_err(map_git2)?;
    let message = format!("Merge branch '{name}'");
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        &message,
        &tree,
        &[&head_commit, &their],
    )
    .map_err(map_git2)?;
    repo.cleanup_state().map_err(map_git2)?;
    Ok(MergeOutcome {
        summary: "Merge completed".into(),
        has_conflicts: false,
        conflicted_paths: Vec::new(),
    })
}

fn fast_forward(repo: &git2::Repository, branch_name: &str, oid: git2::Oid) -> CoreResult<()> {
    let commit = repo.find_commit(oid).map_err(map_git2)?;
    let mut conflicts = Vec::new();
    let checkout_result = {
        let mut checkout = git2::build::CheckoutBuilder::new();
        checkout.notify_on(
            git2::CheckoutNotificationType::CONFLICT | git2::CheckoutNotificationType::UNTRACKED,
        );
        checkout.notify(|why, path, _, _, _| {
            if why.is_conflict() || why.is_untracked() {
                if let Some(path) = path {
                    conflicts.push(path.to_string_lossy().into_owned());
                }
            }
            true
        });
        repo.checkout_tree(commit.as_object(), Some(&mut checkout))
    };
    if let Err(err) = checkout_result {
        return Err(merge_blocked(err, &conflicts));
    }
    let refname = format!("refs/heads/{branch_name}");
    repo.reference(&refname, oid, true, "merge: fast-forward")
        .map_err(map_git2)?;
    repo.set_head(&refname).map_err(map_git2)?;
    Ok(())
}

fn merge_failed(err: git2::Error) -> CoreError {
    let message = err.message();
    let lower = message.to_lowercase();
    if lower.contains("would be overwritten")
        || lower.contains("uncommitted")
        || lower.contains("local changes")
        || err.code() == git2::ErrorCode::Conflict
    {
        return CoreError::process_failed(format!(
            "Cannot merge because local changes would be overwritten. Commit, stash, or discard them first. {message}"
        ));
    }
    map_git2(err)
}

fn merge_blocked(err: git2::Error, conflicts: &[String]) -> CoreError {
    let blocked = err.code() == git2::ErrorCode::Conflict
        || err.class() == git2::ErrorClass::Checkout
        || !conflicts.is_empty();
    if !blocked {
        return map_git2(err);
    }
    let mut message = String::from(
        "Cannot merge because local changes would be overwritten. Commit, stash, or discard them first.",
    );
    if !conflicts.is_empty() {
        message.push(' ');
        message.push_str(&conflicts.join(", "));
        message.push('.');
    }
    CoreError::process_failed(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::stage::{CommitOptions, commit_index};
    use crate::testutil;
    use std::fs;
    use std::path::Path;

    fn checkout(repo: &git2::Repository, branch: &str) {
        let refname = format!("refs/heads/{branch}");
        repo.set_head(&refname).unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::default().force()))
            .unwrap();
    }

    #[tokio::test]
    async fn merge_fast_forwards_the_current_branch() {
        let dir = tempfile::tempdir().unwrap();
        let repo = testutil::init_repo(dir.path());
        let base = testutil::commit_file(&repo, "a.txt", "base\n", "base");
        let base_commit = repo.find_commit(base).unwrap();
        repo.branch("feature", &base_commit, false).unwrap();
        checkout(&repo, "feature");
        testutil::commit_file(&repo, "b.txt", "feature\n", "feature");
        checkout(&repo, "main");
        drop(base_commit);
        drop(repo);

        let outcome = merge_local_branch(dir.path(), "feature", None)
            .await
            .unwrap();
        assert_eq!(outcome.summary, "Fast-forward");
        assert!(!outcome.has_conflicts);
        assert_eq!(
            fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "feature\n"
        );
        let repo = git2::Repository::open(dir.path()).unwrap();
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parent_count(), 1);
        assert_eq!(head.message().unwrap(), "feature");
    }

    #[tokio::test]
    async fn merge_creates_a_merge_commit_when_histories_diverged() {
        let dir = tempfile::tempdir().unwrap();
        let repo = testutil::init_repo(dir.path());
        let base = testutil::commit_file(&repo, "a.txt", "base\n", "base");
        let base_commit = repo.find_commit(base).unwrap();
        repo.branch("feature", &base_commit, false).unwrap();
        testutil::commit_file(&repo, "main.txt", "main\n", "main");
        checkout(&repo, "feature");
        testutil::commit_file(&repo, "feature.txt", "feature\n", "feature");
        checkout(&repo, "main");
        drop(base_commit);
        drop(repo);

        let outcome = merge_local_branch(dir.path(), "feature", None)
            .await
            .unwrap();
        assert_eq!(outcome.summary, "Merge completed");
        let repo = git2::Repository::open(dir.path()).unwrap();
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parent_count(), 2);
        assert_eq!(head.message().unwrap(), "Merge branch 'feature'");
        assert_eq!(
            fs::read_to_string(dir.path().join("feature.txt")).unwrap(),
            "feature\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("main.txt")).unwrap(),
            "main\n"
        );
    }

    #[tokio::test]
    async fn merge_reports_conflicts_and_a_later_commit_finishes_it() {
        let dir = tempfile::tempdir().unwrap();
        let repo = testutil::init_repo(dir.path());
        let base = testutil::commit_file(&repo, "f.txt", "base\n", "base");
        let base_commit = repo.find_commit(base).unwrap();
        repo.branch("feature", &base_commit, false).unwrap();
        testutil::commit_file(&repo, "f.txt", "main\n", "main");
        checkout(&repo, "feature");
        testutil::commit_file(&repo, "f.txt", "feature\n", "feature");
        checkout(&repo, "main");
        let before = repo.head().unwrap().peel_to_commit().unwrap().id();
        drop(base_commit);
        drop(repo);

        let outcome = merge_local_branch(dir.path(), "feature", None)
            .await
            .unwrap();
        assert!(outcome.has_conflicts, "{outcome:?}");
        assert!(outcome.conflicted_paths.iter().any(|path| path == "f.txt"));

        let repo = git2::Repository::open(dir.path()).unwrap();
        assert_eq!(repo.head().unwrap().peel_to_commit().unwrap().id(), before);
        assert_eq!(repo.state(), git2::RepositoryState::Merge);
        drop(repo);

        fs::write(dir.path().join("f.txt"), "resolved\n").unwrap();
        let repo = git2::Repository::open(dir.path()).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("f.txt")).unwrap();
        index.write().unwrap();
        drop(index);
        drop(repo);

        commit_index(
            dir.path(),
            "Merge branch 'feature'",
            CommitOptions {
                amend: false,
                sign_off: false,
                sign_commit: false,
                no_verify: true,
            },
            None,
        )
        .await
        .unwrap();

        let repo = git2::Repository::open(dir.path()).unwrap();
        assert_eq!(repo.state(), git2::RepositoryState::Clean);
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parent_count(), 2);
        assert_eq!(
            fs::read_to_string(dir.path().join("f.txt")).unwrap(),
            "resolved\n"
        );
    }

    #[tokio::test]
    async fn merge_of_the_current_branch_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let repo = testutil::init_repo(dir.path());
        testutil::commit_file(&repo, "a.txt", "base\n", "base");
        drop(repo);
        let err = merge_local_branch(dir.path(), "main", None)
            .await
            .unwrap_err();
        assert!(err.message.contains("already checked out"), "{err:?}");
    }

    #[tokio::test]
    async fn merge_is_already_up_to_date_when_the_branch_is_contained() {
        let dir = tempfile::tempdir().unwrap();
        let repo = testutil::init_repo(dir.path());
        let base = testutil::commit_file(&repo, "a.txt", "base\n", "base");
        let base_commit = repo.find_commit(base).unwrap();
        repo.branch("feature", &base_commit, false).unwrap();
        testutil::commit_file(&repo, "b.txt", "more\n", "more");
        drop(base_commit);
        drop(repo);

        let outcome = merge_local_branch(dir.path(), "feature", None)
            .await
            .unwrap();
        assert_eq!(outcome.summary, "Already up to date");
        let repo = git2::Repository::open(dir.path()).unwrap();
        assert_eq!(
            repo.head()
                .unwrap()
                .peel_to_commit()
                .unwrap()
                .message()
                .unwrap(),
            "more"
        );
    }
}
