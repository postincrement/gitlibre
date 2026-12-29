//! Locate a repository's identifiable icon for UI display.

use crate::error::CoreResult;
use crate::git::session::blocking;
use std::path::{Path, PathBuf};

const MAX_ICON_BYTES: u64 = 1_500_000;

/// Image bytes for a repository icon.
#[derive(Debug, Clone)]
pub struct RepoIcon {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Find and read an identifiable icon in `repo_path`, if one exists.
pub async fn find_repo_icon(repo_path: &Path) -> CoreResult<Option<RepoIcon>> {
    if !repo_path.exists() {
        return Ok(None);
    }
    let repo_path = repo_path.to_path_buf();
    blocking(move || Ok(find_repo_icon_sync(&repo_path))).await
}

fn find_repo_icon_sync(repo_path: &Path) -> Option<RepoIcon> {
    let mut candidates = Vec::new();
    collect_declared_icons(repo_path, &mut candidates);
    collect_well_known_icons(repo_path, &mut candidates);
    collect_named_icons(repo_path, &mut candidates);
    collect_known_appiconsets(repo_path, &mut candidates);

    candidates.sort_by(|a, b| a.rank.cmp(&b.rank).then(a.bytes.len().cmp(&b.bytes.len())));
    candidates.into_iter().next().map(|candidate| RepoIcon {
        mime_type: candidate.mime_type,
        bytes: candidate.bytes,
    })
}

struct Candidate {
    rank: u8,
    mime_type: String,
    bytes: Vec<u8>,
}

fn collect_declared_icons(repo_path: &Path, out: &mut Vec<Candidate>) {
    for html in [
        "index.html",
        "public/index.html",
        "src/index.html",
        "frontend/index.html",
        "frontend/public/index.html",
        "web/index.html",
        "web/public/index.html",
    ] {
        collect_html_icons(repo_path, html, out);
    }
    for manifest in [
        "manifest.json",
        "public/manifest.json",
        "src/manifest.json",
        "site.webmanifest",
        "public/site.webmanifest",
    ] {
        collect_manifest_icons(repo_path, manifest, out);
    }
    for conf in ["src-tauri/tauri.conf.json", "tauri.conf.json"] {
        collect_tauri_icons(repo_path, conf, out);
    }
}

fn collect_html_icons(repo_path: &Path, html_rel: &str, out: &mut Vec<Candidate>) {
    let html_path = repo_path.join(html_rel);
    let Ok(text) = std::fs::read_to_string(&html_path) else {
        return;
    };
    let html_dir = Path::new(html_rel)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    for href in icon_hrefs(&text) {
        if let Some(rel) = resolve_web_path(html_dir, &href) {
            push_candidate(repo_path, &rel, 0, out);
            if !rel.starts_with("public/") {
                push_candidate(repo_path, &format!("public/{rel}"), 0, out);
            }
        }
    }
}

fn collect_manifest_icons(repo_path: &Path, manifest_rel: &str, out: &mut Vec<Candidate>) {
    let Ok(text) = std::fs::read_to_string(repo_path.join(manifest_rel)) else {
        return;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let Some(icons) = value.get("icons").and_then(|v| v.as_array()) else {
        return;
    };
    let manifest_dir = Path::new(manifest_rel)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    for icon in icons {
        let Some(src) = icon.get("src").and_then(|v| v.as_str()) else {
            continue;
        };
        if let Some(rel) = resolve_web_path(manifest_dir, src) {
            push_candidate(repo_path, &rel, 1, out);
            if !rel.starts_with("public/") {
                push_candidate(repo_path, &format!("public/{rel}"), 1, out);
            }
        }
    }
}

fn collect_tauri_icons(repo_path: &Path, conf_rel: &str, out: &mut Vec<Candidate>) {
    let Ok(text) = std::fs::read_to_string(repo_path.join(conf_rel)) else {
        return;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let Some(icons) = value.pointer("/bundle/icon").and_then(|v| v.as_array()) else {
        return;
    };
    let conf_dir = Path::new(conf_rel)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    for icon in icons {
        let Some(src) = icon.as_str() else {
            continue;
        };
        if src.ends_with(".icns") || src.ends_with(".ico") {
            continue;
        }
        if let Some(rel) = resolve_web_path(conf_dir, src) {
            push_candidate(repo_path, &rel, 2, out);
        }
    }
}

fn collect_well_known_icons(repo_path: &Path, out: &mut Vec<Candidate>) {
    const PATHS: &[(&str, u8)] = &[
        ("favicon.png", 3),
        ("favicon.svg", 3),
        ("favicon.ico", 3),
        ("public/favicon.png", 3),
        ("public/favicon.svg", 3),
        ("public/favicon.ico", 3),
        ("frontend/public/favicon.png", 3),
        ("frontend/public/favicon.svg", 3),
        ("frontend/public/favicon.ico", 3),
        ("web/public/favicon.ico", 3),
        ("web/public/favicon.png", 3),
        ("apple-touch-icon.png", 4),
        ("public/apple-touch-icon.png", 4),
        ("icon.png", 5),
        ("icon.svg", 5),
        ("logo.png", 5),
        ("logo.svg", 5),
        ("public/icon.png", 5),
        ("public/logo.png", 5),
        ("src-tauri/icons/32x32.png", 6),
        ("src-tauri/icons/128x128.png", 6),
        ("src-tauri/icons/icon.png", 6),
        ("assets/icon.png", 7),
        ("assets/logo.png", 7),
        ("src/assets/icon.png", 7),
        ("src/assets/logo.png", 7),
    ];
    for (rel, rank) in PATHS {
        push_candidate(repo_path, rel, *rank, out);
    }
}

fn collect_named_icons(repo_path: &Path, out: &mut Vec<Candidate>) {
    const DIRS: &[(&str, u8)] = &[
        ("", 8),
        ("public", 8),
        ("assets", 9),
        ("src/assets", 9),
        ("resources", 9),
        ("icons", 9),
    ];
    for (dir, rank) in DIRS {
        let abs = if dir.is_empty() {
            repo_path.to_path_buf()
        } else {
            repo_path.join(dir)
        };
        let Ok(entries) = std::fs::read_dir(&abs) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !looks_like_icon_filename(name) {
                continue;
            }
            let rel = if dir.is_empty() {
                name.to_string()
            } else {
                format!("{dir}/{name}")
            };
            push_candidate(repo_path, &rel, *rank, out);
        }
    }
}

fn collect_known_appiconsets(repo_path: &Path, out: &mut Vec<Candidate>) {
    const RELS: &[&str] = &[
        "Assets.xcassets/AppIcon.appiconset",
        "ios/Runner/Assets.xcassets/AppIcon.appiconset",
        "macos/Runner/Assets.xcassets/AppIcon.appiconset",
        "flutter/ios/Runner/Assets.xcassets/AppIcon.appiconset",
    ];
    for rel in RELS {
        collect_appiconset(repo_path, &repo_path.join(rel), out);
    }
    collect_appiconsets_near_root(repo_path, repo_path, 0, out);
}

fn collect_appiconsets_near_root(
    repo_path: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<Candidate>,
) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if skip_dir_name(name) {
            continue;
        }
        if name.ends_with(".appiconset") {
            collect_appiconset(repo_path, &path, out);
        } else if name.ends_with(".xcassets") || depth < 3 {
            collect_appiconsets_near_root(repo_path, &path, depth + 1, out);
        }
    }
}

