//! Read-only Markdown vault browser (`markdown.browse/v1`).
//!
//! Every operation reads current files from disk and validates paths through [`safe_path`],
//! enforcing `REQ-MDB-019`: only files inside the vault root (plus the single `Codex` link
//! inside the memory vault) may be accessed.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CONTRACT: &str = "markdown.browse/v1";

const MAX_NOTE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
const CODEX_LINK: &str = "Codex";

#[derive(Debug, Error)]
pub enum BrowseError {
    #[error("path refused: {0}")]
    Refused(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    pub is_folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Property {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub target: String,
    pub resolved: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    pub properties: Vec<Property>,
    pub links: Vec<Link>,
    pub images: Vec<Link>,
    pub backlinks: Vec<String>,
}

/// Checks relative path syntax before touching the filesystem: refuses empty paths, NUL bytes,
/// backslashes, leading slashes, Windows drive prefixes, `.`, and `..`.
pub fn is_safe_rel_syntax(rel: &str) -> bool {
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') || rel.starts_with('/') {
        return false;
    }
    let mut count = 0usize;
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(_) => count += 1,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) | Component::CurDir => {
                return false;
            }
        }
    }
    count > 0
}

/// The single path-safety check used by every function in this brick (`REQ-MDB-019`).
///
/// Refuses `..`, absolute paths, backslashes, and any symlink leading outside `root`, with the
/// one allowed exception of the `Codex` directory link at the top of the memory vault (while
/// still refusing any escape outside that linked Codex root).
pub fn safe_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if !is_safe_rel_syntax(rel) {
        return None;
    }
    let canon_root = root.canonicalize().ok()?;
    let candidate = canon_root.join(rel);
    let canon_target = candidate.canonicalize().ok()?;

    if canon_target.starts_with(&canon_root) {
        return Some(canon_target);
    }

    // One allowed exception: `<root>/Codex/...` following the memory vault's `Codex` link.
    let first = Path::new(rel).components().next()?;
    if matches!(first, Component::Normal(name) if name == CODEX_LINK) {
        let codex_link = canon_root.join(CODEX_LINK);
        if codex_link.symlink_metadata().is_ok()
            && let Ok(canon_codex) = codex_link.canonicalize()
            && canon_codex.is_dir()
            && canon_target.starts_with(&canon_codex)
        {
            return Some(canon_target);
        }
    }

    None
}

fn safe_path_checked(root: &Path, rel: &str) -> Result<PathBuf, BrowseError> {
    if !is_safe_rel_syntax(rel) {
        return Err(BrowseError::Refused(format!("invalid path '{rel}'")));
    }
    if let Some(p) = safe_path(root, rel) {
        return Ok(p);
    }
    // Distinguish an existing symlink/entry that escaped the vault from a missing file.
    if let Ok(canon_root) = root.canonicalize() {
        let raw = canon_root.join(rel);
        if raw.symlink_metadata().is_ok() {
            return Err(BrowseError::Refused(format!(
                "path '{rel}' leads outside the vault"
            )));
        }
        // Also check if any ancestor component along `rel` is a symlink escaping `root`.
        let mut cur = canon_root.clone();
        for comp in Path::new(rel).components() {
            cur.push(comp);
            if let Ok(meta) = cur.symlink_metadata()
                && meta.file_type().is_symlink()
                && cur.file_name().is_none_or(|n| n != CODEX_LINK)
            {
                return Err(BrowseError::Refused(format!(
                    "path '{rel}' crosses a disallowed link"
                )));
            }
        }
    }
    Err(BrowseError::NotFound(rel.to_string()))
}

fn is_markdown_name(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("md"))
}

pub fn image_media_type(path: &str) -> Option<&'static str> {
    let (_, ext) = path.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

/// Lists every non-hidden folder and `.md` note in `root`.
/// Folders come first, then notes, each sorted by name (`REQ-MDB-003`).
/// Skips hidden entries (`.obsidian`, `.git`, `.trash`, etc.) and symlinks.
pub fn tree(root: &Path) -> Result<Vec<Entry>, BrowseError> {
    if !root.is_dir() {
        return Err(BrowseError::NotFound(root.display().to_string()));
    }
    let mut out = Vec::new();
    walk_tree(root, root, "", &mut out)?;
    Ok(out)
}

