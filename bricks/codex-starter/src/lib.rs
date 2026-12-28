//! Starter Codex resolver and vault initializer (`codex.starter/v1`).
//!
//! - [`resolve`] is pure: it inspects inputs and checks directory/marker presence without writing.
//! - [`prepare`] creates missing starter folders and files inside an owned starter directory,
//!   refusing symlinks/junctions anywhere along the path and never seeding pre-existing unowned
//!   user vaults.

#[cfg(not(unix))]
use std::fs::OpenOptions;
#[cfg(not(unix))]
use std::io::Read;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const CONTRACT: &str = "codex.starter/v1";

/// Hidden ownership marker written when Catbot creates its own starter Codex (`M1`).
/// Because it starts with `.`, `markdown-browser` and `memory-index` ignore it automatically.
pub const OWNER_MARKER: &str = ".catbot-codex-starter";

/// Exact first line required inside [`OWNER_MARKER`] (`M1(a)`).
pub const OWNER_MARKER_MAGIC: &str = "catbot-v2-starter-codex:v1";

const MAX_MARKER_BYTES: u64 = 256;

/// Required starter folders (`REQ-CXS-020`).
pub const STARTER_FOLDERS: &[&str] = &[
    "01 Inbox",
    "10 People",
    "20 Projects",
    "30 Topics",
    "40 Systems",
    "50 Agents",
    "60 Decisions",
    "70 Journal",
    "80 Sources",
    "90 Meta/Templates",
    "99 Archive",
];

/// Embedded starter Markdown files (`REQ-CXS-021`..`REQ-CXS-025`).
pub const STARTER_FILES: &[(&str, &str)] = &[
    ("00 Home.md", include_str!("../starter/00 Home.md")),
    ("AGENTS.md", include_str!("../starter/AGENTS.md")),
    ("01 Inbox/Inbox.md", include_str!("../starter/01 Inbox/Inbox.md")),
    ("10 People/People.md", include_str!("../starter/10 People/People.md")),
    ("20 Projects/Projects.md", include_str!("../starter/20 Projects/Projects.md")),
    ("30 Topics/Topics.md", include_str!("../starter/30 Topics/Topics.md")),
    ("40 Systems/Systems.md", include_str!("../starter/40 Systems/Systems.md")),
    ("50 Agents/Agents.md", include_str!("../starter/50 Agents/Agents.md")),
    ("60 Decisions/Decisions.md", include_str!("../starter/60 Decisions/Decisions.md")),
    ("70 Journal/Journal.md", include_str!("../starter/70 Journal/Journal.md")),
    ("80 Sources/Sources.md", include_str!("../starter/80 Sources/Sources.md")),
    ("90 Meta/Meta.md", include_str!("../starter/90 Meta/Meta.md")),
    ("99 Archive/Archive.md", include_str!("../starter/99 Archive/Archive.md")),
    (
        "90 Meta/Templates/Template - Project.md",
        include_str!("../starter/90 Meta/Templates/Template - Project.md"),
    ),
    (
        "90 Meta/Templates/Template - Person.md",
        include_str!("../starter/90 Meta/Templates/Template - Person.md"),
    ),
    (
        "90 Meta/Templates/Template - Decision.md",
        include_str!("../starter/90 Meta/Templates/Template - Decision.md"),
    ),
    (
        "90 Meta/Templates/Template - Session.md",
        include_str!("../starter/90 Meta/Templates/Template - Session.md"),
    ),
    (
        "90 Meta/Templates/Template - Topic.md",
        include_str!("../starter/90 Meta/Templates/Template - Topic.md"),
    ),
    (
        "90 Meta/Templates/Template - Agent.md",
        include_str!("../starter/90 Meta/Templates/Template - Agent.md"),
    ),
];

