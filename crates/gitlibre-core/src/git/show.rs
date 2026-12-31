use crate::error::{CoreError, CoreResult};
use crate::git::session::{blocking, map_git2, open_repo};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Where a working-tree change lives relative to the index.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ChangeArea {
    Staged,
    Unstaged,
    Untracked,
}

/// A path changed in a commit (or the working tree).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CommitFileChange {
    /// Git status letter: A, M, D, R, C, T, etc.
    pub status: String,
    pub path: String,
    /// Present for renames/copies (status R/C).
    pub old_path: Option<String>,
    /// Set for working-tree listings; omitted for historical commits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<ChangeArea>,
}

/// Synthetic id used by the UI for the dirty working-tree row.
pub const UNCOMMITTED_COMMIT_ID: &str = "__gitlibre_uncommitted__";

/// List files changed by `commit`, or working-tree paths when `commit` is
/// [`UNCOMMITTED_COMMIT_ID`].
pub async fn list_commit_files(
    repo_path: &Path,
    commit: &str,
) -> CoreResult<Vec<CommitFileChange>> {
    if !repo_path.exists() {
        return Err(CoreError::path_not_found(repo_path.display()));
    }
    if commit == UNCOMMITTED_COMMIT_ID {
        let path = repo_path.to_path_buf();
        return blocking(move || list_working_tree_files(&path)).await;
    }
    if commit.is_empty() || commit.contains('\0') || commit.starts_with('-') {
        return Err(CoreError::new(
            crate::error::ErrorCode::Internal,
            "Invalid commit id",
        ));
    }
    let path = repo_path.to_path_buf();
    let commit = commit.to_string();
    blocking(move || list_commit_files_at(&path, &commit)).await
}

fn list_commit_files_at(repo_path: &Path, commit: &str) -> CoreResult<Vec<CommitFileChange>> {
    let repo = open_repo(repo_path)?;
    let commit = repo
        .revparse_single(commit)
        .map_err(map_git2)?
        .peel_to_commit()
        .map_err(map_git2)?;
    let diff = commit_diff(&repo, &commit, None)?;
    Ok(deltas_to_changes(&diff, None))
}

fn list_working_tree_files(repo_path: &Path) -> CoreResult<Vec<CommitFileChange>> {
    let repo = open_repo(repo_path)?;
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .renames_head_to_index(true)
        .renames_index_to_workdir(true);
    let statuses = repo.statuses(Some(&mut opts)).map_err(map_git2)?;
    let mut files = Vec::new();
    for entry in statuses.iter() {
        let path = entry.path().unwrap_or("").to_string();
        if path.is_empty() || path.ends_with('/') || path.ends_with('\\') {
            continue;
        }
        let status = entry.status();
        if status.is_wt_new() {
            files.push(change(&path, "?", None, Some(ChangeArea::Untracked)));
            continue;
        }
        if status.is_index_new()
            || status.is_index_modified()
            || status.is_index_deleted()
            || status.is_index_renamed()
            || status.is_index_typechange()
        {
            let (letter, old) = staged_change(entry);
            files.push(change(&path, &letter, old, Some(ChangeArea::Staged)));
        }
        if status.is_wt_modified()
            || status.is_wt_deleted()
            || status.is_wt_renamed()
            || status.is_wt_typechange()
            || status.is_conflicted()
        {
            let letter = if status.is_conflicted() {
                "U"
            } else if status.is_wt_deleted() {
                "D"
            } else if status.is_wt_renamed() {
                "R"
            } else if status.is_wt_typechange() {
                "T"
            } else {
                "M"
            };
            files.push(change(&path, letter, None, Some(ChangeArea::Unstaged)));
        }
    }
    Ok(files)
}

fn staged_change(entry: git2::StatusEntry<'_>) -> (String, Option<String>) {
    let status = entry.status();
    if status.is_index_renamed() {
        let old = entry
            .head_to_index()
            .and_then(|delta| delta.old_file().path())
            .map(|path| path.to_string_lossy().into_owned());
        return ("R".into(), old);
    }
    let letter = if status.is_index_new() {
        "A"
    } else if status.is_index_deleted() {
        "D"
    } else if status.is_index_typechange() {
        "T"
    } else {
        "M"
    };
    (letter.into(), None)
}

fn change(
    path: &str,
    status: &str,
    old_path: Option<String>,
    area: Option<ChangeArea>,
) -> CommitFileChange {
    CommitFileChange {
        status: status.to_string(),
        path: path.to_string(),
        old_path,
        area,
    }
}

/// Unified diff for a single path in `commit`, or the working tree when
/// `commit` is [`UNCOMMITTED_COMMIT_ID`].
pub async fn get_commit_file_diff(
    repo_path: &Path,
    commit: &str,
    path: &str,
) -> CoreResult<String> {
    get_commit_file_diff_with_old_path(repo_path, commit, path, None, None).await
}