fn walk_tree(
    root: &Path,
    dir: &Path,
    prefix: &str,
    out: &mut Vec<Entry>,
) -> Result<(), BrowseError> {
    let mut folders: Vec<(String, PathBuf)> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    for entry in std::fs::read_dir(dir)? {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let raw_name = entry.file_name();
        let Some(name) = raw_name.to_str() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        // Do not follow symlinks while listing the tree (keeps vault listing strictly inside root).
        if ft.is_symlink() {
            continue;
        }
        let rel = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        if safe_path(root, &rel).is_none() {
            continue;
        }
        if ft.is_dir() {
            folders.push((name.to_string(), entry.path()));
        } else if ft.is_file() && is_markdown_name(name) {
            notes.push(name.to_string());
        }
    }

    folders.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()).then_with(|| a.0.cmp(&b.0)));
    notes.sort_by(|a, b| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()).then_with(|| a.cmp(b)));

    for (name, path) in folders {
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        out.push(Entry {
            path: rel.clone(),
            is_folder: true,
        });
        walk_tree(root, &path, &rel, out)?;
    }

    for name in notes {
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        out.push(Entry {
            path: rel,
            is_folder: false,
        });
    }

    Ok(())
}

/// Pre-scanned index of one vault built in a single filesystem walk.
struct VaultFiles {
    notes: Vec<String>,
    /// Lowercase normalized relative path (with `.md`) -> exact relative path.
    note_by_path: HashMap<String, String>,
    /// Lowercase file stem (without `.md`) -> list of relative paths.
    note_by_stem: HashMap<String, Vec<String>>,
    /// Lowercase relative path -> exact relative path for image files.
    image_by_path: HashMap<String, String>,
    /// Lowercase file name -> list of relative paths for image files.
    image_by_name: HashMap<String, Vec<String>>,
}

impl VaultFiles {
    fn scan(root: &Path) -> io::Result<Self> {
        let mut notes = Vec::new();
        let mut note_by_path = HashMap::new();
        let mut note_by_stem: HashMap<String, Vec<String>> = HashMap::new();
        let mut image_by_path = HashMap::new();
        let mut image_by_name: HashMap<String, Vec<String>> = HashMap::new();

        let mut stack = vec![(root.to_path_buf(), String::new())];
        while let Some((dir, prefix)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let raw = entry.file_name();
                let Some(name) = raw.to_str() else { continue };
                if name.starts_with('.') {
                    continue;
                }
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_symlink() {
                    continue;
                }
                let rel = if prefix.is_empty() {
                    name.to_string()
                } else {
                    format!("{prefix}/{name}")
                };
                if ft.is_dir() {
                    stack.push((entry.path(), rel));
                } else if ft.is_file() {
                    if is_markdown_name(name) {
                        let lower_path = rel.to_ascii_lowercase();
                        let stem = name
                            .strip_suffix(".md")
                            .or_else(|| name.strip_suffix(".MD"))
                            .or_else(|| name.rsplit_once('.').map(|(s, _)| s))
                            .unwrap_or(name)
                            .to_ascii_lowercase();
                        note_by_path.insert(lower_path, rel.clone());
                        note_by_stem.entry(stem).or_default().push(rel.clone());
                        notes.push(rel);
                    } else if image_media_type(name).is_some() {
                        image_by_path.insert(rel.to_ascii_lowercase(), rel.clone());
                        image_by_name
                            .entry(name.to_ascii_lowercase())
                            .or_default()
                            .push(rel);
                    }
                }
            }
        }