/// Expected path for Catbot's own starter Codex inside `home_dir`.
pub fn expected_own_dir(home_dir: &Path) -> PathBuf {
    home_dir.join("VaultCodex")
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

fn parse_owner_marker_bytes(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let magic = lines.next()?;
    if magic != OWNER_MARKER_MAGIC {
        return None;
    }
    let owner_line = lines.next()?;
    let token = owner_line.strip_prefix("owner=")?.trim();
    if lines.next().is_some() {
        return None;
    }
    Uuid::parse_str(token).ok()?;
    Some(token.to_string())
}

#[cfg(unix)]
mod unix_fs {
    use std::ffi::CString;
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::{MAX_MARKER_BYTES, OWNER_MARKER, parse_owner_marker_bytes};

    fn cstr(p: &std::ffi::OsStr) -> io::Result<CString> {
        CString::new(p.as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"))
    }

    pub fn open_dir_nofollow(path: &Path) -> io::Result<OwnedFd> {
        let c = cstr(path.as_os_str())?;
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let fd = unsafe { libc::open(c.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    pub fn openat_dir_nofollow(parent: &OwnedFd, name: &std::ffi::OsStr) -> io::Result<OwnedFd> {
        let c = cstr(name)?;
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let fd = unsafe { libc::openat(parent.as_raw_fd(), c.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    pub fn mkdirat_nofollow(parent: &OwnedFd, name: &std::ffi::OsStr) -> io::Result<()> {
        let c = cstr(name)?;
        let rc = unsafe { libc::mkdirat(parent.as_raw_fd(), c.as_ptr(), 0o755) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn create_file_at_excl_nofollow(parent: &OwnedFd, name: &std::ffi::OsStr) -> io::Result<File> {
        let c = cstr(name)?;
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let fd = unsafe { libc::openat(parent.as_raw_fd(), c.as_ptr(), flags, 0o644 as libc::c_uint) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub fn read_owner_marker_fd(dir_fd: &OwnedFd) -> Option<String> {
        let c = CString::new(OWNER_MARKER).ok()?;
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        let fd = unsafe { libc::openat(dir_fd.as_raw_fd(), c.as_ptr(), flags) };
        if fd < 0 {
            return None;
        }
        let f = unsafe { File::from_raw_fd(fd) };
        let meta = f.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_MARKER_BYTES {
            return None;
        }
        let mut buf = Vec::with_capacity(meta.len() as usize);
        f.take(MAX_MARKER_BYTES + 1).read_to_end(&mut buf).ok()?;
        if buf.len() as u64 > MAX_MARKER_BYTES {
            return None;
        }
        parse_owner_marker_bytes(&buf)
    }
}

/// Reads and validates Catbot's starter ownership marker inside `dir`, returning the verified
/// owner UUID token if and only if `dir` is a non-symlink directory containing [`OWNER_MARKER`]
/// as a regular non-symlink file with Catbot's magic header and UUID (`M1(a)`).
pub fn read_owner_marker(dir: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        let dir_fd = unix_fs::open_dir_nofollow(dir).ok()?;
        unix_fs::read_owner_marker_fd(&dir_fd)
    }
    #[cfg(not(unix))]
    {
        let dir_meta = dir.symlink_metadata().ok()?;
        if is_symlink_or_reparse(&dir_meta) || !dir_meta.is_dir() {
            return None;
        }
        let marker = dir.join(OWNER_MARKER);
        let marker_meta = marker.symlink_metadata().ok()?;
        if is_symlink_or_reparse(&marker_meta) || !marker_meta.is_file() {
            return None;
        }
        let f = std::fs::File::open(&marker).ok()?;
        let fmeta = f.metadata().ok()?;
        if !fmeta.is_file() || fmeta.len() > MAX_MARKER_BYTES {
            return None;
        }
        let mut buf = Vec::with_capacity(fmeta.len() as usize);
        f.take(MAX_MARKER_BYTES + 1).read_to_end(&mut buf).ok()?;
        if buf.len() as u64 > MAX_MARKER_BYTES {
            return None;
        }
        parse_owner_marker_bytes(&buf)
    }
}

/// True only when `dir` is an ordinary (non-symlink/non-reparse) directory containing Catbot's
/// starter ownership marker as a regular file with valid magic + UUID content (`M1(a)`).
pub fn is_owned_starter_dir(dir: &Path) -> bool {
    read_owner_marker(dir).is_some()
}

/// True only when `dir` carries a valid ownership marker whose owner token matches `expected_id`
/// saved in Catbot's settings ledger (`M1(a)`).
pub fn is_owned_starter_dir_matching(dir: &Path, expected_id: &str) -> bool {
    !expected_id.trim().is_empty() && read_owner_marker(dir).as_deref() == Some(expected_id.trim())
}

/// Where the chosen Codex came from (`REQ-CXS-040`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexSource {
    Env,
    Saved,
    Found,
    Own,
    Off,
    None,
}

impl CodexSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Saved => "saved",
            Self::Found => "found",
            Self::Own => "own",
            Self::Off => "off",
            Self::None => "none",
        }
    }

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "env" => Some(Self::Env),
            "saved" => Some(Self::Saved),
            "found" => Some(Self::Found),
            "own" => Some(Self::Own),
            "off" => Some(Self::Off),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// Plain-English label for Settings (`REQ-CXS-040`).
    pub fn label(&self) -> &'static str {
        match self {
            Self::Own => "Catbot made this",
            Self::Found => "Found at ~/VaultCodex",
            Self::Env => "From CATBOT_CODEX",
            Self::Saved => "Chosen in Settings",
            Self::Off | Self::None => "None",
        }
    }
}

/// Previously persisted Codex choice loaded from the host's settings store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedCodex {
    pub path: PathBuf,
    pub source: CodexSource,
    /// Random owner token persisted in `ledger_settings` (`codex.starter_id`) when Catbot created
    /// its own starter folder (`M1(a)`).
    pub starter_id: Option<String>,
}

/// Inputs passed to [`resolve`]. Nothing is read from global environment inside [`resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveInputs {
    /// Raw value of `CATBOT_CODEX`, if set.
    pub env_codex: Option<String>,
    /// Saved choice from an earlier start (`codex.path` + `codex.source`).
    pub saved: Option<SavedCodex>,
    /// Candidate default user Codex folder (normally `~/VaultCodex`).
    pub default_codex_dir: Option<PathBuf>,
    /// Catbot's data directory (`home_dir`). Starter Codex lives at `<home_dir>/VaultCodex`.
    pub home_dir: PathBuf,
}

/// Pure result of [`resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexChoice {
    pub path: Option<PathBuf>,
    pub source: CodexSource,
    /// Set when a user-owned saved Codex folder no longer exists on disk (`REQ-CXS-013`).
    pub missing_saved: Option<PathBuf>,
}

/// Files created by [`prepare`] plus the verified or newly generated starter owner token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub written: Vec<PathBuf>,
    pub owner_id: Option<String>,
}

/// Port trait for brick substitution (spec §5.1, §7).
pub trait CodexStarterPort: Send + Sync {
    fn resolve(&self, inputs: &ResolveInputs) -> CodexChoice;
    fn prepare(&self, dir: &Path) -> io::Result<Report>;
    fn prepare_with_owner(&self, dir: &Path, expected_owner_id: Option<&str>) -> io::Result<Report> {
        let _ = expected_owner_id;
        self.prepare(dir)
    }
}

/// Default production brick implementation.
#[derive(Debug, Default, Clone, Copy)]
pub struct StarterCodex;

impl CodexStarterPort for StarterCodex {
    fn resolve(&self, inputs: &ResolveInputs) -> CodexChoice {
        resolve(inputs)
    }

    fn prepare(&self, dir: &Path) -> io::Result<Report> {
        prepare(dir)
    }

    fn prepare_with_owner(&self, dir: &Path, expected_owner_id: Option<&str>) -> io::Result<Report> {
        prepare_with_owner(dir, expected_owner_id)
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Resolves which Codex folder to use in fixed precedence order (`REQ-CXS-001`..`REQ-CXS-013`):
/// 1. `CATBOT_CODEX` (`off` disables Codex; any other non-empty path uses that folder)
/// 2. Saved path from an earlier start:
///    - `Own` is trusted ONLY when it matches `<home_dir>/VaultCodex` AND either does not exist
///      yet (deleted, so `REQ-CXS-012` recreates it) or carries Catbot's ownership marker.
///    - Any pre-existing unowned directory or non-matching saved path is treated as user-owned
///      and never seeded (`REQ-CXS-011`).
/// 3. `~/VaultCodex` if that folder exists
/// 4. Catbot's own starter folder at `<home_dir>/VaultCodex` (or as a user vault if an unowned
///    ordinary folder already exists there).
///
/// Pure: never creates folders or writes files.
pub fn resolve(inputs: &ResolveInputs) -> CodexChoice {
    if let Some(raw) = inputs.env_codex.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if raw.eq_ignore_ascii_case("off") {
            return CodexChoice {
                path: None,
                source: CodexSource::Off,
                missing_saved: None,
            };
        }
        return CodexChoice {
            path: Some(PathBuf::from(raw)),
            source: CodexSource::Env,
            missing_saved: None,
        };
    }

    let own_dir = expected_own_dir(&inputs.home_dir);

    if let Some(saved) = &inputs.saved {
        match saved.source {
            CodexSource::Own => {
                if !paths_match(&saved.path, &own_dir) {
                    // Saved path does not match this data dir's starter path: never seed it.
                    if saved.path.is_dir() {
                        return CodexChoice {
                            path: Some(saved.path.clone()),
                            source: CodexSource::Saved,
                            missing_saved: None,
                        };
                    }
                    return CodexChoice {
                        path: None,
                        source: CodexSource::None,
                        missing_saved: Some(saved.path.clone()),
                    };
                }
                match own_dir.symlink_metadata() {
                    // Deleted own Codex -> recreate (REQ-CXS-012).
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        return CodexChoice {
                            path: Some(own_dir),
                            source: CodexSource::Own,
                            missing_saved: None,
                        };
                    }
                    Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_dir() => {
                        let owned = match saved.starter_id.as_deref() {
                            Some(expected_id) => is_owned_starter_dir_matching(&own_dir, expected_id),
                            None => is_owned_starter_dir(&own_dir),
                        };
                        if owned {
                            return CodexChoice {
                                path: Some(own_dir),
                                source: CodexSource::Own,
                                missing_saved: None,
                            };
                        }
                        // Unowned ordinary folder at <home_dir>/VaultCodex: never seed it.
                        return CodexChoice {
                            path: Some(own_dir),
                            source: CodexSource::Saved,
                            missing_saved: None,
                        };
                    }
                    // Symlink / junction / non-directory at own_dir -> pass Own so `prepare`
                    // refuses and surfaces the error cleanly without writing through any link.
                    _ => {
                        return CodexChoice {
                            path: Some(own_dir),
                            source: CodexSource::Own,
                            missing_saved: None,
                        };
                    }
                }
            }
            CodexSource::Found | CodexSource::Saved | CodexSource::Env => {
                if saved.path.is_dir() {
                    return CodexChoice {
                        path: Some(saved.path.clone()),
                        source: saved.source,
                        missing_saved: None,
                    };
                }
                return CodexChoice {
                    path: None,
                    source: CodexSource::None,
                    missing_saved: Some(saved.path.clone()),
                };
            }
            CodexSource::Off | CodexSource::None => {}
        }
    }

    if let Some(found) = &inputs.default_codex_dir
        && found.is_dir()
    {
        return CodexChoice {
            path: Some(found.clone()),
            source: CodexSource::Found,
            missing_saved: None,
        };
    }

    // Fallback to <home_dir>/VaultCodex:
    // - If an expected-location folder already carries a valid verifying starter marker (e.g.
    //   a previous first boot created the starter then failed before saving ledger settings, `S2`),
    //   adopt it as `Own`.
    // - If an ordinary folder exists without a valid verifying marker (or with a bogus marker),
    //   treat it as a user folder and never seed it (`M1(a)`).
    if let Ok(meta) = own_dir.symlink_metadata()
        && !is_symlink_or_reparse(&meta)
        && meta.is_dir()
        && !is_owned_starter_dir(&own_dir)
    {
        return CodexChoice {
            path: Some(own_dir),
            source: CodexSource::Saved,
            missing_saved: None,
        };
    }

    CodexChoice {
        path: Some(own_dir),
        source: CodexSource::Own,
        missing_saved: None,
    }
}

#[cfg(unix)]
fn ensure_subdir_fd(root_fd: &std::os::fd::OwnedFd, rel: &str) -> io::Result<std::os::fd::OwnedFd> {
    let mut current: Option<std::os::fd::OwnedFd> = None;
    for comp in Path::new(rel).components() {
        let Component::Normal(part) = comp else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid starter subfolder '{rel}'"),
            ));
        };
        let parent = current.as_ref().unwrap_or(root_fd);
        match unix_fs::mkdirat_nofollow(parent, part) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
        let next = unix_fs::openat_dir_nofollow(parent, part).map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) || err.raw_os_error() == Some(libc::ENOTDIR) {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing to follow symlink or non-directory in starter subfolder '{rel}'"),
                )
            } else {
                err
            }
        })?;
        current = Some(next);
    }
    current.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty starter subfolder"))
}