pub async fn get_commit_file_diff_with_old_path(
    repo_path: &Path,
    commit: &str,
    path: &str,
    old_path: Option<&str>,
    area: Option<ChangeArea>,
) -> CoreResult<String> {
    if !repo_path.exists() {
        return Err(CoreError::path_not_found(repo_path.display()));
    }
    validate_path_arg(path)?;
    if let Some(old) = old_path {
        validate_path_arg(old)?;
    }
    let repo_path = repo_path.to_path_buf();
    let commit = commit.to_string();
    let path = path.to_string();
    let old_path = old_path.map(str::to_string);
    blocking(move || diff_file(&repo_path, &commit, &path, old_path.as_deref(), area)).await
}

/// List files that differ between two revisions.
///
/// Either side may be a commit id or [`UNCOMMITTED_COMMIT_ID`] for the working tree.
pub async fn list_revision_files(
    repo_path: &Path,
    from: &str,
    to: &str,
) -> CoreResult<Vec<CommitFileChange>> {
    if !repo_path.exists() {
        return Err(CoreError::path_not_found(repo_path.display()));
    }
    validate_revision(from)?;
    validate_revision(to)?;
    if from == UNCOMMITTED_COMMIT_ID && to == UNCOMMITTED_COMMIT_ID {
        let path = repo_path.to_path_buf();
        return blocking(move || list_working_tree_files(&path)).await;
    }
    let path = repo_path.to_path_buf();
    let from = from.to_string();
    let to = to.to_string();
    blocking(move || {
        let repo = open_repo(&path)?;
        let (from, to, invert) = ordered_revision_pair(&from, &to);
        let diff = revision_diff(&repo, &from, &to, None)?;
        let files = deltas_to_changes(&diff, None);
        Ok(if invert { invert_changes(files) } else { files })
    })
    .await
}

/// Unified diff for a single path between two revisions.
pub async fn get_revision_file_diff(
    repo_path: &Path,
    from: &str,
    to: &str,
    path: &str,
    old_path: Option<&str>,
) -> CoreResult<String> {
    if !repo_path.exists() {
        return Err(CoreError::path_not_found(repo_path.display()));
    }
    validate_revision(from)?;
    validate_revision(to)?;
    validate_path_arg(path)?;
    if let Some(old) = old_path {
        validate_path_arg(old)?;
    }
    let repo_path = repo_path.to_path_buf();
    let from = from.to_string();
    let to = to.to_string();
    let path = path.to_string();
    let old_path = old_path.map(str::to_string);
    blocking(move || revision_diff_file(&repo_path, &from, &to, &path, old_path.as_deref())).await
}

/// Before/after bytes for a path between two revisions.
pub async fn get_revision_file_bytes_pair(
    repo_path: &Path,
    from: &str,
    to: &str,
    path: &str,
    old_path: Option<&str>,
    status: &str,
) -> CoreResult<FileBytesPair> {
    if !repo_path.exists() {
        return Err(CoreError::path_not_found(repo_path.display()));
    }
    validate_revision(from)?;
    validate_revision(to)?;
    validate_path_arg(path)?;
    if let Some(old) = old_path {
        validate_path_arg(old)?;
    }
    let repo_path = repo_path.to_path_buf();
    let from = from.to_string();
    let to = to.to_string();
    let path = path.to_string();
    let old_path = old_path.map(str::to_string);
    let status = status.to_string();
    blocking(move || {
        revision_bytes_pair(&repo_path, &from, &to, &path, old_path.as_deref(), &status)
    })
    .await
}

fn diff_file(
    repo_path: &Path,
    commit: &str,
    path: &str,
    old_path: Option<&str>,
    area: Option<ChangeArea>,
) -> CoreResult<String> {
    let repo = open_repo(repo_path)?;
    if commit == UNCOMMITTED_COMMIT_ID {
        let text = working_tree_diff(&repo, path, old_path, area)?;
        return Ok(fill_added_file_contents(
            &repo, repo_path, commit, path, old_path, area, text,
        ));
    }
    let commit_obj = repo
        .revparse_single(commit)
        .map_err(map_git2)?
        .peel_to_commit()
        .map_err(map_git2)?;
    let diff = commit_diff(&repo, &commit_obj, Some((path, old_path)))?;
    let text = diff_to_string(&diff)?;
    Ok(fill_added_file_contents(
        &repo, repo_path, commit, path, old_path, area, text,
    ))
}

fn working_tree_diff(
    repo: &git2::Repository,
    path: &str,
    old_path: Option<&str>,
    area: Option<ChangeArea>,
) -> CoreResult<String> {
    match area {
        Some(ChangeArea::Staged) => {
            let head = head_tree(repo)?;
            let diff = tree_to_index(repo, head.as_ref(), path, old_path)?;
            diff_to_string(&diff)
        }
        Some(ChangeArea::Unstaged) => {
            let diff = index_to_workdir(repo, path, old_path, false)?;
            diff_to_string(&diff)
        }
        Some(ChangeArea::Untracked) => {
            let diff = index_to_workdir(repo, path, old_path, true)?;
            diff_to_string(&diff)
        }
        None => {
            if let Some(head) = head_tree(repo)? {
                let diff = tree_to_workdir(repo, &head, path, old_path)?;
                let text = diff_to_string(&diff)?;
                if !text.trim().is_empty() {
                    return Ok(text);
                }
            }
            let staged = tree_to_index(repo, head_tree(repo)?.as_ref(), path, old_path)?;
            let text = diff_to_string(&staged)?;
            if !text.trim().is_empty() {
                return Ok(text);
            }
            let untracked = index_to_workdir(repo, path, old_path, true)?;
            diff_to_string(&untracked)
        }
    }
}