        notes.sort();
        Ok(Self {
            notes,
            note_by_path,
            note_by_stem,
            image_by_path,
            image_by_name,
        })
    }

    fn resolve_note_in_vault(&self, from: &str, raw_target: &str) -> Option<String> {
        let clean = strip_wikilink_target(raw_target)?;
        let with_ext = ensure_md_ext(&clean);

        // 1. Exact path from vault root.
        if let Some(hit) = self.note_by_path.get(&with_ext.to_ascii_lowercase()) {
            return Some(hit.clone());
        }

        // 2. Relative to `from`'s parent folder.
        if let Some((parent, _)) = from.rsplit_once('/') {
            let rel_cand = format!("{parent}/{with_ext}");
            if let Some(hit) = self.note_by_path.get(&rel_cand.to_ascii_lowercase()) {
                return Some(hit.clone());
            }
        }

        // 3. Unique note name in the same vault (only when target has no `/`).
        if !clean.contains('/') {
            let stem = clean
                .strip_suffix(".md")
                .or_else(|| clean.strip_suffix(".MD"))
                .unwrap_or(&clean);
            let stem_lower = stem.to_ascii_lowercase();
            if let Some(candidates) = self.note_by_stem.get(&stem_lower) {
                if candidates.len() == 1 {
                    return Some(candidates[0].clone());
                }
                // If multiple match case-insensitively, check for a unique exact-case stem match.
                let exact: Vec<&String> = candidates
                    .iter()
                    .filter(|p| {
                        let base = p.rsplit('/').next().unwrap_or(p);
                        base.strip_suffix(".md")
                            .or_else(|| base.strip_suffix(".MD"))
                            .is_some_and(|s| s == stem)
                    })
                    .collect();
                if exact.len() == 1 {
                    return Some(exact[0].clone());
                }
            }
        }

        None
    }

    fn resolve_image_in_vault(&self, from: &str, raw_target: &str) -> Option<String> {
        let trimmed = raw_target.split('|').next().unwrap_or(raw_target).trim();
        let trimmed = trimmed.trim_start_matches("./").replace('\\', "/");
        if trimmed.is_empty()
            || trimmed.contains("://")
            || trimmed.starts_with("data:")
            || !is_safe_rel_syntax(&trimmed)
            || image_media_type(&trimmed).is_none()
        {
            return None;
        }

        if let Some(hit) = self.image_by_path.get(&trimmed.to_ascii_lowercase()) {
            return Some(hit.clone());
        }
        if let Some((parent, _)) = from.rsplit_once('/') {
            let rel_cand = format!("{parent}/{trimmed}");
            if let Some(hit) = self.image_by_path.get(&rel_cand.to_ascii_lowercase()) {
                return Some(hit.clone());
            }
        }
        if !trimmed.contains('/')
            && let Some(candidates) = self.image_by_name.get(&trimmed.to_ascii_lowercase())
            && candidates.len() == 1
        {
            return Some(candidates[0].clone());
        }
        None
    }
}

fn strip_wikilink_target(raw: &str) -> Option<String> {
    let without_alias = raw.split('|').next().unwrap_or(raw);
    let without_heading = without_alias.split('#').next().unwrap_or(without_alias);
    let clean = without_heading.trim().trim_start_matches("./").replace('\\', "/");
    if clean.is_empty() || !is_safe_rel_syntax(&clean) {
        return None;
    }
    Some(clean)
}

fn ensure_md_ext(path: &str) -> String {
    if is_markdown_name(path) {
        path.to_string()
    } else {
        format!("{path}.md")
    }
}

/// Resolves a `[[wikilink]]` target inside `root` (path first, then unique note name).
/// Supports `Codex/...` links crossing the memory vault's `Codex` link (`REQ-MDB-010`).
pub fn resolve(root: &Path, from: &str, target: &str) -> Option<String> {
    let clean = strip_wikilink_target(target)?;

    if let Some(rest) = clean.strip_prefix("Codex/") {
        return resolve_codex_link(root, rest);
    }

    let with_ext = ensure_md_ext(&clean);
    if safe_path(root, &with_ext).is_some_and(|p| p.is_file()) {
        return Some(with_ext);
    }
    if let Some((parent, _)) = from.rsplit_once('/') {
        let rel_cand = format!("{parent}/{with_ext}");
        if safe_path(root, &rel_cand).is_some_and(|p| p.is_file()) {
            return Some(rel_cand);
        }
    }

    let index = VaultFiles::scan(root).ok()?;
    let hit = index.resolve_note_in_vault(from, &clean)?;
    safe_path(root, &hit).filter(|p| p.is_file()).map(|_| hit)
}

fn resolve_codex_link(root: &Path, rest: &str) -> Option<String> {
    let codex_dir = safe_path(root, CODEX_LINK)?;
    if !codex_dir.is_dir() {
        return None;
    }
    let inner = resolve(&codex_dir, "", rest)?;
    let full = format!("{CODEX_LINK}/{inner}");
    safe_path(root, &full).filter(|p| p.is_file()).map(|_| full)
}