/// Ensures `sub` under `base` exists as real directories without following any symlink/junction
/// on non-Unix platforms (`M1(b)`).
#[cfg(not(unix))]
fn ensure_real_subpath(base: &Path, canon_base: &Path, rel: &str) -> io::Result<PathBuf> {
    let mut cur = base.to_path_buf();
    for comp in Path::new(rel).components() {
        let Component::Normal(part) = comp else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid starter subfolder '{rel}'"),
            ));
        };
        cur.push(part);
        match cur.symlink_metadata() {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("refusing to follow symlink or non-directory at {}", cur.display()),
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir(&cur)?;
            }
            Err(err) => return Err(err),
        }
        let after = cur.symlink_metadata()?;
        if is_symlink_or_reparse(&after) || !after.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("starter folder became symlink or non-directory at {}", cur.display()),
            ));
        }
        let canon_cur = cur.canonicalize()?;
        if !canon_cur.starts_with(canon_base) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("starter folder escaped root at {}", cur.display()),
            ));
        }
    }
    Ok(cur)
}

/// Writes missing starter folders and files under `dir`.
pub fn prepare(dir: &Path) -> io::Result<Report> {
    prepare_with_owner(dir, None)
}

/// Writes missing starter folders and files under `dir`, verifying `expected_owner_id` against
/// [`OWNER_MARKER`] when `dir` already exists (`M1(a)`, `M1(b)`, `REQ-CXS-010`, `REQ-CXS-011`).
///
/// Safety guarantees:
/// - On Unix, creates and opens `dir`, every intermediate subfolder, the ownership marker, and
///   every starter file relative to opened directory file descriptors (`openat` / `mkdirat` with
///   `O_NOFOLLOW | O_DIRECTORY` and `O_CREAT | O_EXCL | O_NOFOLLOW`), closing parent-check TOCTOU races.
/// - Refuses symlinks, junctions, or reparse points at `dir` or any intermediate folder.
/// - Refuses a pre-existing directory that does not carry a valid [`OWNER_MARKER`] (magic + UUID,
///   matching `expected_owner_id` when supplied).
/// - Never modifies or deletes any existing file.
pub fn prepare_with_owner(dir: &Path, expected_owner_id: Option<&str>) -> io::Result<Report> {
    #[cfg(unix)]
    {
        prepare_unix(dir, expected_owner_id)
    }
    #[cfg(not(unix))]
    {
        prepare_non_unix(dir, expected_owner_id)
    }
}