fn head_tree(repo: &git2::Repository) -> CoreResult<Option<git2::Tree<'_>>> {
    match repo.head() {
        Ok(head) => Ok(Some(head.peel_to_tree().map_err(map_git2)?)),
        Err(_) => Ok(None),
    }
}

fn commit_diff<'a>(
    repo: &'a git2::Repository,
    commit: &git2::Commit<'a>,
    pathspec: Option<(&str, Option<&str>)>,
) -> CoreResult<git2::Diff<'a>> {
    let new_tree = commit.tree().map_err(map_git2)?;
    let old_tree = commit.parent(0).ok().and_then(|parent| parent.tree().ok());
    let mut opts = git2::DiffOptions::new();
    apply_pathspec(&mut opts, pathspec);
    let mut diff = repo
        .diff_tree_to_tree(old_tree.as_ref(), Some(&new_tree), Some(&mut opts))
        .map_err(map_git2)?;
    diff.find_similar(None).map_err(map_git2)?;
    Ok(diff)
}

fn validate_revision(rev: &str) -> CoreResult<()> {
    if rev == UNCOMMITTED_COMMIT_ID {
        return Ok(());
    }
    if rev.is_empty() || rev.contains('\0') || rev.starts_with('-') {
        return Err(CoreError::new(
            crate::error::ErrorCode::Internal,
            "Invalid commit id",
        ));
    }
    Ok(())
}

fn apply_pathspec(opts: &mut git2::DiffOptions, pathspec: Option<(&str, Option<&str>)>) {
    if let Some((path, old)) = pathspec {
        opts.disable_pathspec_match(true);
        opts.pathspec(path);
        if let Some(old) = old
            && old != path
        {
            opts.pathspec(old);
        }
    }
}

fn peel_commit<'a>(repo: &'a git2::Repository, rev: &str) -> CoreResult<git2::Commit<'a>> {
    repo.revparse_single(rev)
        .map_err(map_git2)?
        .peel_to_commit()
        .map_err(map_git2)
}

fn ordered_revision_pair(from: &str, to: &str) -> (String, String, bool) {
    if from == UNCOMMITTED_COMMIT_ID && to != UNCOMMITTED_COMMIT_ID {
        (to.to_string(), from.to_string(), true)
    } else {
        (from.to_string(), to.to_string(), false)
    }
}

fn revision_diff<'a>(
    repo: &'a git2::Repository,
    from: &str,
    to: &str,
    pathspec: Option<(&str, Option<&str>)>,
) -> CoreResult<git2::Diff<'a>> {
    let mut opts = git2::DiffOptions::new();
    apply_pathspec(&mut opts, pathspec);
    let mut diff = match (from == UNCOMMITTED_COMMIT_ID, to == UNCOMMITTED_COMMIT_ID) {
        (true, true) | (true, false) => repo
            .diff_tree_to_tree(None, None, Some(&mut opts))
            .map_err(map_git2)?,
        (false, false) => {
            let from_commit = peel_commit(repo, from)?;
            let to_commit = peel_commit(repo, to)?;
            let old_tree = from_commit.tree().map_err(map_git2)?;
            let new_tree = to_commit.tree().map_err(map_git2)?;
            repo.diff_tree_to_tree(Some(&old_tree), Some(&new_tree), Some(&mut opts))
                .map_err(map_git2)?
        }
        (false, true) => {
            let from_commit = peel_commit(repo, from)?;
            let old_tree = from_commit.tree().map_err(map_git2)?;
            opts.include_untracked(true).show_untracked_content(true);
            repo.diff_tree_to_workdir_with_index(Some(&old_tree), Some(&mut opts))
                .map_err(map_git2)?
        }
    };
    diff.find_similar(None).map_err(map_git2)?;
    Ok(diff)
}

fn invert_changes(files: Vec<CommitFileChange>) -> Vec<CommitFileChange> {
    files
        .into_iter()
        .map(|file| {
            let status = match file.status.as_str() {
                "A" | "?" => "D".to_string(),
                "D" => "A".to_string(),
                other => other.to_string(),
            };
            if file.status == "R" || file.status == "C" {
                CommitFileChange {
                    status,
                    path: file.old_path.clone().unwrap_or_else(|| file.path.clone()),
                    old_path: Some(file.path),
                    area: file.area,
                }
            } else {
                CommitFileChange {
                    status,
                    path: file.path,
                    old_path: file.old_path,
                    area: file.area,
                }
            }
        })
        .collect()
}

fn revision_diff_file(
    repo_path: &Path,
    from: &str,
    to: &str,
    path: &str,
    old_path: Option<&str>,
) -> CoreResult<String> {
    let repo = open_repo(repo_path)?;
    let (from_ord, to_ord, invert) = ordered_revision_pair(from, to);
    let (path_ord, old_ord) = if invert {
        (old_path.unwrap_or(path), Some(path))
    } else {
        (path, old_path)
    };
    let diff = revision_diff(&repo, &from_ord, &to_ord, Some((path_ord, old_ord)))?;
    let mut text = diff_to_string(&diff)?;
    if invert {
        text = invert_unified_diff(&text);
    }
    Ok(fill_revision_added_file_contents(
        &repo, repo_path, from, to, path, old_path, text,
    ))
}

