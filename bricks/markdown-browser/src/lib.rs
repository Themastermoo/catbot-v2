//! Read-only Markdown vault browser (`markdown.browse/v1`).
//!
//! Every operation reads current files from disk and validates paths through [`safe_path`],
//! enforcing `REQ-MDB-019`: only files inside the vault root may be accessed. Memory-vault to
//! Codex cross-navigation is an explicit, bank-aware step that checks the registered Codex root.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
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

/// Pinned identity of a registered vault root directory (`M2`, `M3`).
///
/// Recorded when a vault is registered and re-checked before every read so replacing the
/// registered directory with a symlink or a different directory is refused immediately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedRoot {
    pub original_path: PathBuf,
    pub canonical_path: PathBuf,
    #[cfg(unix)]
    pub dev: u64,
    #[cfg(unix)]
    pub ino: u64,
}

fn is_symlink_or_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        meta.file_type().is_symlink()
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(any(unix, windows)))]
    {
        meta.file_type().is_symlink()
    }
}

impl PinnedRoot {
    /// Captures the identity of an existing real (non-symlink/non-reparse) directory.
    pub fn capture(root: &Path) -> Result<Self, BrowseError> {
        let meta = root
            .symlink_metadata()
            .map_err(|_| BrowseError::NotFound(root.display().to_string()))?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(BrowseError::Refused(format!(
                "vault root is a symlink or not a directory: {}",
                root.display()
            )));
        }
        let canon = root
            .canonicalize()
            .map_err(|_| BrowseError::NotFound(root.display().to_string()))?;
        let canon_meta = canon
            .symlink_metadata()
            .map_err(|_| BrowseError::NotFound(canon.display().to_string()))?;
        if is_symlink_or_reparse(&canon_meta) || !canon_meta.is_dir() {
            return Err(BrowseError::Refused(format!(
                "vault root canonical target is not a real directory: {}",
                canon.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != canon_meta.dev() || meta.ino() != canon_meta.ino() {
                return Err(BrowseError::Refused(format!(
                    "vault root identity mismatch at {}",
                    root.display()
                )));
            }
            Ok(Self {
                original_path: root.to_path_buf(),
                canonical_path: canon,
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {
                original_path: root.to_path_buf(),
                canonical_path: canon,
            })
        }
    }

    /// Re-verifies that the vault root is still the exact same non-symlink directory (`M2`, `M3`).
    pub fn verify(&self) -> Result<&Path, BrowseError> {
        let meta = self
            .original_path
            .symlink_metadata()
            .map_err(|_| BrowseError::Refused("vault root is no longer available".into()))?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(BrowseError::Refused(
                "vault root was replaced by a symlink or non-directory".into(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != self.dev || meta.ino() != self.ino {
                return Err(BrowseError::Refused(
                    "vault root identity changed since registration".into(),
                ));
            }
        }
        let canon = self
            .original_path
            .canonicalize()
            .map_err(|_| BrowseError::Refused("vault root could not be resolved".into()))?;
        if canon != self.canonical_path {
            return Err(BrowseError::Refused(
                "vault root canonical path changed since registration".into(),
            ));
        }
        Ok(&self.canonical_path)
    }
}

/// The single path-safety check used by every function in this brick (`REQ-MDB-019`, `M2`).
///
/// Strictly requires the canonicalized target to stay inside `root` and refuses a symlinked `root`,
/// `..`, absolute paths, backslashes, and ANY symlink/junction leading outside `root`.
pub fn safe_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if !is_safe_rel_syntax(rel) {
        return None;
    }
    let root_meta = root.symlink_metadata().ok()?;
    if is_symlink_or_reparse(&root_meta) || !root_meta.is_dir() {
        return None;
    }
    let canon_root = root.canonicalize().ok()?;
    let canon_target = canon_root.join(rel).canonicalize().ok()?;
    canon_target.starts_with(&canon_root).then_some(canon_target)
}

/// Verifies that `<memory_root>/Codex` resolves to the exact registered `codex_root` directory,
/// returning `codex_root`'s canonical path (`M2`).
pub fn verified_codex_link_target(memory_root: &Path, registered_codex: &Path) -> Option<PathBuf> {
    let mem_pinned = PinnedRoot::capture(memory_root).ok()?;
    let codex_pinned = PinnedRoot::capture(registered_codex).ok()?;
    verified_codex_link_target_pinned(&mem_pinned, &codex_pinned)
}

/// Pinned-root variant of [`verified_codex_link_target`] (`M2`).
pub fn verified_codex_link_target_pinned(
    memory_root: &PinnedRoot,
    registered_codex: &PinnedRoot,
) -> Option<PathBuf> {
    let canon_mem = memory_root.verify().ok()?;
    let canon_codex = registered_codex.verify().ok()?;
    let link = canon_mem.join(CODEX_LINK);
    let canon_link = link.canonicalize().ok()?;
    (canon_link == canon_codex).then(|| canon_codex.to_path_buf())
}

/// Explicit, bank-aware resolution for `Codex/<inner>` from the memory vault (`M2`, `REQ-MDB-010`).
/// Succeeds ONLY when `registered_codex` is provided, `<memory_root>/Codex` resolves to that exact
/// registered Codex root, and `<inner>` passes `safe_path(registered_codex, inner)`.
pub fn safe_memory_codex_path(
    memory_root: &Path,
    registered_codex: Option<&Path>,
    rel: &str,
) -> Option<(PathBuf, String)> {
    let reg = registered_codex?;
    let inner = rel.strip_prefix("Codex/")?;
    let canon_codex = verified_codex_link_target(memory_root, reg)?;
    let target = safe_path(&canon_codex, inner)?;
    Some((target, inner.to_string()))
}

/// Pinned-root variant of [`safe_memory_codex_path`] (`M2`).
pub fn safe_memory_codex_path_pinned(
    memory_root: &PinnedRoot,
    registered_codex: Option<&PinnedRoot>,
    rel: &str,
) -> Option<(PathBuf, String)> {
    let reg = registered_codex?;
    let inner = rel.strip_prefix("Codex/")?;
    let canon_codex = verified_codex_link_target_pinned(memory_root, reg)?;
    let target = safe_path(&canon_codex, inner)?;
    Some((target, inner.to_string()))
}

fn safe_path_checked(root: &Path, rel: &str) -> Result<PathBuf, BrowseError> {
    if !is_safe_rel_syntax(rel) {
        return Err(BrowseError::Refused(format!("invalid path '{rel}'")));
    }
    if let Some(p) = safe_path(root, rel) {
        return Ok(p);
    }
    // Distinguish an existing symlink/entry escaping the vault from a missing file.
    if let Ok(canon_root) = root.canonicalize() {
        let raw = canon_root.join(rel);
        if raw.symlink_metadata().is_ok() {
            return Err(BrowseError::Refused(format!(
                "path '{rel}' leads outside the vault"
            )));
        }
        let mut cur = canon_root;
        for comp in Path::new(rel).components() {
            cur.push(comp);
            if let Ok(meta) = cur.symlink_metadata()
                && meta.file_type().is_symlink()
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

/// Bounded reader that refuses oversized `declared_len` BEFORE issuing any `read()` call and
/// caps total bytes read to `max_bytes + 1` even if the file grows while open (`S6`).
pub fn read_bounded_from_reader<R: Read>(
    reader: R,
    declared_len: u64,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, BrowseError> {
    if declared_len > max_bytes {
        return Err(BrowseError::Refused(format!("file exceeds size limit: '{label}'")));
    }
    let mut buf = Vec::with_capacity(declared_len.min(max_bytes) as usize);
    reader.take(max_bytes + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(BrowseError::Refused(format!("file exceeds size limit: '{label}'")));
    }
    Ok(buf)
}

fn open_readonly_nonblock_nofollow(path: &Path) -> Result<std::fs::File, BrowseError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|e| {
                if e.raw_os_error() == Some(libc::ELOOP) {
                    BrowseError::Refused(format!("refusing symlink at {}", path.display()))
                } else {
                    BrowseError::Io(e)
                }
            })
    }
    #[cfg(not(unix))]
    {
        let meta = path.symlink_metadata()?;
        if is_symlink_or_reparse(&meta) {
            return Err(BrowseError::Refused(format!("refusing symlink at {}", path.display())));
        }
        std::fs::File::open(path).map_err(BrowseError::Io)
    }
}

/// Opens `path` non-blocking with no-follow, verifies the opened handle is a regular file
/// contained inside `pinned_root` (re-verifying `pinned_root` identity before and after open,
/// and verifying the opened descriptor's kernel-resolved path via `/proc/self/fd/<fd>` on Linux
/// or `fcntl(F_GETPATH)` on macOS), checks `fstat` size before reading, and performs a bounded
/// read (`M2`, `M3`, `S6`).
fn read_bounded_regular_file_under(
    pinned_root: &PinnedRoot,
    path: &Path,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, BrowseError> {
    let canon_root = pinned_root.verify()?;
    let f = open_readonly_nonblock_nofollow(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(BrowseError::Refused(format!("not a regular file: '{label}'")));
    }
    // Enforce containment on the OPENED file handle, not metadata alone (`M2`).
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let fd_link = format!("/proc/self/fd/{}", f.as_raw_fd());
        let opened_real = std::fs::read_link(&fd_link).map_err(|_| {
            BrowseError::Refused(format!("could not verify opened handle path: '{label}'"))
        })?;
        if !opened_real.starts_with(canon_root) {
            return Err(BrowseError::Refused(format!(
                "opened file escaped pinned vault root: '{label}'"
            )));
        }
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::{CStr, OsStr};
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStrExt;
        let mut buf = [0u8; libc::PATH_MAX as usize];
        let rc = unsafe {
            libc::fcntl(
                f.as_raw_fd(),
                libc::F_GETPATH,
                buf.as_mut_ptr() as *mut libc::c_char,
            )
        };
        if rc < 0 {
            return Err(BrowseError::Refused(format!(
                "could not verify opened handle path: '{label}'"
            )));
        }
        let cstr = CStr::from_bytes_until_nul(&buf).map_err(|_| {
            BrowseError::Refused(format!("could not verify opened handle path: '{label}'"))
        })?;
        let opened_real = PathBuf::from(OsStr::from_bytes(cstr.to_bytes()));
        if !opened_real.starts_with(canon_root) {
            return Err(BrowseError::Refused(format!(
                "opened file escaped pinned vault root: '{label}'"
            )));
        }
    }
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    {
        use std::os::unix::fs::MetadataExt;
        let check_canon = path
            .canonicalize()
            .map_err(|_| BrowseError::Refused(format!("path disappeared during open: '{label}'")))?;
        if !check_canon.starts_with(canon_root) {
            return Err(BrowseError::Refused(format!(
                "opened file escaped pinned vault root: '{label}'"
            )));
        }
        let path_meta = std::fs::metadata(&check_canon)?;
        if path_meta.dev() != meta.dev() || path_meta.ino() != meta.ino() {
            return Err(BrowseError::Refused(format!(
                "opened file changed during open: '{label}'"
            )));
        }
    }
    #[cfg(not(unix))]
    {
        let check_canon = path
            .canonicalize()
            .map_err(|_| BrowseError::Refused(format!("path disappeared during open: '{label}'")))?;
        if !check_canon.starts_with(canon_root) {
            return Err(BrowseError::Refused(format!(
                "opened file escaped pinned vault root: '{label}'"
            )));
        }
    }
    // Re-verify the pinned root after opening to catch concurrent root replacement (`M2`, `M3`).
    pinned_root.verify()?;
    read_bounded_from_reader(f, meta.len(), max_bytes, label)
}

/// Lists every non-hidden folder and `.md` note in `root`.
/// Folders come first, then notes, each sorted by name (`REQ-MDB-003`).
/// Skips hidden entries (`.obsidian`, `.git`, `.trash`, etc.) and symlinks.
pub fn tree(root: &Path) -> Result<Vec<Entry>, BrowseError> {
    let pinned = PinnedRoot::capture(root)?;
    tree_pinned(&pinned)
}

/// Pinned-root variant of [`tree`] (`M2`, `M3`).
pub fn tree_pinned(pinned_root: &PinnedRoot) -> Result<Vec<Entry>, BrowseError> {
    let canon = pinned_root.verify()?;
    let mut out = Vec::new();
    walk_tree(canon, canon, "", &mut out)?;
    pinned_root.verify()?;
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
    /// Exact relative paths for O(1) exact-case matching (`S7`).
    note_exact: HashSet<String>,
    /// Lowercase normalized relative path (with `.md`) -> list of exact relative paths (`S7`).
    note_by_path_ci: HashMap<String, Vec<String>>,
    /// Exact file stem -> list of exact relative paths (`S7`).
    note_by_stem_exact: HashMap<String, Vec<String>>,
    /// Lowercase file stem (without `.md`) -> list of exact relative paths (`S7`).
    note_by_stem_ci: HashMap<String, Vec<String>>,
    /// Exact image relative paths.
    image_exact: HashSet<String>,
    /// Lowercase relative path -> list of exact relative paths for image files.
    image_by_path_ci: HashMap<String, Vec<String>>,
    /// Lowercase file name -> list of exact relative paths for image files.
    image_by_name_ci: HashMap<String, Vec<String>>,
}

impl VaultFiles {
    fn scan(root: &Path) -> io::Result<Self> {
        let mut notes = Vec::new();
        let mut note_exact = HashSet::new();
        let mut note_by_path_ci: HashMap<String, Vec<String>> = HashMap::new();
        let mut note_by_stem_exact: HashMap<String, Vec<String>> = HashMap::new();
        let mut note_by_stem_ci: HashMap<String, Vec<String>> = HashMap::new();
        let mut image_exact = HashSet::new();
        let mut image_by_path_ci: HashMap<String, Vec<String>> = HashMap::new();
        let mut image_by_name_ci: HashMap<String, Vec<String>> = HashMap::new();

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
                        let stem = strip_md_ext(name);
                        note_exact.insert(rel.clone());
                        note_by_path_ci
                            .entry(rel.to_ascii_lowercase())
                            .or_default()
                            .push(rel.clone());
                        note_by_stem_exact
                            .entry(stem.to_string())
                            .or_default()
                            .push(rel.clone());
                        note_by_stem_ci
                            .entry(stem.to_ascii_lowercase())
                            .or_default()
                            .push(rel.clone());
                        notes.push(rel);
                    } else if image_media_type(name).is_some() {
                        image_exact.insert(rel.clone());
                        image_by_path_ci
                            .entry(rel.to_ascii_lowercase())
                            .or_default()
                            .push(rel.clone());
                        image_by_name_ci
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
            note_exact,
            note_by_path_ci,
            note_by_stem_exact,
            note_by_stem_ci,
            image_exact,
            image_by_path_ci,
            image_by_name_ci,
        })
    }

    /// Exact-case match first, then unique case-insensitive match; ambiguous stays `None` (`S7`).
    fn lookup_path(&self, candidate: &str) -> Option<String> {
        if self.note_exact.contains(candidate) {
            return Some(candidate.to_string());
        }
        let ci = self.note_by_path_ci.get(&candidate.to_ascii_lowercase())?;
        if ci.len() == 1 {
            Some(ci[0].clone())
        } else {
            None
        }
    }

    fn resolve_note_in_vault(&self, from: &str, raw_target: &str) -> Option<String> {
        let clean = strip_wikilink_target(raw_target)?;
        let with_ext = ensure_md_ext(&clean);
        let parent = from.rsplit_once('/').map(|(p, _)| p);

        // Exact-case matches always take precedence over case-insensitive fallbacks (`S7`):
        // 1. Exact path from vault root (exact-case).
        if self.note_exact.contains(&with_ext) {
            return Some(with_ext);
        }
        // 2. Relative to `from`'s parent folder (exact-case).
        if let Some(p) = parent {
            let rel_cand = format!("{p}/{with_ext}");
            if self.note_exact.contains(&rel_cand) {
                return Some(rel_cand);
            }
        }
        // 3. Unique exact-case note name (stem) when target has no `/`.
        if !clean.contains('/') {
            let stem = strip_md_ext(&clean);
            if let Some(exact) = self.note_by_stem_exact.get(stem) {
                return (exact.len() == 1).then(|| exact[0].clone());
            }
        }

        // Case-insensitive fallbacks (unique match only; ambiguous stays `None`):
        // 4. Path from vault root (unique case-insensitive).
        if clean.contains('/')
            && let Some(ci) = self.note_by_path_ci.get(&with_ext.to_ascii_lowercase())
        {
            return (ci.len() == 1).then(|| ci[0].clone());
        }
        // 5. Relative to `from`'s parent folder (unique case-insensitive, explicit relative path).
        if clean.contains('/')
            && let Some(p) = parent
        {
            let rel_cand = format!("{p}/{with_ext}");
            if let Some(ci) = self.note_by_path_ci.get(&rel_cand.to_ascii_lowercase()) {
                return (ci.len() == 1).then(|| ci[0].clone());
            }
        }
        // 6. Unique case-insensitive note name (stem) across the vault when target has no `/`.
        if !clean.contains('/') {
            let stem = strip_md_ext(&clean);
            if let Some(ci) = self.note_by_stem_ci.get(&stem.to_ascii_lowercase()) {
                return (ci.len() == 1).then(|| ci[0].clone());
            }
        }

        None
    }

    fn lookup_image(&self, candidate: &str) -> Option<String> {
        if self.image_exact.contains(candidate) {
            return Some(candidate.to_string());
        }
        let ci = self.image_by_path_ci.get(&candidate.to_ascii_lowercase())?;
        (ci.len() == 1).then(|| ci[0].clone())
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

        if let Some(hit) = self.lookup_image(&trimmed) {
            return Some(hit);
        }
        if let Some((parent, _)) = from.rsplit_once('/') {
            let rel_cand = format!("{parent}/{trimmed}");
            if let Some(hit) = self.lookup_image(&rel_cand) {
                return Some(hit);
            }
        }
        if !trimmed.contains('/')
            && let Some(candidates) = self.image_by_name_ci.get(&trimmed.to_ascii_lowercase())
            && candidates.len() == 1
        {
            return Some(candidates[0].clone());
        }
        None
    }
}

fn strip_md_ext(name: &str) -> &str {
    if name.len() >= 3 && name[name.len() - 3..].eq_ignore_ascii_case(".md") {
        &name[..name.len() - 3]
    } else {
        name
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
pub fn resolve(root: &Path, from: &str, target: &str) -> Option<String> {
    resolve_with_codex(root, from, target, None)
}

/// Bank-aware wikilink resolution: when `registered_codex` is `Some(codex_root)` (the memory
/// vault), `Codex/...` targets resolve inside `codex_root` ONLY when `<root>/Codex` resolves to
/// that exact registered Codex root (`M2`, `REQ-MDB-010`).
pub fn resolve_with_codex(
    root: &Path,
    from: &str,
    target: &str,
    registered_codex: Option<&Path>,
) -> Option<String> {
    let clean = strip_wikilink_target(target)?;

    if let Some(rest) = clean.strip_prefix("Codex/")
        && let Some(reg) = registered_codex
        && let Some(canon_codex) = verified_codex_link_target(root, reg)
    {
        let inner = resolve(&canon_codex, "", rest)?;
        return Some(format!("{CODEX_LINK}/{inner}"));
    }

    let index = VaultFiles::scan(root).ok()?;
    let hit = index.resolve_note_in_vault(from, &clean)?;
    safe_path(root, &hit).filter(|p| p.is_file()).map(|_| hit)
}

/// Reads a note from `root` with parsed frontmatter properties, resolved links, resolved images,
/// and backlinks from the same vault.
pub fn note(root: &Path, rel: &str) -> Result<Note, BrowseError> {
    note_with_codex(root, rel, None)
}

/// Bank-aware note reader: pass `registered_codex = Some(codex_root)` ONLY when reading from the
/// memory vault so `[[Codex/...]]` links resolve to the registered Codex (`M2`).
pub fn note_with_codex(
    root: &Path,
    rel: &str,
    registered_codex: Option<&Path>,
) -> Result<Note, BrowseError> {
    let pinned = PinnedRoot::capture(root)?;
    let pinned_codex = registered_codex.and_then(|c| PinnedRoot::capture(c).ok());
    note_pinned(&pinned, rel, pinned_codex.as_ref())
}

/// Pinned-root variant of [`note_with_codex`] (`M2`, `M3`).
pub fn note_pinned(
    pinned_root: &PinnedRoot,
    rel: &str,
    registered_codex: Option<&PinnedRoot>,
) -> Result<Note, BrowseError> {
    let root = pinned_root.verify()?;
    if !is_safe_rel_syntax(rel) || !is_markdown_name(rel) {
        return Err(BrowseError::Refused(format!("invalid note path '{rel}'")));
    }
    let canon_file = safe_path_checked(root, rel)?;
    if !canon_file
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_markdown_name)
    {
        return Err(BrowseError::Refused(format!(
            "resolved target is not a markdown note: '{rel}'"
        )));
    }
    let bytes = read_bounded_regular_file_under(pinned_root, &canon_file, MAX_NOTE_BYTES, rel)?;
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    let (properties, text) = split_frontmatter(&raw);

    let index = VaultFiles::scan(root)?;
    let canon_rel = index.lookup_path(rel).unwrap_or_else(|| rel.to_string());

    let verified_codex =
        registered_codex.and_then(|reg| verified_codex_link_target_pinned(pinned_root, reg));

    // Extract outgoing links and embedded images from the note body.
    let extracted = extract_links_and_images(&text);

    let mut seen_links = HashSet::new();
    let mut links = Vec::new();
    for raw_link in extracted.wikilinks {
        let target = raw_link.split('|').next().unwrap_or(&raw_link).trim().to_string();
        if target.is_empty() || !seen_links.insert(target.clone()) {
            continue;
        }
        let resolved = resolve_with_index(root, &index, &canon_rel, &target, verified_codex.as_deref());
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
            .filter(|p| {
                safe_path(root, p).is_some_and(|f| {
                    f.is_file()
                        && f.file_name()
                            .and_then(|n| n.to_str())
                            .and_then(image_media_type)
                            .is_some()
                })
            });
        images.push(Link { target, resolved });
    }

    // Single pass over the vault to compute backlinks, checking metadata size before bounded read (`S6`).
    let mut backlinks = Vec::new();
    for other_rel in &index.notes {
        if other_rel == &canon_rel {
            continue;
        }
        let Some(other_path) = safe_path(root, other_rel) else {
            continue;
        };
        let Ok(other_bytes) =
            read_bounded_regular_file_under(pinned_root, &other_path, MAX_NOTE_BYTES, other_rel)
        else {
            continue;
        };
        let content = String::from_utf8_lossy(&other_bytes);
        if !content.contains("[[") {
            continue;
        }
        let (_, other_body) = split_frontmatter(&content);
        let other_links = extract_links_and_images(&other_body).wikilinks;
        let points_here = other_links.iter().any(|l| {
            index
                .resolve_note_in_vault(other_rel, l)
                .is_some_and(|r| r == canon_rel)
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
    verified_codex: Option<&Path>,
) -> Option<String> {
    let clean = strip_wikilink_target(target)?;
    if let Some(rest) = clean.strip_prefix("Codex/")
        && let Some(codex_dir) = verified_codex
    {
        let inner = resolve(codex_dir, "", rest)?;
        return Some(format!("{CODEX_LINK}/{inner}"));
    }
    index
        .resolve_note_in_vault(from, &clean)
        .filter(|p| safe_path(root, p).is_some_and(|f| f.is_file()))
}

/// Reads an in-vault picture file (`png`, `jpg`, `jpeg`, `gif`, `webp`, `svg` only).
/// Enforces the picture allowlist on BOTH the requested path and the resolved canonical target,
/// verifies opened-handle containment under the pinned root, and performs a bounded read (`M2`, `S6`).
pub fn file(root: &Path, rel: &str) -> Result<(Vec<u8>, &'static str), BrowseError> {
    let pinned = PinnedRoot::capture(root)?;
    file_pinned(&pinned, rel)
}

/// Pinned-root variant of [`file`] (`M2`, `M3`).
pub fn file_pinned(pinned_root: &PinnedRoot, rel: &str) -> Result<(Vec<u8>, &'static str), BrowseError> {
    let root = pinned_root.verify()?;
    if !is_safe_rel_syntax(rel) {
        return Err(BrowseError::Refused(format!("invalid file path '{rel}'")));
    }
    let _req_mime = image_media_type(rel)
        .ok_or_else(|| BrowseError::Refused(format!("file type not allowed: '{rel}'")))?;
    let canon = safe_path_checked(root, rel)?;
    let target_name = canon
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| BrowseError::Refused(format!("invalid file target: '{rel}'")))?;
    let media_type = image_media_type(target_name)
        .ok_or_else(|| BrowseError::Refused(format!("resolved file type not allowed: '{rel}'")))?;
    let bytes = read_bounded_regular_file_under(pinned_root, &canon, MAX_IMAGE_BYTES, rel)?;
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
        assert!(!entries.iter().any(|e| e.path.contains(".obsidian") || e.path.contains(".git") || e.path.contains(".trash") || e.path.contains(".catbot-codex-starter")));

        let top: Vec<&Entry> = entries.iter().filter(|e| !e.path.contains('/')).collect();
        let first_note_pos = top.iter().position(|e| !e.is_folder).unwrap();
        assert!(top[..first_note_pos].iter().all(|e| e.is_folder));
        assert!(top[first_note_pos..].iter().all(|e| !e.is_folder));
        let top_notes: Vec<&str> = top[first_note_pos..].iter().map(|e| e.path.as_str()).collect();
        assert_eq!(top_notes, vec!["00 Home.md", "AGENTS.md"]);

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

    /// S7 regression: exact-case match wins, unique case-insensitive match resolves, ambiguous stays None.
    #[test]
    fn s7_resolution_prefers_exact_case_and_keeps_ambiguous_unresolved() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("a/Plan.md"), "# Upper\n").unwrap();
        std::fs::write(root.join("b/plan.md"), "# Lower\n").unwrap();
        std::fs::write(root.join("a/Unique.md"), "# Unique\n").unwrap();

        // Exact-case stem matches uniquely.
        assert_eq!(resolve(root, "a/Unique.md", "Plan"), Some("a/Plan.md".into()));
        assert_eq!(resolve(root, "a/Unique.md", "plan"), Some("b/plan.md".into()));
        // Case-insensitive lookup with two matches (`PLAN`) is ambiguous -> None.
        assert_eq!(resolve(root, "a/Unique.md", "PLAN"), None);
        // Case-insensitive lookup with one match (`unique`) resolves.
        assert_eq!(resolve(root, "a/Plan.md", "unique"), Some("a/Unique.md".into()));

        // Two notes with identical exact stem in different folders are ambiguous from outside -> None.
        std::fs::write(root.join("b/Unique.md"), "# Duplicate\n").unwrap();
        assert_eq!(resolve(root, "Top.md", "Unique"), None);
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

    /// Spec section 7 row 18 (`REQ-MDB-010`) + M2 regression: `Codex/` links work ONLY via explicit
    /// registered Codex check; a rogue `Codex` symlink inside any vault is refused by `safe_path`.
    #[cfg(unix)]
    #[test]
    fn m2_safe_path_refuses_rogue_codex_link_and_allows_verified_memory_codex_link() {
        let tmp = tempfile::tempdir().unwrap();
        let codex = tmp.path().join("VaultCodex");
        let memory = tmp.path().join("memory");
        let rogue_outside = tmp.path().join("outside_secret");
        codex_starter::prepare(&codex).unwrap();
        std::fs::create_dir_all(&memory).unwrap();
        std::fs::create_dir_all(&rogue_outside).unwrap();
        std::fs::write(rogue_outside.join("Leak.md"), "# Leak\n").unwrap();

        // A rogue `Codex` dir link inside the Codex vault itself pointing elsewhere must be refused!
        std::os::unix::fs::symlink(&rogue_outside, codex.join("Codex")).unwrap();
        assert!(safe_path(&codex, "Codex/Leak.md").is_none());
        assert!(matches!(note(&codex, "Codex/Leak.md"), Err(BrowseError::Refused(_))));

        // In memory vault, a `Codex` link pointing to the WRONG place (not registered_codex) is refused!
        std::os::unix::fs::symlink(&rogue_outside, memory.join("Codex")).unwrap();
        assert!(safe_memory_codex_path(&memory, Some(&codex), "Codex/Leak.md").is_none());
        assert_eq!(resolve_with_codex(&memory, "Home.md", "Codex/Leak", Some(&codex)), None);

        // Replacing with the real registered Codex link allows explicit cross-navigation.
        std::fs::remove_file(memory.join("Codex")).unwrap();
        std::os::unix::fs::symlink(&codex, memory.join("Codex")).unwrap();
        std::fs::write(memory.join("Home.md"), "See [[Codex/00 Home|Home]].\n").unwrap();

        assert!(safe_memory_codex_path(&memory, Some(&codex), "Codex/00 Home.md").is_some());
        assert_eq!(
            resolve_with_codex(&memory, "Home.md", "Codex/00 Home", Some(&codex)),
            Some("Codex/00 Home.md".into())
        );
        let mem_note = note_with_codex(&memory, "Home.md", Some(&codex)).unwrap();
        assert_eq!(mem_note.links[0].resolved.as_deref(), Some("Codex/00 Home.md"));
        // Without a registered Codex (e.g. CATBOT_CODEX=off), Codex links do NOT resolve.
        assert!(safe_memory_codex_path(&memory, None, "Codex/00 Home.md").is_none());
    }

    /// Spec section 7 row 20 (`REQ-MDB-011`, `019`) + M2 regression: refuses escapes, non-images,
    /// AND a `.png` symlink pointing to an in-vault `.db` file!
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
        {
            std::os::unix::fs::symlink(outside.join("secret.md"), vault.join("escape.md")).unwrap();
            std::os::unix::fs::symlink(outside.join("secret.png"), vault.join("escape.png")).unwrap();
            // M2: in-vault `.png` symlink pointing to an in-vault `.db` must be refused!
            std::os::unix::fs::symlink(vault.join("catbot_v2.db"), vault.join("disguised.png")).unwrap();
        }

        assert!(safe_path(&vault, "../outside/secret.md").is_none());
        assert!(safe_path(&vault, "/etc/passwd").is_none());
        #[cfg(unix)]
        {
            assert!(safe_path(&vault, "escape.md").is_none());
            assert!(safe_path(&vault, "escape.png").is_none());
            assert!(matches!(note(&vault, "escape.md"), Err(BrowseError::Refused(_))));
            assert!(matches!(file(&vault, "escape.png"), Err(BrowseError::Refused(_))));
            assert!(
                matches!(file(&vault, "disguised.png"), Err(BrowseError::Refused(_))),
                "a .png symlink to an in-vault .db must be refused"
            );
        }

        assert!(matches!(note(&vault, "../outside/secret.md"), Err(BrowseError::Refused(_))));
        assert!(matches!(note(&vault, "/etc/passwd"), Err(BrowseError::Refused(_))));
        assert!(matches!(file(&vault, "catbot_v2.db"), Err(BrowseError::Refused(_))));

        let (bytes, mime) = file(&vault, "pic.png").unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, b"\x89PNG\r\n\x1a\n");
    }

    /// S6 strengthened regression: verifies oversized files are rejected BEFORE reading any bytes
    /// (counting reader observes 0 reads), and growing readers stop at `max_bytes + 1`.
    #[test]
    fn s6_bounded_read_rejects_oversized_note_and_skips_in_backlinks() {
        struct CountingReader {
            remaining: usize,
            reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
            bytes_read: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        }
        impl std::io::Read for CountingReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let n = buf.len().min(self.remaining);
                for b in &mut buf[..n] {
                    *b = b'a';
                }
                self.remaining -= n;
                self.bytes_read.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
                Ok(n)
            }
        }

        // 1. Metadata exceeds limit -> 0 read() calls, 0 bytes read!
        let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bytes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let r = CountingReader {
            remaining: (MAX_NOTE_BYTES as usize) * 10,
            reads: reads.clone(),
            bytes_read: bytes.clone(),
        };
        assert!(matches!(
            read_bounded_from_reader(r, MAX_NOTE_BYTES + 1, MAX_NOTE_BYTES, "huge.md"),
            Err(BrowseError::Refused(_))
        ));
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0, "must not read oversized file");
        assert_eq!(bytes.load(std::sync::atomic::Ordering::SeqCst), 0, "must read 0 bytes");

        // 2. Metadata under limit, file grows while reading -> stops at max_bytes + 1 (not 10x!).
        let reads2 = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bytes2 = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let r2 = CountingReader {
            remaining: 100_000,
            reads: reads2.clone(),
            bytes_read: bytes2.clone(),
        };
        assert!(matches!(
            read_bounded_from_reader(r2, 100, 1024, "growing.md"),
            Err(BrowseError::Refused(_))
        ));
        assert!(
            bytes2.load(std::sync::atomic::Ordering::SeqCst) <= 1025,
            "bounded read must stop at max_bytes + 1, read {}",
            bytes2.load(std::sync::atomic::Ordering::SeqCst)
        );

        // 3. On-disk sparse oversized note is refused and skipped in backlinks.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("Target.md"), "# Target\n").unwrap();
        let big = root.join("Huge.md");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(MAX_NOTE_BYTES + 1024).unwrap();

        assert!(matches!(note(root, "Huge.md"), Err(BrowseError::Refused(_))));
        let target = note(root, "Target.md").unwrap();
        assert!(target.backlinks.is_empty());
    }