#[cfg(unix)]
fn prepare_unix(dir: &Path, expected_owner_id: Option<&str>) -> io::Result<Report> {
    let parent = dir.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("starter Codex path has no parent: {}", dir.display()),
        )
    })?;
    let dir_name = dir.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("starter Codex path has no folder name: {}", dir.display()),
        )
    })?;

    if parent.symlink_metadata().is_err() {
        std::fs::create_dir_all(parent)?;
    }
    let parent_fd = unix_fs::open_dir_nofollow(parent).map_err(|err| {
        if err.raw_os_error() == Some(libc::ELOOP) || err.raw_os_error() == Some(libc::ENOTDIR) {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to create starter Codex under symlink/non-dir {}",
                    parent.display()
                ),
            )
        } else {
            err
        }
    })?;

    let (root_fd, owner_id) = match unix_fs::mkdirat_nofollow(&parent_fd, dir_name) {
        Ok(()) => {
            let root_fd = unix_fs::openat_dir_nofollow(&parent_fd, dir_name).map_err(|err| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("could not open newly created starter Codex {}: {err}", dir.display()),
                )
            })?;
            let token = expected_owner_id
                .map(str::trim)
                .filter(|s| Uuid::parse_str(s).is_ok())
                .map(str::to_string)
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let mut marker_f = unix_fs::create_file_at_excl_nofollow(
                &root_fd,
                std::ffi::OsStr::new(OWNER_MARKER),
            )?;
            marker_f.write_all(format!("{OWNER_MARKER_MAGIC}\nowner={token}\n").as_bytes())?;
            (root_fd, token)
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let root_fd = unix_fs::openat_dir_nofollow(&parent_fd, dir_name).map_err(|e| {
                if e.raw_os_error() == Some(libc::ELOOP) || e.raw_os_error() == Some(libc::ENOTDIR) {
                    io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("refusing to seed symlink or non-directory at {}", dir.display()),
                    )
                } else {
                    e
                }
            })?;
            let Some(actual) = unix_fs::read_owner_marker_fd(&root_fd) else {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("refusing to seed pre-existing unowned folder at {}", dir.display()),
                ));
            };
            if let Some(want) = expected_owner_id.map(str::trim).filter(|s| !s.is_empty())
                && actual != want
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("starter ownership token mismatch at {}", dir.display()),
                ));
            }
            (root_fd, actual)
        }
        Err(err) => return Err(err),
    };

    for folder in STARTER_FOLDERS {
        let _ = ensure_subdir_fd(&root_fd, folder)?;
    }

    let mut report = Report {
        written: Vec::new(),
        owner_id: Some(owner_id),
    };
    for &(rel, content) in STARTER_FILES {
        let p = Path::new(rel);
        let file_name = p.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, format!("invalid starter file '{rel}'"))
        })?;
        let subdir_fd = match p.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            Some(parent_rel) => Some(ensure_subdir_fd(&root_fd, &parent_rel.to_string_lossy())?),
            None => None,
        };
        let target_dir_fd = subdir_fd.as_ref().unwrap_or(&root_fd);
        match unix_fs::create_file_at_excl_nofollow(target_dir_fd, file_name) {
            Ok(mut f) => {
                f.write_all(content.as_bytes())?;
                report.written.push(PathBuf::from(rel));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(report)
}

#[cfg(not(unix))]
fn prepare_non_unix(dir: &Path, expected_owner_id: Option<&str>) -> io::Result<Report> {
    if let Some(parent) = dir.parent() {
        match parent.symlink_metadata() {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("refusing to create starter Codex under symlink/non-dir {}", parent.display()),
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir_all(parent)?;
            }
            Err(err) => return Err(err),
        }
    }

    let owner_id = match dir.symlink_metadata() {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing to seed symlink or non-directory at {}", dir.display()),
                ));
            }
            let Some(actual) = read_owner_marker(dir) else {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("refusing to seed pre-existing unowned folder at {}", dir.display()),
                ));
            };
            if let Some(want) = expected_owner_id.map(str::trim).filter(|s| !s.is_empty())
                && actual != want
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("starter ownership token mismatch at {}", dir.display()),
                ));
            }
            actual
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir(dir)?;
            let after = dir.symlink_metadata()?;
            if is_symlink_or_reparse(&after) || !after.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("starter Codex became symlink/non-dir at {}", dir.display()),
                ));
            }
            let token = expected_owner_id
                .map(str::trim)
                .filter(|s| Uuid::parse_str(s).is_ok())
                .map(str::to_string)
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let marker = dir.join(OWNER_MARKER);
            let mut f = OpenOptions::new().write(true).create_new(true).open(&marker)?;
            f.write_all(format!("{OWNER_MARKER_MAGIC}\nowner={token}\n").as_bytes())?;
            token
        }
        Err(err) => return Err(err),
    };

    let canon_root = dir.canonicalize()?;

    for folder in STARTER_FOLDERS {
        ensure_real_subpath(dir, &canon_root, folder)?;
    }

    let mut report = Report {
        written: Vec::new(),
        owner_id: Some(owner_id),
    };
    for &(rel, content) in STARTER_FILES {
        if let Some(parent_rel) = Path::new(rel).parent().filter(|p| !p.as_os_str().is_empty()) {
            let parent_str = parent_rel.to_string_lossy();
            ensure_real_subpath(dir, &canon_root, &parent_str)?;
        }
        let target = dir.join(rel);
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut f) => {
                f.write_all(content.as_bytes())?;
                report.written.push(PathBuf::from(rel));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn resolve_follows_precedence_and_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("data");
        let user_codex = tmp.path().join("user_home/VaultCodex");

        // 1. Empty home -> Own at <home>/VaultCodex, without creating it.
        let choice = resolve(&ResolveInputs {
            env_codex: None,
            saved: None,
            default_codex_dir: Some(user_codex.clone()),
            home_dir: home.clone(),
        });
        assert_eq!(choice.source, CodexSource::Own);
        assert_eq!(choice.path, Some(home.join("VaultCodex")));
        assert!(!home.join("VaultCodex").exists(), "resolve must be pure");

        // 2. Existing ~/VaultCodex -> Found.
        std::fs::create_dir_all(&user_codex).unwrap();
        let choice = resolve(&ResolveInputs {
            env_codex: None,
            saved: None,
            default_codex_dir: Some(user_codex.clone()),
            home_dir: home.clone(),
        });
        assert_eq!(choice.source, CodexSource::Found);
        assert_eq!(choice.path, Some(user_codex.clone()));

        // 3. Saved Own beats later ~/VaultCodex (REQ-CXS-007).
        let choice = resolve(&ResolveInputs {
            env_codex: None,
            saved: Some(SavedCodex {
                path: home.join("VaultCodex"),
                source: CodexSource::Own,
                starter_id: None,
            }),
            default_codex_dir: Some(user_codex.clone()),
            home_dir: home.clone(),
        });
        assert_eq!(choice.source, CodexSource::Own);
        assert_eq!(choice.path, Some(home.join("VaultCodex")));

        // 4. Saved user folder missing -> None + missing_saved (REQ-CXS-013).
        let gone = tmp.path().join("gone-codex");
        let choice = resolve(&ResolveInputs {
            env_codex: None,
            saved: Some(SavedCodex {
                path: gone.clone(),
                source: CodexSource::Saved,
                starter_id: None,
            }),
            default_codex_dir: Some(user_codex.clone()),
            home_dir: home.clone(),
        });
        assert_eq!(choice.source, CodexSource::None);
        assert_eq!(choice.path, None);
        assert_eq!(choice.missing_saved, Some(gone));

        // 5. CATBOT_CODEX overrides everything; `off` disables Codex.
        let env_dir = tmp.path().join("env-codex");
        let choice = resolve(&ResolveInputs {
            env_codex: Some(env_dir.to_string_lossy().into_owned()),
            saved: Some(SavedCodex {
                path: home.join("VaultCodex"),
                source: CodexSource::Own,
                starter_id: None,
            }),
            default_codex_dir: Some(user_codex.clone()),
            home_dir: home.clone(),
        });
        assert_eq!(choice.source, CodexSource::Env);
        assert_eq!(choice.path, Some(env_dir));

        let choice = resolve(&ResolveInputs {
            env_codex: Some("off".into()),
            saved: Some(SavedCodex {
                path: home.join("VaultCodex"),
                source: CodexSource::Own,
                starter_id: None,
            }),
            default_codex_dir: Some(user_codex),
            home_dir: home,
        });
        assert_eq!(choice.source, CodexSource::Off);
        assert_eq!(choice.path, None);
    }

    #[test]
    fn prepare_creates_all_starter_contents_once_and_preserves_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("VaultCodex");

        let t0 = Instant::now();
        let first = prepare(&dir).unwrap();
        assert!(t0.elapsed().as_millis() < 1000, "prepare should be fast");
        assert_eq!(first.written.len(), STARTER_FILES.len());
        assert!(is_owned_starter_dir(&dir));

        for folder in STARTER_FOLDERS {
            assert!(dir.join(folder).is_dir(), "missing folder {folder}");
        }
        for &(rel, _) in STARTER_FILES {
            assert!(dir.join(rel).is_file(), "missing file {rel}");
        }

        // Second prepare writes nothing.
        let second = prepare(&dir).unwrap();
        assert!(second.written.is_empty());

        // User edits survive another prepare.
        let home_file = dir.join("00 Home.md");
        std::fs::write(&home_file, "my custom home").unwrap();
        let third = prepare(&dir).unwrap();
        assert!(third.written.is_empty());
        assert_eq!(std::fs::read_to_string(&home_file).unwrap(), "my custom home");
    }

    /// M1 regression: linked root, linked intermediate dir, pre-existing unowned dir, and mismatched saved Own path.
    #[test]
    fn m1_refuses_symlinks_unowned_folders_and_mismatched_saved_own_path() {
        let tmp = tempfile::tempdir().unwrap();

        // (a) Pre-existing ordinary folder without ownership marker is never seeded.
        let unowned = tmp.path().join("data_a/VaultCodex");
        std::fs::create_dir_all(&unowned).unwrap();
        std::fs::write(unowned.join("UserNote.md"), "# Mine\n").unwrap();
        let choice = resolve(&ResolveInputs {
            env_codex: None,
            saved: None,
            default_codex_dir: None,
            home_dir: tmp.path().join("data_a"),
        });
        assert_eq!(choice.source, CodexSource::Saved, "pre-existing unowned folder must not be Own");
        assert!(prepare(&unowned).is_err(), "prepare must refuse pre-existing unowned folder");
        assert!(!unowned.join("00 Home.md").exists());

        // (b) Saved Own whose path no longer matches <home_dir>/VaultCodex is treated as Saved, never Own.
        let elsewhere = tmp.path().join("other_vault");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let choice = resolve(&ResolveInputs {
            env_codex: None,
            saved: Some(SavedCodex {
                path: elsewhere.clone(),
                source: CodexSource::Own,
                starter_id: None,
            }),
            default_codex_dir: None,
            home_dir: tmp.path().join("data_b"),
        });
        assert_eq!(choice.source, CodexSource::Saved);
        assert_eq!(choice.path, Some(elsewhere));

        #[cfg(unix)]
        {
            // (c) Linked root: <data>/VaultCodex is a symlink to another vault -> refused, 0 files written.
            let victim = tmp.path().join("victim_root");
            std::fs::create_dir_all(&victim).unwrap();
            let data_c = tmp.path().join("data_c");
            std::fs::create_dir_all(&data_c).unwrap();
            let linked_root = data_c.join("VaultCodex");
            std::os::unix::fs::symlink(&victim, &linked_root).unwrap();
            assert!(prepare(&linked_root).is_err(), "prepare must refuse symlink root");
            assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 0);

            // (d) Linked intermediate folder inside an owned starter Codex -> refused, 0 files written.
            let owned = tmp.path().join("data_d/VaultCodex");
            std::fs::create_dir_all(owned.join("90 Meta")).unwrap();
            let tok = Uuid::new_v4().to_string();
            std::fs::write(owned.join(OWNER_MARKER), format!("{OWNER_MARKER_MAGIC}\nowner={tok}\n")).unwrap();
            let victim_sub = tmp.path().join("victim_templates");
            std::fs::create_dir_all(&victim_sub).unwrap();
            std::os::unix::fs::symlink(&victim_sub, owned.join("90 Meta/Templates")).unwrap();
            assert!(prepare(&owned).is_err(), "prepare must refuse linked intermediate dir");
            assert_eq!(std::fs::read_dir(&victim_sub).unwrap().count(), 0);
        }
    }

    #[test]
    fn starter_files_have_valid_frontmatter_and_stay_under_50kb() {
        let mut total_bytes = 0usize;
        for &(rel, content) in STARTER_FILES {
            total_bytes += content.len();
            let rest = content
                .strip_prefix("---\n")
                .unwrap_or_else(|| panic!("{rel} missing YAML frontmatter start"));
            let (front, _body) = rest
                .split_once("\n---")
                .unwrap_or_else(|| panic!("{rel} missing YAML frontmatter close"));
            for key in ["type:", "summary:", "created:"] {
                assert!(
                    front.lines().any(|l| l.starts_with(key) && !l[key.len()..].trim().is_empty()),
                    "{rel} missing required frontmatter key {key}"
                );
            }
        }
        assert!(
            total_bytes < 50 * 1024,
            "starter files must stay under 50 KB, got {total_bytes} bytes"
        );
    }

    /// Spec section 7 row 9 (`REQ-CXS-014`): grep starter files for home paths, host names and real names.
    #[test]
    fn starter_files_contain_no_personal_data() {
        let mut forbidden: Vec<String> = vec![
            "/home/".into(),
            "/users/".into(),
            "c:\\users\\".into(),
            "c:/users/".into(),
            "desktop-".into(),
            "asd-ste100".into(),
        ];

        for env_key in ["HOME", "USER", "USERNAME", "HOSTNAME", "COMPUTERNAME"] {
            if let Ok(val) = std::env::var(env_key) {
                let v = val.trim().to_string();
                if v.len() >= 3 {
                    forbidden.push(v);
                }
            }
        }
        if let Ok(host) = std::fs::read_to_string("/etc/hostname") {
            let h = host.trim().to_string();
            if h.len() >= 3 {
                forbidden.push(h);
            }
        }

        for &(rel, content) in STARTER_FILES {
            let lower = content.to_ascii_lowercase();
            for needle in &forbidden {
                let needle_lower = needle.to_ascii_lowercase();
                let hit = if needle_lower.len() <= 4 && needle_lower.chars().all(|c| c.is_ascii_alphanumeric()) {
                    lower
                        .split(|c: char| !c.is_ascii_alphanumeric())
                        .any(|w| w == needle_lower)
                } else {
                    lower.contains(&needle_lower)
                };
                assert!(
                    !hit,
                    "personal data leak: starter file '{rel}' matched forbidden token '{needle}'"
                );
            }
        }
    }

    #[test]
    fn windows_data_folder_path_logic_uses_data_dir_not_versions_dir() {
        let local_app_data = PathBuf::from("C:/Users/example/AppData/Local/CatbotV2");
        let choice = resolve(&ResolveInputs {
            env_codex: None,
            saved: None,
            default_codex_dir: None,
            home_dir: local_app_data.clone(),
        });
        assert_eq!(choice.source, CodexSource::Own);
        assert_eq!(choice.path, Some(local_app_data.join("VaultCodex")));
        assert!(
            !choice
                .path
                .as_ref()
                .unwrap()
                .to_string_lossy()
                .contains("versions")
        );
    }

    /// M1(a) + M1(b) Round-2 regression: an unrelated regular file named `.catbot-codex-starter`,
    /// a symlinked marker file, a marker whose UUID disagrees with the ledger token, or a symlinked
    /// parent must NEVER grant ownership or allow seeding.
    #[test]
    fn m1_r2_bogus_marker_file_does_not_grant_ownership() {
        let tmp = tempfile::tempdir().unwrap();
        let starter = tmp.path().join("VaultCodex");
        std::fs::create_dir_all(&starter).unwrap();
        std::fs::write(starter.join(OWNER_MARKER), "unrelated user file\n").unwrap();

        assert!(
            !is_owned_starter_dir(&starter),
            "filename alone must never prove starter ownership"
        );
        assert!(
            prepare(&starter).is_err(),
            "prepare must refuse to seed a folder with an unrelated marker file"
        );
        assert!(
            !starter.join("00 Home.md").exists(),
            "starter files must never be written into a folder with a bogus marker"
        );

        // Even with the magic line + a valid UUID, a mismatch against the ledger's expected token fails.
        let forged_id = Uuid::new_v4().to_string();
        let ledger_id = Uuid::new_v4().to_string();
        std::fs::write(
            starter.join(OWNER_MARKER),
            format!("{OWNER_MARKER_MAGIC}\nowner={forged_id}\n"),
        )
        .unwrap();
        assert!(!is_owned_starter_dir_matching(&starter, &ledger_id));
        assert!(prepare_with_owner(&starter, Some(&ledger_id)).is_err());
        assert!(!starter.join("00 Home.md").exists());

        // `resolve` with a saved ledger starter_id rejects a directory whose marker does not match.
        let choice = resolve(&ResolveInputs {
            env_codex: None,
            saved: Some(SavedCodex {
                path: starter.clone(),
                source: CodexSource::Own,
                starter_id: Some(ledger_id),
            }),
            default_codex_dir: None,
            home_dir: tmp.path().to_path_buf(),
        });
        assert_eq!(choice.source, CodexSource::Saved);

        #[cfg(unix)]
        {
            // Symlinked marker file must never pass `read_owner_marker`.
            let real_marker = tmp.path().join("real_marker");
            std::fs::write(&real_marker, format!("{OWNER_MARKER_MAGIC}\nowner={forged_id}\n")).unwrap();
            let linked_marker_dir = tmp.path().join("linked_marker_vault");
            std::fs::create_dir_all(&linked_marker_dir).unwrap();
            std::os::unix::fs::symlink(&real_marker, linked_marker_dir.join(OWNER_MARKER)).unwrap();
            assert!(!is_owned_starter_dir(&linked_marker_dir));
            assert!(prepare(&linked_marker_dir).is_err());

            // Symlinked parent directory must be refused by `open(O_NOFOLLOW | O_DIRECTORY)`.
            let real_parent = tmp.path().join("real_parent");
            std::fs::create_dir_all(&real_parent).unwrap();
            let linked_parent = tmp.path().join("linked_parent");
            std::os::unix::fs::symlink(&real_parent, &linked_parent).unwrap();
            assert!(prepare(&linked_parent.join("VaultCodex")).is_err());
            assert!(!real_parent.join("VaultCodex").exists());
        }
    }

    /// Round-3 Item 3 regression: a FIFO at `.catbot-codex-starter` must not hang `read_owner_marker`.
    #[cfg(unix)]
    #[test]
    fn r3_3_fifo_marker_does_not_hang() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("VaultCodex");
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join(OWNER_MARKER);
        let status = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(status.success(), "mkfifo failed");

        let (tx, rx) = std::sync::mpsc::channel();
        let dir_clone = dir.clone();
        std::thread::spawn(move || {
            let res = read_owner_marker(&dir_clone);
            let _ = tx.send(res);
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("read_owner_marker hung on FIFO marker (missing O_NONBLOCK)");
        assert_eq!(got, None);
    }
}