fn invert_unified_diff(patch: &str) -> String {
    let mut out = String::new();
    let mut lines = patch.lines().peekable();
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("--- ") {
            if let Some(next) = lines.peek()
                && next.starts_with("+++ ")
            {
                let plus = lines.next().unwrap();
                out.push_str("--- ");
                out.push_str(plus.strip_prefix("+++ ").unwrap_or(plus));
                out.push('\n');
                out.push_str("+++ ");
                out.push_str(rest);
                out.push('\n');
                continue;
            }
        }
        if line.starts_with("new file mode ") {
            out.push_str(&line.replacen("new file mode", "deleted file mode", 1));
            out.push('\n');
            continue;
        }
        if line.starts_with("deleted file mode ") {
            out.push_str(&line.replacen("deleted file mode", "new file mode", 1));
            out.push('\n');
            continue;
        }
        if let Some(inverted) = invert_hunk_header(line) {
            out.push_str(&inverted);
            out.push('\n');
            continue;
        }
        if let Some(rest) = line.strip_prefix('+')
            && !line.starts_with("+++")
        {
            out.push('-');
            out.push_str(rest);
            out.push('\n');
            continue;
        }
        if let Some(rest) = line.strip_prefix('-')
            && !line.starts_with("---")
        {
            out.push('+');
            out.push_str(rest);
            out.push('\n');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn invert_hunk_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, tail) = rest.split_once(" @@")?;
    let mut parts = ranges.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    Some(format!("@@ -{new} +{old} @@{tail}"))
}

fn fill_revision_added_file_contents(
    repo: &git2::Repository,
    repo_path: &Path,
    from: &str,
    to: &str,
    path: &str,
    old_path: Option<&str>,
    patch: String,
) -> String {
    if patch_has_hunk(&patch) {
        return patch;
    }
    let before_path = old_path.unwrap_or(path);
    let before = revision_blob(repo, repo_path, from, before_path);
    let after = revision_blob(repo, repo_path, to, path);
    if before.is_some() {
        return patch;
    }
    let Some(new_bytes) = after else {
        return patch;
    };
    if !is_text_bytes(&new_bytes) {
        return patch;
    }
    synthesize_added_text_patch(path, &new_bytes, &patch)
}

fn revision_blob(
    repo: &git2::Repository,
    repo_path: &Path,
    rev: &str,
    path: &str,
) -> Option<Vec<u8>> {
    if rev == UNCOMMITTED_COMMIT_ID {
        return read_worktree(repo_path, path);
    }
    blob_at(repo, &format!("{rev}:{path}"))
}

fn revision_bytes_pair(
    repo_path: &Path,
    from: &str,
    to: &str,
    path: &str,
    old_path: Option<&str>,
    status: &str,
) -> CoreResult<FileBytesPair> {
    let repo = open_repo(repo_path)?;
    let status_letter = status
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('M');
    let want_before = status_letter != 'A';
    let want_after = status_letter != 'D';
    let before_path = old_path.unwrap_or(path);
    let mut pair = FileBytesPair::default();
    if want_before {
        pair.before = revision_blob(&repo, repo_path, from, before_path);
    }
    if want_after {
        pair.after = revision_blob(&repo, repo_path, to, path);
    }
    if pair.before.is_none() && pair.after.is_none() {
        return Err(CoreError::process_failed(
            "Could not load file contents for preview",
        ));
    }
    for side in [&pair.before, &pair.after].into_iter().flatten() {
        if side.len() > MAX_FILE_PREVIEW_BYTES {
            return Err(CoreError::new(
                crate::error::ErrorCode::Internal,
                format!("File is too large to preview ({} bytes)", side.len()),
            ));
        }
    }
    Ok(pair)
}

fn tree_to_index<'a>(
    repo: &'a git2::Repository,
    tree: Option<&git2::Tree<'a>>,
    path: &str,
    old_path: Option<&str>,
) -> CoreResult<git2::Diff<'a>> {
    let mut opts = path_opts(path, old_path);
    repo.diff_tree_to_index(tree, None, Some(&mut opts))
        .map_err(map_git2)
}

fn tree_to_workdir<'a>(
    repo: &'a git2::Repository,
    tree: &git2::Tree<'a>,
    path: &str,
    old_path: Option<&str>,
) -> CoreResult<git2::Diff<'a>> {
    let mut opts = path_opts(path, old_path);
    opts.include_untracked(true).show_untracked_content(true);
    repo.diff_tree_to_workdir(Some(tree), Some(&mut opts))
        .map_err(map_git2)
}

fn index_to_workdir<'a>(
    repo: &'a git2::Repository,
    path: &str,
    old_path: Option<&str>,
    untracked: bool,
) -> CoreResult<git2::Diff<'a>> {
    let mut opts = path_opts(path, old_path);
    if untracked {
        opts.include_untracked(true).show_untracked_content(true);
    }
    repo.diff_index_to_workdir(None, Some(&mut opts))
        .map_err(map_git2)
}