/// Reads a note from `root` with parsed frontmatter properties, resolved links, resolved images,
/// and backlinks from the same vault (reading each vault file at most once).
pub fn note(root: &Path, rel: &str) -> Result<Note, BrowseError> {
    if !is_safe_rel_syntax(rel) || !is_markdown_name(rel) {
        return Err(BrowseError::Refused(format!("invalid note path '{rel}'")));
    }
    let canon_file = safe_path_checked(root, rel)?;
    let meta = std::fs::metadata(&canon_file)?;
    if !meta.is_file() || meta.len() > MAX_NOTE_BYTES {
        return Err(BrowseError::Refused(format!("not a readable note: '{rel}'")));
    }

    let raw = String::from_utf8_lossy(&std::fs::read(&canon_file)?).into_owned();
    let (properties, text) = split_frontmatter(&raw);

    let index = VaultFiles::scan(root)?;
    let canon_rel = index
        .note_by_path
        .get(&rel.to_ascii_lowercase())
        .cloned()
        .unwrap_or_else(|| rel.to_string());
    let canon_rel_lower = canon_rel.to_ascii_lowercase();

    // Extract outgoing links and embedded images from the note body.
    let extracted = extract_links_and_images(&text);

    let mut seen_links = HashSet::new();
    let mut links = Vec::new();
    for raw_link in extracted.wikilinks {
        let target = raw_link.split('|').next().unwrap_or(&raw_link).trim().to_string();
        if target.is_empty() || !seen_links.insert(target.clone()) {
            continue;
        }
        let resolved = resolve_with_index(root, &index, &canon_rel, &target);
        links.push(Link { target, resolved });
    }

    let mut seen_images = HashSet::new();
    let mut images = Vec::new();
    for raw_img in extracted.images {
        let target = raw_img.split('|').next().unwrap_or(&raw_img).trim().to_string();
        if target.is_empty() || !seen_images.insert(target.clone()) {
            continue;
        }
        let resolved = index
            .resolve_image_in_vault(&canon_rel, &target)
            .filter(|p| safe_path(root, p).is_some_and(|f| f.is_file()));
        images.push(Link { target, resolved });
    }

    // Single pass over the vault to compute backlinks.
    let mut backlinks = Vec::new();
    for other_rel in &index.notes {
        if other_rel.to_ascii_lowercase() == canon_rel_lower {
            continue;
        }
        let Some(other_path) = safe_path(root, other_rel) else {
            continue;
        };
        let Ok(bytes) = std::fs::read(&other_path) else {
            continue;
        };
        if bytes.len() as u64 > MAX_NOTE_BYTES {
            continue;
        }
        let content = String::from_utf8_lossy(&bytes);
        if !content.contains("[[") {
            continue;
        }
        let (_, other_body) = split_frontmatter(&content);
        let other_links = extract_links_and_images(&other_body).wikilinks;
        let points_here = other_links.iter().any(|l| {
            index
                .resolve_note_in_vault(other_rel, l)
                .is_some_and(|r| r.to_ascii_lowercase() == canon_rel_lower)
        });
        if points_here {
            backlinks.push(other_rel.clone());
        }
    }
    backlinks.sort();

    Ok(Note {
        text,
        properties,
        links,
        images,
        backlinks,
    })
}

fn resolve_with_index(
    root: &Path,
    index: &VaultFiles,
    from: &str,
    target: &str,
) -> Option<String> {
    let clean = strip_wikilink_target(target)?;
    if let Some(rest) = clean.strip_prefix("Codex/") {
        return resolve_codex_link(root, rest);
    }
    index
        .resolve_note_in_vault(from, &clean)
        .filter(|p| safe_path(root, p).is_some_and(|f| f.is_file()))
}

/// Reads an in-vault picture file (`png`, `jpg`, `jpeg`, `gif`, `webp`, `svg` only).
/// Refuses non-picture files (e.g. `.db`, `.md`) and any path outside the vault (`REQ-MDB-011`, `019`).
pub fn file(root: &Path, rel: &str) -> Result<(Vec<u8>, &'static str), BrowseError> {
    if !is_safe_rel_syntax(rel) {
        return Err(BrowseError::Refused(format!("invalid file path '{rel}'")));
    }
    let media_type = image_media_type(rel)
        .ok_or_else(|| BrowseError::Refused(format!("file type not allowed: '{rel}'")))?;
    let canon = safe_path_checked(root, rel)?;
    let meta = std::fs::metadata(&canon)?;
    if !meta.is_file() || meta.len() > MAX_IMAGE_BYTES {
        return Err(BrowseError::Refused(format!("file unavailable: '{rel}'")));
    }
    let bytes = std::fs::read(&canon)?;
    Ok((bytes, media_type))
}