fn collect_appiconset(repo_path: &Path, dir: &Path, out: &mut Vec<Candidate>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if image_mime(name).is_none() {
            continue;
        }
        if let Ok(rel) = path.strip_prefix(repo_path) {
            push_candidate(repo_path, &rel.to_string_lossy().replace('\\', "/"), 6, out);
        }
    }
}

fn skip_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules"
                | "target"
                | "dist"
                | "build"
                | "Pods"
                | "vendor"
                | "venv"
                | "backups"
                | "images"
        )
}

fn looks_like_icon_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem_ok = lower.contains("icon") || lower.contains("logo") || lower.contains("favicon");
    stem_ok && image_mime(&lower).is_some()
}

fn push_candidate(repo_path: &Path, rel: &str, rank: u8, out: &mut Vec<Candidate>) {
    let Some(abs) = resolve_repo_file(repo_path, rel) else {
        return;
    };
    if image_mime(rel).is_none() {
        return;
    }
    let Ok(meta) = std::fs::metadata(&abs) else {
        return;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_ICON_BYTES {
        return;
    }
    let Ok(bytes) = std::fs::read(&abs) else {
        return;
    };
    let Some(mime_type) = sniff_mime(&bytes) else {
        return;
    };
    if out.iter().any(|existing| existing.bytes == bytes) {
        return;
    }
    out.push(Candidate {
        rank,
        mime_type,
        bytes,
    });
}

fn resolve_repo_file(repo_path: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.trim().trim_start_matches("./");
    if rel.is_empty() || rel.contains('\0') {
        return None;
    }
    let joined = repo_path.join(rel);
    let canon_repo = repo_path.canonicalize().ok()?;
    let canon_file = joined.canonicalize().ok()?;
    if canon_file.starts_with(&canon_repo) {
        Some(canon_file)
    } else {
        None
    }
}

fn resolve_web_path(base_dir: &Path, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty()
        || href.starts_with("data:")
        || href.starts_with("http://")
        || href.starts_with("https://")
        || href.contains('\0')
    {
        return None;
    }
    let href = href.split(['?', '#']).next().unwrap_or(href);
    let combined = if let Some(stripped) = href.strip_prefix('/') {
        PathBuf::from(stripped)
    } else {
        base_dir.join(href)
    };
    let mut parts = Vec::new();
    for component in combined.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                parts.pop()?;
            }
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn icon_hrefs(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut hrefs = Vec::new();
    let mut search_from = 0;
    while let Some(rel_at) = lower[search_from..].find("rel=") {
        let abs = search_from + rel_at;
        let window_start = abs.saturating_sub(180);
        let window_end = (abs + 220).min(html.len());
        let window = &html[window_start..window_end];
        let window_lower = window.to_ascii_lowercase();
        if window_lower.contains("rel=\"icon\"")
            || window_lower.contains("rel='icon'")
            || window_lower.contains("rel=\"shortcut icon\"")
            || window_lower.contains("rel='shortcut icon'")
            || window_lower.contains("rel=\"apple-touch-icon\"")
            || window_lower.contains("rel='apple-touch-icon'")
        {
            if let Some(href) = attr_value(window, "href") {
                hrefs.push(href);
            }
        }
        search_from = abs + 4;
    }
    hrefs
}

fn attr_value(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let key = format!("{name}=");
    let at = lower.find(&key)?;
    let rest = tag[at + key.len()..].trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let end = rest[1..].find(quote)?;
        Some(rest[1..1 + end].to_string())
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

fn image_mime(path: &str) -> Option<String> {
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    Some(
        match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            "ico" => "image/x-icon",
            _ => return None,
        }
        .to_string(),
    )
}

fn sniff_mime(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return Some("image/png".into());
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg".into());
    }
    if bytes.starts_with(b"GIF8") {
        return Some("image/gif".into());
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp".into());
    }
    if bytes.len() >= 4 && bytes[0] == 0 && bytes[1] == 0 && (bytes[2] == 1 || bytes[2] == 2) {
        return Some("image/x-icon".into());
    }
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with("<svg") || trimmed.starts_with("<?xml") || trimmed.contains("<svg") {
        return Some("image/svg+xml".into());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const MIN_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[tokio::test]
    async fn returns_none_when_no_icon_exists() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "hi\n").unwrap();
        assert!(find_repo_icon(dir.path()).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn finds_favicon_and_named_root_icon() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("favicon.png"), MIN_PNG).unwrap();
        let icon = find_repo_icon(dir.path()).await.unwrap().unwrap();
        assert_eq!(icon.mime_type, "image/png");
        assert_eq!(icon.bytes, MIN_PNG);

        let named = tempdir().unwrap();
        std::fs::write(named.path().join("GitLibre_icon.png"), MIN_PNG).unwrap();
        let icon = find_repo_icon(named.path()).await.unwrap().unwrap();
        assert_eq!(icon.bytes, MIN_PNG);
    }

    #[tokio::test]
    async fn finds_icon_declared_in_index_html() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("public")).unwrap();
        std::fs::write(dir.path().join("public/favicon.png"), MIN_PNG).unwrap();
        std::fs::write(
            dir.path().join("index.html"),
            r#"<link rel="icon" type="image/png" href="/favicon.png" />"#,
        )
        .unwrap();
        let icon = find_repo_icon(dir.path()).await.unwrap().unwrap();
        assert_eq!(icon.bytes, MIN_PNG);
    }

    #[tokio::test]
    async fn ignores_icons_outside_the_repository() {
        let dir = tempdir().unwrap();
        let outside = dir.path().join("outside.png");
        std::fs::write(&outside, MIN_PNG).unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("index.html"),
            r#"<link rel="icon" href="../outside.png" />"#,
        )
        .unwrap();
        assert!(find_repo_icon(&repo).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn finds_nested_frontend_favicon_and_appiconset() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("frontend/public")).unwrap();
        std::fs::write(dir.path().join("frontend/public/favicon.png"), MIN_PNG).unwrap();
        let icon = find_repo_icon(dir.path()).await.unwrap().unwrap();
        assert_eq!(icon.bytes, MIN_PNG);

        let ios = tempdir().unwrap();
        let set = ios.path().join("App/Assets.xcassets/AppIcon.appiconset");
        std::fs::create_dir_all(&set).unwrap();
        std::fs::write(set.join("Icon-60.png"), MIN_PNG).unwrap();
        let icon = find_repo_icon(ios.path()).await.unwrap().unwrap();
        assert_eq!(icon.bytes, MIN_PNG);

        let ico = tempdir().unwrap();
        std::fs::create_dir_all(ico.path().join("frontend/public")).unwrap();
        std::fs::write(ico.path().join("frontend/public/favicon.ico"), MIN_PNG).unwrap();
        let icon = find_repo_icon(ico.path()).await.unwrap().unwrap();
        assert_eq!(icon.mime_type, "image/png");
        assert_eq!(icon.bytes, MIN_PNG);
    }

    #[tokio::test]
    async fn finds_an_icon_in_the_gitlibre_repository() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let icon = find_repo_icon(&root).await.unwrap();
        assert!(
            icon.is_some(),
            "GitLibre should expose an identifiable icon"
        );
    }
}
