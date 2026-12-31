//! Prompt assembly and sanitizing for AI-generated commit messages.

use crate::git::ChangeArea;

/// Soft cap for the combined staged diff sent to the model.
pub const MAX_DIFF_CHARS: usize = 80_000;
/// Soft cap for a single file diff.
pub const MAX_FILE_DIFF_CHARS: usize = 20_000;

/// One staged path and its unified diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFileDiff {
    pub status: String,
    pub path: String,
    pub old_path: Option<String>,
    pub diff: String,
}

/// Inputs used to build a commit-message prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitMessagePromptInput {
    pub amend: bool,
    pub brief: bool,
    pub head_message: Option<String>,
    pub files: Vec<StagedFileDiff>,
}

/// Build the user prompt for commit-message generation.
pub fn build_commit_message_prompt(input: &CommitMessagePromptInput) -> String {
    let mut out = String::from(
        "Write a Git commit message for the staged changes below.\n\
         Return only the commit message text.\n\
         Rules:\n\
         - First line: concise subject in imperative mood, no trailing period, ideally 72 characters or fewer.\n",
    );
    if input.brief {
        out.push_str(
            "- Return only that subject line. Do not include a body or extra description.\n",
        );
    } else {
        out.push_str("- Optional blank line, then a body explaining why the change was made.\n");
    }
    out.push_str(
        "- Do not wrap the message in markdown fences.\n\
         - Do not add a preamble, labels, or commentary.\n\n",
    );

    if input.amend {
        out.push_str("This is an amend of the latest commit. Revise the message so it covers the amended result.\n");
        if let Some(head) = input
            .head_message
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str("Current HEAD message:\n");
            out.push_str(head);
            out.push_str("\n\n");
        }
    }

    if input.files.is_empty() {
        out.push_str("No staged file diffs were provided.\n");
        return out;
    }

    out.push_str("Staged files:\n");
    for file in &input.files {
        match file.old_path.as_deref() {
            Some(old) if old != file.path => {
                out.push_str(&format!(
                    "- {} {} (from {})\n",
                    file.status, file.path, old
                ));
            }
            _ => out.push_str(&format!("- {} {}\n", file.status, file.path)),
        }
    }
    out.push('\n');

    let (diffs, truncated) = collect_truncated_diffs(&input.files);
    if truncated {
        out.push_str(
            "Some diffs were truncated because they were too large. Infer the intent from the remaining content.\n\n",
        );
    }
    out.push_str("Staged diffs:\n");
    out.push_str(&diffs);
    out
}

fn collect_truncated_diffs(files: &[StagedFileDiff]) -> (String, bool) {
    let mut combined = String::new();
    let mut truncated = false;
    for file in files {
        if combined.len() >= MAX_DIFF_CHARS {
            truncated = true;
            break;
        }
        let header = format!("--- {} ---\n", file.path);
        let remaining = MAX_DIFF_CHARS.saturating_sub(combined.len() + header.len());
        if remaining == 0 {
            truncated = true;
            break;
        }
        let (body, file_truncated) = truncate_diff(&file.diff, remaining.min(MAX_FILE_DIFF_CHARS));
        if file_truncated || file.diff.len() > MAX_FILE_DIFF_CHARS {
            truncated = true;
        }
        combined.push_str(&header);
        combined.push_str(&body);
        if !body.ends_with('\n') {
            combined.push('\n');
        }
        combined.push('\n');
    }
    (combined, truncated)
}

fn truncate_diff(diff: &str, max_chars: usize) -> (String, bool) {
    if diff.len() <= max_chars {
        return (diff.to_string(), false);
    }
    let mut end = max_chars;
    while end > 0 && !diff.is_char_boundary(end) {
        end -= 1;
    }
    let mut truncated = diff[..end].to_string();
    truncated.push_str("\n... [diff truncated]\n");
    (truncated, true)
}