/// Splits optional leading YAML frontmatter into key/value properties and body text (`REQ-MDB-006`).
pub fn split_frontmatter(raw: &str) -> (Vec<Property>, String) {
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let normalized = stripped.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return (Vec::new(), normalized);
    };

    let mut end_idx = None;
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n').trim();
        if trimmed == "---" || trimmed == "..." {
            end_idx = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((front_end, body_start)) = end_idx else {
        return (Vec::new(), normalized);
    };

    let front = &rest[..front_end];
    let body = rest[body_start..].trim_start_matches('\n').to_string();
    let properties = parse_yaml_properties(front);
    (properties, body)
}

fn parse_yaml_properties(front: &str) -> Vec<Property> {
    let mut props: Vec<Property> = Vec::new();
    let mut current_list_key: Option<usize> = None;

    for line in front.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ")
            && let Some(idx) = current_list_key
        {
            let val = clean_yaml_scalar(item);
            if !val.is_empty() {
                if !props[idx].value.is_empty() {
                    props[idx].value.push_str(", ");
                }
                props[idx].value.push_str(&val);
            }
            continue;
        }
        if !line.starts_with(' ')
            && !line.starts_with('\t')
            && let Some((k, v)) = line.split_once(':')
        {
            let key = k.trim().to_string();
            if key.is_empty() {
                continue;
            }
            let raw_val = v.trim();
            if raw_val.is_empty() {
                props.push(Property {
                    key,
                    value: String::new(),
                });
                current_list_key = Some(props.len() - 1);
            } else {
                current_list_key = None;
                let value = if raw_val.starts_with('[') && raw_val.ends_with(']') {
                    raw_val[1..raw_val.len() - 1]
                        .split(',')
                        .map(clean_yaml_scalar)
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    clean_yaml_scalar(raw_val)
                };
                props.push(Property { key, value });
            }
        }
    }
    props
}

