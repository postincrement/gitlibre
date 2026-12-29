//! Append repository-root `.gitignore` patterns for working-tree paths.

use crate::error::{CoreError, CoreResult, ErrorCode};
use crate::git::session::blocking;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

/// One path to record in the repository `.gitignore`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitignoreTarget {
    /// Repo-relative path using `/` separators.
    pub path: String,
    /// When true, the pattern ignores the directory and its contents.
    pub directory: bool,
}

/// Append ignore patterns for `targets` to the repository-root `.gitignore`.
///
/// Creates the file when it does not exist. Existing identical patterns are
/// left unchanged. Patterns are anchored at the repository root.
pub async fn add_to_gitignore(repo_path: &Path, targets: &[GitignoreTarget]) -> CoreResult<()> {
    if !repo_path.exists() {
        return Err(CoreError::path_not_found(repo_path.display()));
    }
    let patterns = targets
        .iter()
        .map(pattern_for_target)
        .collect::<CoreResult<Vec<_>>>()?;
    if patterns.is_empty() {
        return Ok(());
    }
    let repo_path = repo_path.to_path_buf();
    blocking(move || append_patterns(&repo_path, &patterns)).await
}

fn pattern_for_target(target: &GitignoreTarget) -> CoreResult<String> {
    let rel = normalize_ignore_path(&target.path)?;
    let escaped = escape_gitignore_path(&rel);
    if target.directory {
        Ok(format!("/{escaped}/"))
    } else {
        Ok(format!("/{escaped}"))
    }
}

fn normalize_ignore_path(path: &str) -> CoreResult<String> {
    let trimmed = path.trim().replace('\\', "/");
    let trimmed = trimmed.trim_matches('/');
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('\n')
        || trimmed.contains('\r')
    {
        return Err(CoreError::new(
            ErrorCode::Internal,
            format!("Invalid path: {path}"),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(CoreError::new(
            ErrorCode::Internal,
            format!("Invalid path: {path}"),
        ));
    }
    let p = Path::new(trimmed);
    if p.is_absolute()
        || trimmed
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(CoreError::new(
            ErrorCode::Internal,
            format!("Invalid path: {path}"),
        ));
    }
    Ok(trimmed.to_string())
}

/// Escape a literal path so gitignore treats it as a name.
fn escape_gitignore_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for (i, ch) in path.chars().enumerate() {
        match ch {
            '\\' | '*' | '?' | '[' | ']' => {
                out.push('\\');
                out.push(ch);
            }
            '#' | '!' if i == 0 => {
                out.push('\\');
                out.push(ch);
            }
            ' ' if i + 1 == path.len() => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn append_patterns(repo_path: &Path, patterns: &[String]) -> CoreResult<()> {
    let gitignore = repo_path.join(".gitignore");
    if gitignore.is_dir() {
        return Err(CoreError::process_failed(
            "Cannot update .gitignore: the path is a directory.",
        ));
    }
    let existing = match std::fs::read_to_string(&gitignore) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(CoreError::process_failed(format!(
                "Failed to read .gitignore: {err}"
            )));
        }
    };

    let mut seen: HashSet<String> = existing
        .lines()
        .map(|line| line.trim().to_string())
        .collect();
    let mut to_add = Vec::new();
    for pattern in patterns {
        if seen.insert(pattern.clone()) {
            to_add.push(pattern.clone());
        }
    }
    if to_add.is_empty() {
        return Ok(());
    }

    let mut out = existing;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for pattern in to_add {
        out.push_str(&pattern);
        out.push('\n');
    }
    std::fs::write(&gitignore, out)
        .map_err(|err| CoreError::process_failed(format!("Failed to write .gitignore: {err}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::show::{ChangeArea, UNCOMMITTED_COMMIT_ID, list_commit_files};
    use crate::testutil;
    use tempfile::tempdir;

    fn target(path: &str, directory: bool) -> GitignoreTarget {
        GitignoreTarget {
            path: path.into(),
            directory,
        }
    }

    #[tokio::test]
    async fn creates_gitignore_and_hides_untracked_file() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(repo_path.join("src/app")).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::commit_file(&repo, "README.md", "hi\n", "init");
        drop(repo);

        std::fs::write(repo_path.join("src/app/secret.log"), "nope\n").unwrap();
        add_to_gitignore(&repo_path, &[target("src/app/secret.log", false)])
            .await
            .unwrap();

        let text = std::fs::read_to_string(repo_path.join(".gitignore")).unwrap();
        assert_eq!(text, "/src/app/secret.log\n");

        let files = list_commit_files(&repo_path, UNCOMMITTED_COMMIT_ID)
            .await
            .unwrap();
        assert!(
            !files
                .iter()
                .any(|f| f.path == "src/app/secret.log" && f.area == Some(ChangeArea::Untracked))
        );
        assert!(files.iter().any(|f| f.path == ".gitignore"));
    }

    #[tokio::test]
    async fn ignores_directory_and_skips_duplicates() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(repo_path.join("tmp/cache")).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::commit_file(&repo, "README.md", "hi\n", "init");
        drop(repo);

        std::fs::write(repo_path.join(".gitignore"), "keep-me\n").unwrap();
        std::fs::write(repo_path.join("tmp/cache/a.bin"), "x\n").unwrap();
        std::fs::write(repo_path.join("tmp/other.txt"), "y\n").unwrap();

        add_to_gitignore(&repo_path, &[target("tmp", true)])
            .await
            .unwrap();
        add_to_gitignore(&repo_path, &[target("tmp", true)])
            .await
            .unwrap();

        let text = std::fs::read_to_string(repo_path.join(".gitignore")).unwrap();
        assert_eq!(text, "keep-me\n/tmp/\n");

        let files = list_commit_files(&repo_path, UNCOMMITTED_COMMIT_ID)
            .await
            .unwrap();
        assert!(!files.iter().any(|f| f.path.starts_with("tmp/")));
    }

    #[tokio::test]
    async fn appends_after_missing_trailing_newline_and_escapes() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::commit_file(&repo, "README.md", "hi\n", "init");
        drop(repo);

        std::fs::write(repo_path.join(".gitignore"), "existing").unwrap();
        add_to_gitignore(&repo_path, &[target("foo[1].txt", false)])
            .await
            .unwrap();

        let text = std::fs::read_to_string(repo_path.join(".gitignore")).unwrap();
        assert_eq!(text, "existing\n/foo\\[1\\].txt\n");
    }

    #[tokio::test]
    async fn rejects_parent_directory_paths() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        testutil::init_repo(&repo_path);

        let err = add_to_gitignore(&repo_path, &[target("../outside", false)])
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Internal);
        assert!(!repo_path.join(".gitignore").exists());
    }
}