/// Keep only the commit-message text from a model reply.
pub fn sanitize_commit_message(raw: &str) -> String {
    let mut text = raw.trim().to_string();
    if text.is_empty() {
        return text;
    }

    if let Some(stripped) = strip_markdown_fence(&text) {
        text = stripped;
    }

    for prefix in [
        "commit message:",
        "here is a commit message:",
        "here's a commit message:",
        "suggested commit message:",
    ] {
        if text.to_ascii_lowercase().starts_with(prefix) {
            text = text[prefix.len()..].trim().to_string();
            break;
        }
    }

    if let Some(stripped) = strip_markdown_fence(&text) {
        text = stripped;
    }

    text.trim().to_string()
}

/// Keep only the subject line from a sanitized commit message.
pub fn brief_commit_subject(message: &str) -> String {
    message
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string()
}

fn strip_markdown_fence(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if !trimmed.starts_with("```") {
        return None;
    }
    let mut lines = trimmed.lines();
    let first = lines.next()?;
    if !first.starts_with("```") {
        return None;
    }
    let mut body: Vec<&str> = lines.collect();
    if body.last().is_some_and(|line| line.trim() == "```") {
        body.pop();
    }
    Some(body.join("\n").trim().to_string())
}

/// True when a working-tree listing entry is a staged change.
pub fn is_staged_change(area: Option<ChangeArea>) -> bool {
    matches!(area, Some(ChangeArea::Staged))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_files() -> Vec<StagedFileDiff> {
        vec![StagedFileDiff {
            status: "M".into(),
            path: "src/lib.rs".into(),
            old_path: None,
            diff: "@@ -1 +1 @@\n-old\n+new\n".into(),
        }]
    }

    #[test]
    fn prompt_includes_staged_files_and_diffs() {
        let prompt = build_commit_message_prompt(&CommitMessagePromptInput {
            amend: false,
            brief: false,
            head_message: None,
            files: sample_files(),
        });
        assert!(prompt.contains("Staged files:"));
        assert!(prompt.contains("- M src/lib.rs"));
        assert!(prompt.contains("+new"));
        assert!(prompt.contains("body explaining why"));
        assert!(!prompt.contains("amend of the latest commit"));
        assert!(!prompt.contains("Do not include a body"));
    }

    #[test]
    fn prompt_requests_brief_subject_only() {
        let prompt = build_commit_message_prompt(&CommitMessagePromptInput {
            amend: false,
            brief: true,
            head_message: None,
            files: sample_files(),
        });
        assert!(prompt.contains("Return only that subject line"));
        assert!(prompt.contains("Do not include a body"));
        assert!(!prompt.contains("body explaining why"));
    }

    #[test]
    fn prompt_includes_amend_context() {
        let prompt = build_commit_message_prompt(&CommitMessagePromptInput {
            amend: true,
            brief: false,
            head_message: Some("Fix login timeout".into()),
            files: sample_files(),
        });
        assert!(prompt.contains("amend of the latest commit"));
        assert!(prompt.contains("Fix login timeout"));
    }

    #[test]
    fn prompt_truncates_large_diffs() {
        let huge = "x".repeat(MAX_FILE_DIFF_CHARS + 50);
        let prompt = build_commit_message_prompt(&CommitMessagePromptInput {
            amend: false,
            brief: false,
            head_message: None,
            files: vec![StagedFileDiff {
                status: "A".into(),
                path: "big.txt".into(),
                old_path: None,
                diff: huge,
            }],
        });
        assert!(prompt.contains("truncated"));
        assert!(prompt.contains("[diff truncated]"));
        assert!(prompt.len() < MAX_DIFF_CHARS + 2_000);
    }

    #[test]
    fn sanitize_strips_fences_and_preamble() {
        let raw = "Here is a commit message:\n```\nAdd staged file listing\n\nShow staged paths in the commit pane.\n```\n";
        assert_eq!(
            sanitize_commit_message(raw),
            "Add staged file listing\n\nShow staged paths in the commit pane."
        );
    }

    #[test]
    fn sanitize_keeps_plain_message() {
        assert_eq!(
            sanitize_commit_message("  Fix cache invalidation\n"),
            "Fix cache invalidation"
        );
    }

    #[test]
    fn brief_subject_keeps_first_line() {
        assert_eq!(
            brief_commit_subject("Add staged file listing\n\nShow staged paths in the commit pane."),
            "Add staged file listing"
        );
    }
}