fn clean_yaml_scalar(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\''))) {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

struct Extracted {
    wikilinks: Vec<String>,
    images: Vec<String>,
}

/// Extracts `[[wikilinks]]`, `![[embedded images]]`, and `![alt](image)` while ignoring code blocks
/// and inline code spans.
fn extract_links_and_images(body: &str) -> Extracted {
    let mut wikilinks = Vec::new();
    let mut images = Vec::new();
    let mut in_fence = false;
    let mut fence_char = '`';
    let mut fence_len = 0usize;

    for line in body.lines() {
        let trimmed = line.trim_start();
        if let Some(ch) = trimmed.chars().next()
            && (ch == '`' || ch == '~')
        {
            let run = trimmed.chars().take_while(|&c| c == ch).count();
            if run >= 3 {
                if !in_fence {
                    in_fence = true;
                    fence_char = ch;
                    fence_len = run;
                    continue;
                } else if ch == fence_char && run >= fence_len && trimmed[run..].trim().is_empty() {
                    in_fence = false;
                    continue;
                }
            }
        }
        if in_fence {
            continue;
        }
        scan_inline(line, &mut wikilinks, &mut images);
    }

    Extracted { wikilinks, images }
}

fn scan_inline(line: &str, wikilinks: &mut Vec<String>, images: &mut Vec<String>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let tick_len = i - start;
            let ticks = &line[start..i];
            if let Some(end) = line[i..].find(ticks) {
                i += end + tick_len;
            }
            continue;
        }
        if bytes[i] == b'!'
            && i + 2 < bytes.len()
            && bytes[i + 1] == b'['
            && bytes[i + 2] == b'['
            && let Some(end) = line[i + 3..].find("]]")
        {
            let inner = line[i + 3..i + 3 + end].trim();
            if !inner.is_empty() && !inner.contains('[') {
                let target = inner.split('|').next().unwrap_or(inner).trim();
                if image_media_type(target).is_some() {
                    images.push(inner.to_string());
                } else {
                    wikilinks.push(inner.to_string());
                }
            }
            i += 3 + end + 2;
            continue;
        }
        if bytes[i] == b'['
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'['
            && let Some(end) = line[i + 2..].find("]]")
        {
            let inner = line[i + 2..i + 2 + end].trim();
            if !inner.is_empty() && !inner.contains('[') {
                wikilinks.push(inner.to_string());
            }
            i += 2 + end + 2;
            continue;
        }
        if bytes[i] == b'!'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'['
            && let Some(close_bracket) = line[i + 2..].find("](")
        {
            let href_start = i + 2 + close_bracket + 2;
            if let Some(close_paren) = line[href_start..].find(')') {
                let inside = line[href_start..href_start + close_paren].trim();
                let href = if inside.starts_with('<') && inside.contains('>') {
                    &inside[1..inside.find('>').unwrap()]
                } else {
                    inside.split_whitespace().next().unwrap_or("")
                };
                if !href.is_empty() {
                    images.push(href.to_string());
                }
                i = href_start + close_paren + 1;
                continue;
            }
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Spec section 7 row 15 (`REQ-MDB-003`): tree lists folders first, then notes, by name, and no `.obsidian`.
    #[test]
    fn tree_lists_folders_first_then_notes_and_skips_hidden() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("VaultCodex");
        codex_starter::prepare(&root).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join(".obsidian/workspace.md"), "hidden").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/config"), "hidden").unwrap();
        std::fs::create_dir_all(root.join(".trash")).unwrap();
        std::fs::write(root.join(".trash/old.md"), "hidden").unwrap();

        let entries = tree(&root).unwrap();
        assert!(!entries.iter().any(|e| e.path.contains(".obsidian") || e.path.contains(".git") || e.path.contains(".trash")));

        // Top-level entries: all folders come before all top-level notes (`00 Home.md`, `AGENTS.md`).
        let top: Vec<&Entry> = entries.iter().filter(|e| !e.path.contains('/')).collect();
        let first_note_pos = top.iter().position(|e| !e.is_folder).unwrap();
        assert!(top[..first_note_pos].iter().all(|e| e.is_folder));
        assert!(top[first_note_pos..].iter().all(|e| !e.is_folder));
        let top_notes: Vec<&str> = top[first_note_pos..].iter().map(|e| e.path.as_str()).collect();
        assert_eq!(top_notes, vec!["00 Home.md", "AGENTS.md"]);

        // Inside `90 Meta`, subfolder `90 Meta/Templates` comes before note `90 Meta/Meta.md`.
        let meta_children: Vec<&Entry> = entries
            .iter()
            .filter(|e| e.path.starts_with("90 Meta/") && e.path["90 Meta/".len()..].chars().all(|c| c != '/'))
            .collect();
        assert_eq!(meta_children.len(), 2);
        assert!(meta_children[0].is_folder && meta_children[0].path == "90 Meta/Templates");
        assert!(!meta_children[1].is_folder && meta_children[1].path == "90 Meta/Meta.md");
    }

    /// Spec section 7 row 16 (`REQ-MDB-006`): frontmatter returns properties apart from the text.
    #[test]
    fn note_separates_frontmatter_properties_from_body() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("Sample.md"),
            "---\ntype: project\nsummary: \"A sample note.\"\ntags: [alpha, beta]\ncreated: 2026-12-28\n---\n\n# Sample\n\nBody text.\n",
        )
        .unwrap();

        let n = note(root, "Sample.md").unwrap();
        assert_eq!(
            n.properties,
            vec![
                Property { key: "type".into(), value: "project".into() },
                Property { key: "summary".into(), value: "A sample note.".into() },
                Property { key: "tags".into(), value: "alpha, beta".into() },
                Property { key: "created".into(), value: "2026-12-28".into() },
            ]
        );
        assert!(n.text.starts_with("# Sample"));
        assert!(!n.text.contains("type: project"));
    }

    /// Spec section 7 row 17 (`REQ-MDB-007`..`009`): wikilink resolution.
    #[test]
    fn wikilinks_resolve_by_path_then_unique_name() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("VaultCodex");
        codex_starter::prepare(&root).unwrap();

        assert_eq!(
            resolve(&root, "00 Home.md", "Projects"),
            Some("20 Projects/Projects.md".into())
        );
        assert_eq!(
            resolve(&root, "00 Home.md", "20 Projects/Projects#Hub|hub"),
            Some("20 Projects/Projects.md".into())
        );
        assert_eq!(resolve(&root, "00 Home.md", "Nothing"), None);
    }

    /// Spec section 7 row 19 (`REQ-MDB-012`): backlinks list notes that link to target.
    #[test]
    fn backlinks_list_notes_linking_to_target() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("A.md"), "# Note A\n").unwrap();
        std::fs::write(root.join("B.md"), "# Note B\nSee [[A|Note A]].\n").unwrap();
        std::fs::write(root.join("C.md"), "# Note C\nUnrelated.\n").unwrap();

        let a = note(root, "A.md").unwrap();
        assert_eq!(a.backlinks, vec!["B.md".to_string()]);
    }

    /// Spec section 7 row 18 (`REQ-MDB-010`) at brick level: `[[Codex/00 Home]]` in memory vault.
    #[cfg(unix)]
    #[test]
    fn memory_vault_codex_link_resolves_and_opens_codex_note() {
        let tmp = tempfile::tempdir().unwrap();
        let codex = tmp.path().join("VaultCodex");
        let memory = tmp.path().join("memory");
        codex_starter::prepare(&codex).unwrap();
        std::fs::create_dir_all(&memory).unwrap();
        std::os::unix::fs::symlink(&codex, memory.join("Codex")).unwrap();
        std::fs::write(memory.join("Home.md"), "See [[Codex/00 Home|Home]].\n").unwrap();

        assert_eq!(
            resolve(&memory, "Home.md", "Codex/00 Home"),
            Some("Codex/00 Home.md".into())
        );
        let n = note(&memory, "Codex/00 Home.md").unwrap();
        assert!(n.text.contains("# Codex Home"));
    }

    /// Spec section 7 row 20 (`REQ-MDB-011`, `019`): refuses escapes and non-images, serves `.png`.
    #[test]
    fn safe_path_and_file_refuse_escapes_and_non_images() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("vault");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.md"), "secret").unwrap();
        std::fs::write(outside.join("secret.png"), b"\x89PNG").unwrap();
        std::fs::write(vault.join("pic.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(vault.join("catbot_v2.db"), b"SQLite format 3\0").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("secret.md"), vault.join("escape.md")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("secret.png"), vault.join("escape.png")).unwrap();

        assert!(safe_path(&vault, "../outside/secret.md").is_none());
        assert!(safe_path(&vault, "/etc/passwd").is_none());
        #[cfg(unix)]
        {
            assert!(safe_path(&vault, "escape.md").is_none());
            assert!(safe_path(&vault, "escape.png").is_none());
            assert!(matches!(note(&vault, "escape.md"), Err(BrowseError::Refused(_))));
            assert!(matches!(file(&vault, "escape.png"), Err(BrowseError::Refused(_))));
        }

        assert!(matches!(note(&vault, "../outside/secret.md"), Err(BrowseError::Refused(_))));
        assert!(matches!(note(&vault, "/etc/passwd"), Err(BrowseError::Refused(_))));
        assert!(matches!(file(&vault, "catbot_v2.db"), Err(BrowseError::Refused(_))));

        let (bytes, mime) = file(&vault, "pic.png").unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, b"\x89PNG\r\n\x1a\n");
    }

    /// Spec section 7 row 22 (`REQ-MDB-021`): tree < 1s and note with backlinks < 500ms on 1,000 notes.
    #[test]
    fn thousand_note_vault_meets_timing_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("big_vault");
        for folder_idx in 0..10 {
            let folder = root.join(format!("{folder_idx:02} Folder"));
            std::fs::create_dir_all(&folder).unwrap();
            for i in 0..100 {
                let n = folder_idx * 100 + i;
                let body = if n % 20 == 0 {
                    format!("---\ntype: note\nsummary: Note {n}\ncreated: 2026-01-01\n---\n\n# Note {n}\n\nLinks to [[Note 0]] and [[00 Folder/Note 1]].\n")
                } else {
                    format!("---\ntype: note\nsummary: Note {n}\ncreated: 2026-01-01\n---\n\n# Note {n}\n\nRegular body paragraph for note {n}.\n")
                };
                std::fs::write(folder.join(format!("Note {n}.md")), body).unwrap();
            }
        }

        let t_tree = Instant::now();
        let entries = tree(&root).unwrap();
        let tree_ms = t_tree.elapsed().as_millis();
        assert_eq!(entries.iter().filter(|e| !e.is_folder).count(), 1000);
        assert!(tree_ms < 1000, "tree of 1,000 notes took {tree_ms} ms (budget < 1000 ms)");

        let t_note = Instant::now();
        let opened = note(&root, "00 Folder/Note 0.md").unwrap();
        let note_ms = t_note.elapsed().as_millis();
        assert_eq!(opened.backlinks.len(), 49, "notes 20, 40, ..., 980 link to Note 0");
        assert!(note_ms < 500, "note + backlinks on 1,000 notes took {note_ms} ms (budget < 500 ms)");
    }
}