fn path_opts(path: &str, old_path: Option<&str>) -> git2::DiffOptions {
    let mut opts = git2::DiffOptions::new();
    opts.disable_pathspec_match(true);
    opts.pathspec(path);
    if let Some(old) = old_path {
        if old != path {
            opts.pathspec(old);
        }
    }
    opts
}

fn diff_to_string(diff: &git2::Diff<'_>) -> CoreResult<String> {
    let mut out = Vec::new();
    diff.print(git2::DiffFormat::Patch, |_delta, _hunk, line| {
        let origin = line.origin();
        if origin == '+' || origin == '-' || origin == ' ' || origin == '\\' {
            out.push(origin as u8);
        }
        out.extend_from_slice(line.content());
        true
    })
    .map_err(map_git2)?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn patch_has_hunk(patch: &str) -> bool {
    patch
        .lines()
        .any(|line| line.trim_end_matches('\r').starts_with("@@"))
}

fn is_text_bytes(bytes: &[u8]) -> bool {
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}

/// When libgit2 omits a hunk for a newly added text file (empty files, or a
/// path-filtered diff that returned only headers), build a patch from the blob
/// so the UI can show the file contents.
fn fill_added_file_contents(
    repo: &git2::Repository,
    repo_path: &Path,
    commit: &str,
    path: &str,
    old_path: Option<&str>,
    area: Option<ChangeArea>,
    patch: String,
) -> String {
    if patch_has_hunk(&patch) {
        return patch;
    }
    let Some((old_bytes, new_bytes)) =
        added_file_sides(repo, repo_path, commit, path, old_path, area)
    else {
        return patch;
    };
    if old_bytes.is_some() {
        return patch;
    }
    let Some(new_bytes) = new_bytes else {
        return patch;
    };
    if !is_text_bytes(&new_bytes) {
        return patch;
    }
    synthesize_added_text_patch(path, &new_bytes, &patch)
}

fn added_file_sides(
    repo: &git2::Repository,
    repo_path: &Path,
    commit: &str,
    path: &str,
    old_path: Option<&str>,
    area: Option<ChangeArea>,
) -> Option<(Option<Vec<u8>>, Option<Vec<u8>>)> {
    let before_path = old_path.unwrap_or(path);
    if commit == UNCOMMITTED_COMMIT_ID {
        let before = match area {
            Some(ChangeArea::Untracked) => None,
            Some(ChangeArea::Unstaged) => blob_at(repo, &format!(":{before_path}"))
                .or_else(|| blob_at(repo, &format!("HEAD:{before_path}"))),
            Some(ChangeArea::Staged) | None => blob_at(repo, &format!("HEAD:{before_path}")),
        };
        let after = match area {
            Some(ChangeArea::Staged) => {
                blob_at(repo, &format!(":{path}")).or_else(|| read_worktree(repo_path, path))
            }
            Some(ChangeArea::Unstaged) | Some(ChangeArea::Untracked) | None => {
                read_worktree(repo_path, path)
            }
        };
        return Some((before, after));
    }

    let commit_obj = repo.revparse_single(commit).ok()?.peel_to_commit().ok()?;
    let before = commit_obj
        .parent(0)
        .ok()
        .and_then(|parent| blob_at(repo, &format!("{}:{before_path}", parent.id())));
    let after = blob_at(repo, &format!("{}:{path}", commit_obj.id()));
    Some((before, after))
}

fn synthesize_added_text_patch(path: &str, bytes: &[u8], existing: &str) -> String {
    let mut out = if existing.trim().is_empty() {
        format!("diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n")
    } else {
        let mut patch = existing.to_string();
        if !patch.ends_with('\n') {
            patch.push('\n');
        }
        patch
    };
    append_added_hunk(&mut out, bytes);
    out
}

fn append_added_hunk(out: &mut String, bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    if text.is_empty() {
        out.push_str("@@ -0,0 +0,0 @@\n");
        return;
    }
    let ends_with_newline = text.ends_with('\n');
    let body = if ends_with_newline {
        &text[..text.len() - 1]
    } else {
        text.as_ref()
    };
    let lines: Vec<&str> = body.split('\n').collect();
    let count = lines.len();
    if count == 1 {
        out.push_str("@@ -0,0 +1 @@\n");
    } else {
        out.push_str(&format!("@@ -0,0 +1,{count} @@\n"));
    }
    for line in lines {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    if !ends_with_newline {
        out.push_str("\\ No newline at end of file\n");
    }
}

fn deltas_to_changes(diff: &git2::Diff<'_>, area: Option<ChangeArea>) -> Vec<CommitFileChange> {
    let mut files = Vec::new();
    for delta in diff.deltas() {
        let status = delta_letter(delta.status());
        let new_path = delta
            .new_file()
            .path()
            .map(|path| path.to_string_lossy().into_owned())
            .filter(|path| !path.is_empty());
        let old_path = delta
            .old_file()
            .path()
            .map(|path| path.to_string_lossy().into_owned());
        let path = new_path.or_else(|| old_path.clone()).unwrap_or_default();
        if path.is_empty() {
            continue;
        }
        let old = if matches!(delta.status(), git2::Delta::Renamed | git2::Delta::Copied) {
            old_path
        } else {
            None
        };
        files.push(change(&path, &status, old, area));
    }
    files
}

fn delta_letter(status: git2::Delta) -> String {
    match status {
        git2::Delta::Added => "A",
        git2::Delta::Deleted => "D",
        git2::Delta::Modified => "M",
        git2::Delta::Renamed => "R",
        git2::Delta::Copied => "C",
        git2::Delta::Typechange => "T",
        git2::Delta::Untracked => "?",
        git2::Delta::Conflicted => "U",
        _ => "M",
    }
    .to_string()
}

fn validate_path_arg(path: &str) -> CoreResult<()> {
    if path.is_empty() || path.contains('\0') || path.starts_with('-') {
        return Err(CoreError::new(
            crate::error::ErrorCode::Internal,
            "Invalid path",
        ));
    }
    Ok(())
}

const MAX_FILE_PREVIEW_BYTES: usize = 25 * 1024 * 1024;

/// Before/after file bytes for image (or other binary) previews.
#[derive(Debug, Clone, Default)]
pub struct FileBytesPair {
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

/// Load before and/or after bytes for `path` at `commit`.
pub async fn get_commit_file_bytes_pair(
    repo_path: &Path,
    commit: &str,
    path: &str,
    old_path: Option<&str>,
    area: Option<ChangeArea>,
    status: &str,
) -> CoreResult<FileBytesPair> {
    if !repo_path.exists() {
        return Err(CoreError::path_not_found(repo_path.display()));
    }
    validate_path_arg(path)?;
    if let Some(old) = old_path {
        validate_path_arg(old)?;
    }
    let repo_path = repo_path.to_path_buf();
    let commit = commit.to_string();
    let path = path.to_string();
    let old_path = old_path.map(str::to_string);
    let status = status.to_string();
    blocking(move || {
        bytes_pair(
            &repo_path,
            &commit,
            &path,
            old_path.as_deref(),
            area,
            &status,
        )
    })
    .await
}

fn bytes_pair(
    repo_path: &Path,
    commit: &str,
    path: &str,
    old_path: Option<&str>,
    area: Option<ChangeArea>,
    status: &str,
) -> CoreResult<FileBytesPair> {
    let repo = open_repo(repo_path)?;
    let status_letter = status
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('M');
    let want_before = status_letter != 'A' && area != Some(ChangeArea::Untracked);
    let want_after = status_letter != 'D';
    let before_path = old_path.unwrap_or(path);
    let mut pair = FileBytesPair::default();
    if commit == UNCOMMITTED_COMMIT_ID {
        if want_before {
            pair.before = uncommitted_before(&repo, before_path, area);
        }
        if want_after {
            pair.after = uncommitted_after(&repo, repo_path, path, area);
        }
    } else {
        if want_before {
            pair.before = blob_at(&repo, &format!("{commit}^:{before_path}"));
        }
        if want_after {
            pair.after = blob_at(&repo, &format!("{commit}:{path}"));
        }
    }
    if pair.before.is_none() && pair.after.is_none() {
        return Err(CoreError::process_failed(
            "Could not load file contents for preview",
        ));
    }
    for side in [&pair.before, &pair.after].into_iter().flatten() {
        if side.len() > MAX_FILE_PREVIEW_BYTES {
            return Err(CoreError::new(
                crate::error::ErrorCode::Internal,
                format!("File is too large to preview ({} bytes)", side.len()),
            ));
        }
    }
    Ok(pair)
}

fn uncommitted_before(
    repo: &git2::Repository,
    path: &str,
    area: Option<ChangeArea>,
) -> Option<Vec<u8>> {
    match area {
        Some(ChangeArea::Unstaged) => {
            blob_at(repo, &format!(":{path}")).or_else(|| blob_at(repo, &format!("HEAD:{path}")))
        }
        Some(ChangeArea::Staged) | None => blob_at(repo, &format!("HEAD:{path}")),
        Some(ChangeArea::Untracked) => None,
    }
}

fn uncommitted_after(
    repo: &git2::Repository,
    repo_path: &Path,
    path: &str,
    area: Option<ChangeArea>,
) -> Option<Vec<u8>> {
    match area {
        Some(ChangeArea::Staged) => {
            blob_at(repo, &format!(":{path}")).or_else(|| read_worktree(repo_path, path))
        }
        Some(ChangeArea::Unstaged) | Some(ChangeArea::Untracked) | None => {
            read_worktree(repo_path, path)
        }
    }
}

fn blob_at(repo: &git2::Repository, spec: &str) -> Option<Vec<u8>> {
    let object = repo.revparse_single(spec).ok()?;
    let blob = object.peel_to_blob().ok()?;
    Some(blob.content().to_vec())
}

fn read_worktree(repo_path: &Path, path: &str) -> Option<Vec<u8>> {
    let abs = crate::git::resolve_repo_path(repo_path, path).ok()?;
    std::fs::read(abs).ok()
}

#[cfg(test)]
fn parse_porcelain_v1_paths(text: &str) -> Vec<CommitFileChange> {
    let mut files = Vec::new();
    for line in text.lines() {
        if line.len() < 4 {
            continue;
        }
        let x = line.as_bytes()[0] as char;
        let y = line.as_bytes()[1] as char;
        let rest = line[3..].trim();
        if rest.is_empty() {
            continue;
        }
        let (path, old_path) = if let Some((old, new)) = rest.split_once(" -> ") {
            (
                unquote_porcelain_path(new),
                Some(unquote_porcelain_path(old)),
            )
        } else {
            (unquote_porcelain_path(rest), None)
        };
        if path.ends_with('/') || path.ends_with('\\') {
            continue;
        }
        if x == '?' && y == '?' {
            files.push(change(&path, "?", None, Some(ChangeArea::Untracked)));
            continue;
        }
        if x != ' ' && x != '?' {
            files.push(CommitFileChange {
                status: status_letter(x, old_path.is_some()),
                path: path.clone(),
                old_path: old_path.clone(),
                area: Some(ChangeArea::Staged),
            });
        }
        if y != ' ' && y != '?' {
            files.push(CommitFileChange {
                status: status_letter(y, old_path.is_some()),
                path,
                old_path,
                area: Some(ChangeArea::Unstaged),
            });
        }
    }
    files
}

#[cfg(test)]
fn unquote_porcelain_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
fn status_letter(ch: char, is_rename_line: bool) -> String {
    if is_rename_line && (ch == 'R' || ch == 'C') {
        return ch.to_string();
    }
    match ch {
        'A' | 'M' | 'D' | 'R' | 'C' | 'T' | 'U' => ch.to_string(),
        _ => "M".to_string(),
    }
}

#[cfg(test)]
fn parse_name_status(text: &str) -> Vec<CommitFileChange> {
    let mut files = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let status_raw = parts.next().unwrap_or("").trim();
        if status_raw.is_empty() {
            continue;
        }
        let status_letter = status_raw
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_else(|| status_raw.to_string());
        if status_letter == "R" || status_letter == "C" {
            let old_path = parts.next().unwrap_or("").to_string();
            let new_path = parts.next().unwrap_or("").to_string();
            if new_path.is_empty() {
                continue;
            }
            files.push(CommitFileChange {
                status: status_raw.to_string(),
                path: new_path,
                old_path: if old_path.is_empty() {
                    None
                } else {
                    Some(old_path)
                },
                area: None,
            });
        } else {
            let path = parts.next().unwrap_or("").to_string();
            if path.is_empty() {
                continue;
            }
            files.push(CommitFileChange {
                status: status_letter,
                path,
                old_path: None,
                area: None,
            });
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil;
    use tempfile::tempdir;

    #[test]
    fn parse_modified_and_rename() {
        let text = "M\tsrc/a.rs\nA\tnew.txt\nR100\told.txt\tnewname.txt\n";
        let files = parse_name_status(text);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].status, "M");
        assert_eq!(files[0].path, "src/a.rs");
        assert_eq!(files[1].status, "A");
        assert_eq!(files[2].status, "R100");
        assert_eq!(files[2].old_path.as_deref(), Some("old.txt"));
        assert_eq!(files[2].path, "newname.txt");
    }

    #[test]
    fn porcelain_skips_directory_only_entries() {
        let text = " M tracked.txt\n?? empty-looking/\n?? nested/file.txt\n";
        let files = parse_porcelain_v1_paths(text);
        assert!(files.iter().all(|f| !f.path.ends_with('/')));
        assert!(files.iter().any(|f| f.path == "tracked.txt"));
        assert!(files.iter().any(|f| f.path == "nested/file.txt"));
        assert!(!files.iter().any(|f| f.path == "empty-looking/"));
    }

    #[test]
    fn porcelain_skips_quoted_directory_entries_with_spaces() {
        let text = concat!(
            "?? \"test workspace/dir1/\"\n",
            "?? \"test workspace/dir2/\"\n",
            "?? \"test workspace/a file.txt\"\n",
        );
        let files = parse_porcelain_v1_paths(text);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "test workspace/a file.txt");
        assert!(files.iter().all(|f| !f.path.ends_with('/')));
        assert!(!files.iter().any(|f| f.path.contains('"')));
    }

    #[tokio::test]
    async fn list_files_from_temp_repo() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::set_identity(&repo, "Dev", "dev@example.com");
        testutil::commit_file(&repo, "a.txt", "one\n", "first");
        std::fs::write(repo_path.join("a.txt"), "two\n").unwrap();
        std::fs::write(repo_path.join("b.txt"), "new\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        index.add_path(std::path::Path::new("b.txt")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let parent = repo.head().unwrap().peel_to_commit().unwrap();
        let sig = git2::Signature::now("Dev", "dev@example.com").unwrap();
        let oid = repo
            .commit(Some("HEAD"), &sig, &sig, "second", &tree, &[&parent])
            .unwrap();

        let files = list_commit_files(&repo_path, &oid.to_string())
            .await
            .unwrap();
        assert!(files.iter().any(|f| f.path == "a.txt" && f.status == "M"));
        assert!(files.iter().any(|f| f.path == "b.txt" && f.status == "A"));

        let diff = get_commit_file_diff(&repo_path, &oid.to_string(), "a.txt")
            .await
            .unwrap();
        assert!(diff.contains("-one") || diff.contains("-one\n"), "{diff}");
        assert!(diff.contains("+two") || diff.contains("+two\n"), "{diff}");
    }

    #[tokio::test]
    async fn new_file_commit_diff_shows_contents() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::set_identity(&repo, "Dev", "dev@example.com");
        testutil::commit_file(&repo, "a.txt", "one\n", "first");
        let oid = testutil::commit_file(&repo, "nested/new file.txt", "hello\nworld\n", "add");

        let files = list_commit_files(&repo_path, &oid.to_string())
            .await
            .unwrap();
        assert!(
            files
                .iter()
                .any(|f| f.path == "nested/new file.txt" && f.status == "A")
        );

        let diff = get_commit_file_diff(&repo_path, &oid.to_string(), "nested/new file.txt")
            .await
            .unwrap();
        assert!(diff.contains("@@"), "{diff}");
        assert!(diff.contains("+hello"), "{diff}");
        assert!(diff.contains("+world"), "{diff}");
    }

    #[tokio::test]
    async fn empty_new_file_commit_diff_has_a_hunk() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::set_identity(&repo, "Dev", "dev@example.com");
        testutil::commit_file(&repo, "a.txt", "one\n", "first");
        let oid = testutil::commit_file(&repo, "empty.txt", "", "empty");

        let diff = get_commit_file_diff(&repo_path, &oid.to_string(), "empty.txt")
            .await
            .unwrap();
        assert!(diff.contains("@@"), "{diff}");
        assert!(
            diff.contains("new file mode") || diff.contains("--- /dev/null"),
            "{diff}"
        );
    }

    #[tokio::test]
    async fn first_commit_new_file_diff_shows_contents() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::set_identity(&repo, "Dev", "dev@example.com");
        let oid = testutil::commit_file(&repo, "readme.txt", "hello\n", "first");

        let diff = get_commit_file_diff(&repo_path, &oid.to_string(), "readme.txt")
            .await
            .unwrap();
        assert!(diff.contains("+hello"), "{diff}");
        assert!(diff.contains("@@"), "{diff}");
    }

    #[tokio::test]
    async fn untracked_new_file_diff_shows_contents() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::set_identity(&repo, "Dev", "dev@example.com");
        testutil::commit_file(&repo, "a.txt", "one\n", "first");
        std::fs::write(repo_path.join("fresh.txt"), "untracked\n").unwrap();

        let diff = get_commit_file_diff_with_old_path(
            &repo_path,
            UNCOMMITTED_COMMIT_ID,
            "fresh.txt",
            None,
            Some(ChangeArea::Untracked),
        )
        .await
        .unwrap();
        assert!(diff.contains("+untracked"), "{diff}");
        assert!(diff.contains("@@"), "{diff}");
    }

    #[tokio::test]
    async fn revision_diff_between_two_commits() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::set_identity(&repo, "Dev", "dev@example.com");
        let first = testutil::commit_file(&repo, "a.txt", "one\n", "first");
        let second = testutil::commit_file(&repo, "a.txt", "two\n", "second");
        testutil::commit_file(&repo, "b.txt", "new\n", "third");

        let files = list_revision_files(&repo_path, &first.to_string(), &second.to_string())
            .await
            .unwrap();
        assert!(files.iter().any(|f| f.path == "a.txt" && f.status == "M"));
        assert!(!files.iter().any(|f| f.path == "b.txt"));

        let diff = get_revision_file_diff(
            &repo_path,
            &first.to_string(),
            &second.to_string(),
            "a.txt",
            None,
        )
        .await
        .unwrap();
        assert!(diff.contains("-one"), "{diff}");
        assert!(diff.contains("+two"), "{diff}");
    }

    #[tokio::test]
    async fn revision_diff_commit_to_worktree_includes_untracked() {
        let dir = tempdir().unwrap();
        let repo_path = dir.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        let repo = testutil::init_repo(&repo_path);
        testutil::set_identity(&repo, "Dev", "dev@example.com");
        let first = testutil::commit_file(&repo, "a.txt", "one\n", "first");
        std::fs::write(repo_path.join("a.txt"), "dirty\n").unwrap();
        std::fs::write(repo_path.join("fresh.txt"), "untracked\n").unwrap();

        let files = list_revision_files(&repo_path, &first.to_string(), UNCOMMITTED_COMMIT_ID)
            .await
            .unwrap();
        assert!(files.iter().any(|f| f.path == "a.txt" && f.status == "M"));
        assert!(
            files
                .iter()
                .any(|f| f.path == "fresh.txt" && (f.status == "?" || f.status == "A"))
        );

        let diff = get_revision_file_diff(
            &repo_path,
            &first.to_string(),
            UNCOMMITTED_COMMIT_ID,
            "a.txt",
            None,
        )
        .await
        .unwrap();
        assert!(diff.contains("-one"), "{diff}");
        assert!(diff.contains("+dirty"), "{diff}");
    }
}