    /// M2 Round-2 regression: PinnedRoot refuses a registered root that is later replaced by a
    /// symlink OR by a new directory (different inode), and `read_bounded_regular_file_under`
    /// enforces opened-handle containment.
    #[cfg(unix)]
    #[test]
    fn m2_r2_pinned_root_refuses_swapped_root_symlink_and_different_inode() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("VaultCodex");
        let other = tmp.path().join("other_bot_ws");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(root.join("Ok.md"), "# Ok\n").unwrap();
        std::fs::write(other.join("Secret.md"), "# Secret\n").unwrap();

        let pinned = PinnedRoot::capture(&root).unwrap();
        assert!(note_pinned(&pinned, "Ok.md", None).is_ok());

        // Replace root with a symlink to `other` -> refused!
        std::fs::remove_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&other, &root).unwrap();
        assert!(matches!(note_pinned(&pinned, "Secret.md", None), Err(BrowseError::Refused(_))));
        assert!(matches!(tree_pinned(&pinned), Err(BrowseError::Refused(_))));

        // Replace symlink with a brand new real directory (new inode) -> still refused!
        std::fs::remove_file(&root).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("Impostor.md"), "# Impostor\n").unwrap();
        assert!(matches!(note_pinned(&pinned, "Impostor.md", None), Err(BrowseError::Refused(_))));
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

    /// Round-3 Item 3 regression: a FIFO `.md` inside a vault must be refused promptly without hanging.
    #[cfg(unix)]
    #[test]
    fn r3_3_fifo_note_does_not_hang() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        std::fs::create_dir_all(&root).unwrap();
        let fifo = root.join("pipe.md");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(status.success(), "mkfifo failed");

        let (tx, rx) = std::sync::mpsc::channel();
        let root_clone = root.clone();
        std::thread::spawn(move || {
            let res = note(&root_clone, "pipe.md");
            let _ = tx.send(res);
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("markdown_browser::note hung on FIFO (missing O_NONBLOCK)");
        assert!(matches!(got, Err(BrowseError::Refused(_))));
    }
}
