//! Pure-Rust local Markdown & SQLite FTS5 memory index (`memory.query/v1`, `memory.map/v1`).
//!
//! Indexes Markdown vaults (`VaultCodex`, `CatbotMemory`, and project `docs/` folders) completely
//! offline into SQLite FTS5, separating per-bot private memory banks from shared-team banks.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use sql_ledger::{SqlLedger, SqlMigration};
use thiserror::Error;
use walkdir::WalkDir;

pub mod map;
pub mod provider;
pub mod vault;

pub use provider::{MemoryReaders, MemoryToolProvider};

pub const QUERY_CONTRACT: &str = "memory.query/v1";
pub const MAP_CONTRACT: &str = "memory.map/v1";
pub const SQL_BLOCK_ID: &str = "memory";

pub fn migrations() -> Vec<SqlMigration> {
    vec![SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 1,
        description: "create memory_banks, memory_files, and SQLite FTS5 memory_fts tables".into(),
        sql: "CREATE TABLE IF NOT EXISTS memory_banks (
                  bank_id TEXT PRIMARY KEY,
                  scope TEXT NOT NULL,
                  owner_id TEXT,
                  root_path TEXT NOT NULL,
                  updated_at TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS memory_files (
                  bank_id TEXT NOT NULL REFERENCES memory_banks(bank_id) ON DELETE CASCADE,
                  rel_path TEXT NOT NULL,
                  title TEXT NOT NULL,
                  summary TEXT NOT NULL,
                  body TEXT NOT NULL,
                  indexed_at TEXT NOT NULL,
                  PRIMARY KEY (bank_id, rel_path)
              );
              CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
                  bank_id UNINDEXED,
                  rel_path UNINDEXED,
                  title,
                  summary,
                  body
              );"
            .into(),
    },
    SqlMigration {
        block_id: SQL_BLOCK_ID.into(),
        revision: 2,
        // 0 for older rows: they are read again once, then only when they change.
        description: "remember each note's time and size, so only changed notes are read again".into(),
        sql: "ALTER TABLE memory_files ADD COLUMN modified_ns INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE memory_files ADD COLUMN bytes INTEGER NOT NULL DEFAULT 0;"
            .into(),
    }]
}

/// The bank that holds the bots' memory vault, where a bot's own notes are private to it.
pub const VAULT_BANK: &str = "catbot-memory";
/// The person's Codex vault.
pub const CODEX_BANK: &str = "codex";
/// Bigger files are not notes.
const MOST_NOTE_BYTES: u64 = 4 * 1024 * 1024;

/// What a bot may find.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryAccess {
    pub bot_id: String,
    /// The bot's name as its notes are named ([`vault::note_name`]).
    pub note_name: String,
    /// Team IDs the bot belongs to (for `SharedTeam` bank scopes).
    pub teams: Vec<String>,
    /// Team display/note names the bot belongs to (for `Departments/<team>.md` in [`VAULT_BANK`]).
    pub team_notes: Vec<String>,
    /// Banks this bot has no access to (the Codex, a project that is not its own).
    pub denied_banks: Vec<String>,
}

impl MemoryAccess {
    fn may_read(&self, bank_id: &str, rel_path: &str) -> bool {
        bank_id != VAULT_BANK || !vault::belongs_to_another_for(rel_path, &self.note_name, &self.team_notes)
    }
}

/// A bank, and what the look at it gave or why it failed.
pub type BankLook = (String, Result<Refreshed, String>);

/// What a look at a bank found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Refreshed {
    pub notes: usize,
    pub changed: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BankScope {
    PrivateBot(String),
    SharedTeam(String),
    GlobalReadOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryHit {
    pub bank_id: String,
    pub rel_path: String,
    pub title: String,
    pub summary: String,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderMapEntry {
    pub folder: String,
    pub note_count: usize,
}

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("ledger error: {0}")]
    Ledger(#[from] sql_ledger::LedgerError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("access denied to memory bank '{0}'")]
    AccessDenied(String),
    #[error("no such note")]
    NoNote,
    #[error("couldn't read the notes: {0}")]
    Io(String),
}

/// Pinned identity of a registered memory bank root (`M2`, `M3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankRootIdentity {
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

impl BankRootIdentity {
    pub fn capture(root: &Path) -> Result<Self, MemoryError> {
        let meta = root
            .symlink_metadata()
            .map_err(|e| MemoryError::Io(format!("cannot stat bank root {}: {e}", root.display())))?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(MemoryError::Io(format!(
                "refusing symlink or non-directory bank root: {}",
                root.display()
            )));
        }
        let canon = root
            .canonicalize()
            .map_err(|e| MemoryError::Io(format!("cannot resolve bank root {}: {e}", root.display())))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let cmeta = canon
                .symlink_metadata()
                .map_err(|e| MemoryError::Io(format!("cannot stat canonical root: {e}")))?;
            if is_symlink_or_reparse(&cmeta) || !cmeta.is_dir() || cmeta.dev() != meta.dev() || cmeta.ino() != meta.ino() {
                return Err(MemoryError::Io(format!(
                    "bank root identity mismatch at {}",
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

    pub fn verify(&self) -> Result<&Path, MemoryError> {
        let meta = self
            .original_path
            .symlink_metadata()
            .map_err(|e| MemoryError::Io(format!("bank root unavailable: {e}")))?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(MemoryError::Io(format!(
                "bank root was replaced by a symlink or non-directory: {}",
                self.original_path.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != self.dev || meta.ino() != self.ino {
                return Err(MemoryError::Io(format!(
                    "bank root identity changed since registration: {}",
                    self.original_path.display()
                )));
            }
        }
        let canon = self
            .original_path
            .canonicalize()
            .map_err(|e| MemoryError::Io(format!("bank root cannot be resolved: {e}")))?;
        if canon != self.canonical_path {
            return Err(MemoryError::Io(format!(
                "bank root canonical path changed: {}",
                self.original_path.display()
            )));
        }
        Ok(&self.canonical_path)
    }
}

fn file_link_count(f: &std::fs::File, meta: &std::fs::Metadata) -> Option<u64> {
    #[cfg(unix)]
    {
        let _ = f;
        use std::os::unix::fs::MetadataExt;
        Some(meta.nlink())
    }
    #[cfg(windows)]
    {
        let _ = meta;
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct FileTime {
            dw_low_date_time: u32,
            dw_high_date_time: u32,
        }
        #[repr(C)]
        struct ByHandleFileInformation {
            dw_file_attributes: u32,
            ft_creation_time: FileTime,
            ft_last_access_time: FileTime,
            ft_last_write_time: FileTime,
            dw_volume_serial_number: u32,
            n_file_size_high: u32,
            n_file_size_low: u32,
            n_number_of_links: u32,
            n_file_index_high: u32,
            n_file_index_low: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetFileInformationByHandle(
                h_file: *mut core::ffi::c_void,
                lp_file_information: *mut ByHandleFileInformation,
            ) -> i32;
        }
        let mut info = std::mem::MaybeUninit::<ByHandleFileInformation>::zeroed();
        let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle(), info.as_mut_ptr()) };
        if ok == 0 {
            return None;
        }
        let info = unsafe { info.assume_init() };
        Some(u64::from(info.n_number_of_links))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (f, meta);
        None
    }
}

/// Opens `path` relative to `pinned_root` component-by-component without following any symlinks
/// (`openat` with `O_NOFOLLOW | O_DIRECTORY` per intermediate directory and `O_NOFOLLOW | O_NONBLOCK`
/// on the final file on Unix), verifies the opened handle is a regular non-hard-linked file
/// (`nlink == 1`) within `max_file_bytes` whose resolved path matches the requested relative path
/// inside `pinned_root`, and optionally re-runs `MemoryAccess::may_read` against that opened
/// descriptor's resolved path (`Round-4`, `Round-5` items A & B).
pub(crate) fn open_hardened_regular_file_under(
    pinned_root: &BankRootIdentity,
    path: &Path,
    max_file_bytes: u64,
    access_check: Option<(&MemoryAccess, &str)>,
) -> Result<(std::fs::File, u64), MemoryError> {
    let canon_root = pinned_root.verify()?;
    let rel = path
        .strip_prefix(canon_root)
        .or_else(|_| path.strip_prefix(&pinned_root.original_path))
        .map_err(|_| MemoryError::NoNote)?;
    let mut segments: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => segments.push(part),
            _ => return Err(MemoryError::NoNote),
        }
    }
    let (file_name, dir_segments) = segments.split_last().ok_or(MemoryError::NoNote)?;
    let expected_rel = rel.to_string_lossy().replace('\\', "/");

    let f = {
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
            use std::os::unix::ffi::OsStrExt;
            use std::os::unix::fs::MetadataExt;

            let c_root = CString::new(canon_root.as_os_str().as_bytes())
                .map_err(|_| MemoryError::NoNote)?;
            let root_fd = unsafe {
                libc::open(
                    c_root.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if root_fd < 0 {
                return Err(MemoryError::NoNote);
            }
            let root_file = unsafe { std::fs::File::from_raw_fd(root_fd) };
            let root_meta = root_file.metadata().map_err(|_| MemoryError::NoNote)?;
            if !root_meta.is_dir()
                || root_meta.dev() != pinned_root.dev
                || root_meta.ino() != pinned_root.ino
            {
                return Err(MemoryError::NoNote);
            }
            let mut cur_fd: OwnedFd = root_file.into();
            for dir_seg in dir_segments {
                let c_seg =
                    CString::new(dir_seg.as_bytes()).map_err(|_| MemoryError::NoNote)?;
                let next_fd = unsafe {
                    libc::openat(
                        cur_fd.as_raw_fd(),
                        c_seg.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if next_fd < 0 {
                    return Err(MemoryError::NoNote);
                }
                cur_fd = unsafe { OwnedFd::from_raw_fd(next_fd) };
            }
            let c_file =
                CString::new(file_name.as_bytes()).map_err(|_| MemoryError::NoNote)?;
            let file_fd = unsafe {
                libc::openat(
                    cur_fd.as_raw_fd(),
                    c_file.as_ptr(),
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            if file_fd < 0 {
                return Err(MemoryError::NoNote);
            }
            unsafe { std::fs::File::from_raw_fd(file_fd) }
        }
        #[cfg(not(unix))]
        {
            let mut cur = canon_root.to_path_buf();
            for dir_seg in dir_segments {
                cur.push(dir_seg);
                let smeta = cur.symlink_metadata().map_err(|_| MemoryError::NoNote)?;
                if is_symlink_or_reparse(&smeta) || !smeta.is_dir() {
                    return Err(MemoryError::NoNote);
                }
            }
            cur.push(file_name);
            let smeta = cur.symlink_metadata().map_err(|_| MemoryError::NoNote)?;
            if is_symlink_or_reparse(&smeta) {
                return Err(MemoryError::NoNote);
            }
            std::fs::File::open(&cur).map_err(|_| MemoryError::NoNote)?
        }
    };

    let meta = f.metadata().map_err(|_| MemoryError::NoNote)?;
    if !meta.is_file() || meta.len() > max_file_bytes {
        return Err(MemoryError::NoNote);
    }
    // Refuse hard-linked files (`nlink > 1`) so a bot cannot hard-link another bot's private note
    // into its own folder inside the same bank (Round-5 Item A).
    match file_link_count(&f, &meta) {
        Some(1) => {}
        Some(n) => {
            eprintln!(
                "catbot: refusing hard-linked note ({n} links) at {}",
                path.display()
            );
            return Err(MemoryError::NoNote);
        }
        None => {
            eprintln!(
                "catbot: refusing note with unverifiable link count at {}",
                path.display()
            );
            return Err(MemoryError::NoNote);
        }
    }

    let expected_canon = canon_root.join(rel);
    #[cfg(target_os = "linux")]
    let opened_rel = {
        use std::os::fd::AsRawFd;
        let fd_link = format!("/proc/self/fd/{}", f.as_raw_fd());
        let opened_real = std::fs::read_link(&fd_link).map_err(|_| MemoryError::NoNote)?;
        if opened_real != expected_canon {
            return Err(MemoryError::NoNote);
        }
        opened_real
            .strip_prefix(canon_root)
            .map_err(|_| MemoryError::NoNote)?
            .to_string_lossy()
            .replace('\\', "/")
    };
    #[cfg(target_os = "macos")]
    let opened_rel = {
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
            return Err(MemoryError::NoNote);
        }
        let cstr = CStr::from_bytes_until_nul(&buf).map_err(|_| MemoryError::NoNote)?;
        let opened_real = PathBuf::from(OsStr::from_bytes(cstr.to_bytes()));
        if opened_real != expected_canon {
            return Err(MemoryError::NoNote);
        }
        opened_real
            .strip_prefix(canon_root)
            .map_err(|_| MemoryError::NoNote)?
            .to_string_lossy()
            .replace('\\', "/")
    };
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    let opened_rel = {
        use std::os::unix::fs::MetadataExt;
        let check_canon = expected_canon.canonicalize().map_err(|_| MemoryError::NoNote)?;
        if check_canon != expected_canon {
            return Err(MemoryError::NoNote);
        }
        let path_meta = std::fs::metadata(&check_canon).map_err(|_| MemoryError::NoNote)?;
        if path_meta.dev() != meta.dev() || path_meta.ino() != meta.ino() {
            return Err(MemoryError::NoNote);
        }
        expected_rel.clone()
    };
    #[cfg(not(unix))]
    let opened_rel = {
        let check_canon = expected_canon.canonicalize().map_err(|_| MemoryError::NoNote)?;
        if check_canon != expected_canon {
            return Err(MemoryError::NoNote);
        }
        expected_rel.clone()
    };

    if opened_rel != expected_rel {
        return Err(MemoryError::NoNote);
    }
    if let Some((access, bank_id)) = access_check
        && !access.may_read(bank_id, &opened_rel)
    {
        return Err(MemoryError::NoNote);
    }

    pinned_root.verify()?;
    Ok((f, meta.len()))
}

pub(crate) fn read_bounded_regular_file_under(
    pinned_root: &BankRootIdentity,
    path: &Path,
    max_bytes: u64,
) -> Result<Vec<u8>, MemoryError> {
    read_bounded_regular_file_under_for(pinned_root, path, max_bytes, None)
}

pub(crate) fn read_bounded_regular_file_under_for(
    pinned_root: &BankRootIdentity,
    path: &Path,
    max_bytes: u64,
    access_check: Option<(&MemoryAccess, &str)>,
) -> Result<Vec<u8>, MemoryError> {
    let (f, len) = open_hardened_regular_file_under(pinned_root, path, max_bytes, access_check)?;
    let mut buf = Vec::with_capacity(len.min(max_bytes) as usize);
    f.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| MemoryError::Io(e.to_string()))?;
    if buf.len() as u64 > max_bytes {
        return Err(MemoryError::NoNote);
    }
    Ok(buf)
}

/// Pure-Rust SQLite FTS5 Markdown indexer with bank-level ACL filtering.
pub struct SqliteMemoryIndex {
    ledger: Arc<Mutex<SqlLedger>>,
    /// Per-bank generation bumped on every root change or unregistration so stale refreshes
    /// cannot commit old notes after a Codex switch (`M4`).
    generations: Mutex<HashMap<String, u64>>,
    /// Pinned identity of each registered bank root, re-verified on scan and note read (`M2`, `M3`).
    pinned_roots: Mutex<HashMap<String, BankRootIdentity>>,
}

impl SqliteMemoryIndex {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>) -> Result<Self, MemoryError> {
        ledger.lock().unwrap().apply_migrations(&migrations())?;
        Ok(Self {
            ledger,
            generations: Mutex::new(HashMap::new()),
            pinned_roots: Mutex::new(HashMap::new()),
        })
    }

    /// Re-verifies the pinned root identity of `bank_id`, if registered in this process (`M2`, `M3`).
    pub fn verify_bank_root(&self, bank_id: &str) -> Result<Option<PathBuf>, MemoryError> {
        let pinned = self.pinned_roots.lock().unwrap().get(bank_id).cloned();
        match pinned {
            Some(id) => Ok(Some(id.verify()?.to_path_buf())),
            None => Ok(None),
        }
    }

    fn generation(&self, bank_id: &str) -> u64 {
        *self.generations.lock().unwrap().get(bank_id).unwrap_or(&0)
    }

    fn bump_generation(&self, bank_id: &str) -> u64 {
        let mut map = self.generations.lock().unwrap();
        let entry = map.entry(bank_id.to_string()).or_insert(0);
        *entry = entry.wrapping_add(1);
        *entry
    }

    pub fn register_bank(
        &self,
        bank_id: &str,
        scope: &BankScope,
        root_path: &Path,
    ) -> Result<(), MemoryError> {
        let (scope_kind, owner_id) = match scope {
            BankScope::PrivateBot(b) => ("bot", Some(b.as_str())),
            BankScope::SharedTeam(t) => ("team", Some(t.as_str())),
            BankScope::GlobalReadOnly => ("global", None),
        };
        let pinned = if root_path.symlink_metadata().is_ok() {
            Some(BankRootIdentity::capture(root_path)?)
        } else {
            None
        };
        let root_str = root_path.to_string_lossy().to_string();
        let mut guard = self.ledger.lock().unwrap();
        let existing_root: Option<String> = guard
            .connection()
            .query_row(
                "SELECT root_path FROM memory_banks WHERE bank_id = ?1",
                params![bank_id],
                |r| r.get(0),
            )
            .ok();
        let root_changed = existing_root.as_deref() != Some(root_str.as_str());
        let tx = guard.connection_mut().transaction()?;
        if existing_root.as_deref().is_some_and(|old| old != root_str) {
            tx.execute("DELETE FROM memory_files WHERE bank_id = ?1", params![bank_id])?;
            tx.execute("DELETE FROM memory_fts WHERE bank_id = ?1", params![bank_id])?;
        }
        // Not "OR REPLACE": when root_path is unchanged, keep the bank's indexed notes.
        tx.execute(
            "INSERT INTO memory_banks (bank_id, scope, owner_id, root_path, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(bank_id) DO UPDATE SET scope = excluded.scope, owner_id = excluded.owner_id,
               root_path = excluded.root_path, updated_at = excluded.updated_at",
            params![
                bank_id,
                scope_kind,
                owner_id,
                root_str,
                Utc::now().to_rfc3339()
            ],
        )?;
        tx.commit()?;
        drop(guard);
        {
            let mut pins = self.pinned_roots.lock().unwrap();
            match pinned {
                Some(id) => {
                    pins.insert(bank_id.to_string(), id);
                }
                None => {
                    pins.remove(bank_id);
                }
            }
        }
        if root_changed {
            self.bump_generation(bank_id);
        }
        Ok(())
    }

    /// Removes a bank and its indexed notes.
    pub fn unregister_bank(&self, bank_id: &str) -> Result<(), MemoryError> {
        let mut guard = self.ledger.lock().unwrap();
        let tx = guard.connection_mut().transaction()?;
        tx.execute("DELETE FROM memory_files WHERE bank_id = ?1", params![bank_id])?;
        tx.execute("DELETE FROM memory_fts WHERE bank_id = ?1", params![bank_id])?;
        tx.execute("DELETE FROM memory_banks WHERE bank_id = ?1", params![bank_id])?;
        tx.commit()?;
        drop(guard);
        self.pinned_roots.lock().unwrap().remove(bank_id);
        self.bump_generation(bank_id);
        Ok(())
    }

    /// Returns the registered root folder for `bank_id`, if present.
    pub fn bank_root(&self, bank_id: &str) -> Result<Option<PathBuf>, MemoryError> {
        let guard = self.ledger.lock().unwrap();
        let root: Option<String> = guard
            .connection()
            .query_row(
                "SELECT root_path FROM memory_banks WHERE bank_id = ?1",
                params![bank_id],
                |r| r.get(0),
            )
            .ok();
        Ok(root.map(PathBuf::from))
    }

    /// Every bank and its folder.
    pub fn banks(&self) -> Result<Vec<(String, PathBuf)>, MemoryError> {
        let guard = self.ledger.lock().unwrap();
        let mut stmt = guard.connection().prepare("SELECT bank_id, root_path FROM memory_banks ORDER BY bank_id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, PathBuf::from(r.get::<_, String>(1)?))))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Brings the index of one bank up to date; answers how many notes it holds.
    pub fn index_directory(&self, bank_id: &str, root_path: &Path) -> Result<usize, MemoryError> {
        Ok(self.refresh(bank_id, root_path)?.notes)
    }

    /// Reads the notes that are new or changed since the last look, and drops the ones that are
    /// gone. A folder that can't be read (a disk not mounted) keeps what was known of it.
    /// If the bank's root changes or is unregistered mid-refresh, stale writes are aborted (`M4`).
    pub fn refresh(&self, bank_id: &str, root_path: &Path) -> Result<Refreshed, MemoryError> {
        let expected_gen = self.generation(bank_id);
        let expected_root = root_path.to_string_lossy().to_string();
        self.refresh_with_guard(bank_id, root_path, expected_gen, &expected_root)
    }

    fn bank_matches(&self, conn: &rusqlite::Connection, bank_id: &str, expected_gen: u64, expected_root: &str) -> bool {
        if self.generation(bank_id) != expected_gen {
            return false;
        }
        let current_root: Option<String> = conn
            .query_row(
                "SELECT root_path FROM memory_banks WHERE bank_id = ?1",
                params![bank_id],
                |r| r.get(0),
            )
            .ok();
        current_root.as_deref() == Some(expected_root)
    }

    fn refresh_with_guard(
        &self,
        bank_id: &str,
        root_path: &Path,
        expected_gen: u64,
        expected_root: &str,
    ) -> Result<Refreshed, MemoryError> {
        if self.generation(bank_id) != expected_gen {
            return Ok(Refreshed::default());
        }
        // Re-verify pinned root identity before scanning so a swapped symlink/dir is never indexed (`M2`, `M3`).
        let pinned_identity = match self.pinned_roots.lock().unwrap().get(bank_id).cloned() {
            Some(id) => {
                let pinned_canon = id.verify()?;
                let meta = root_path
                    .symlink_metadata()
                    .map_err(|e| MemoryError::Io(e.to_string()))?;
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(MemoryError::Io(format!(
                        "bank '{bank_id}' root is now a symlink or non-directory"
                    )));
                }
                let canon = root_path.canonicalize().map_err(|e| MemoryError::Io(e.to_string()))?;
                if canon != pinned_canon {
                    return Err(MemoryError::Io(format!(
                        "bank '{bank_id}' root no longer matches pinned identity"
                    )));
                }
                id
            }
            None => BankRootIdentity::capture(root_path)?,
        };
        std::fs::read_dir(root_path).map_err(|e| MemoryError::Io(e.to_string()))?;
        let mut known: HashMap<String, (i64, i64)> = {
            let guard = self.ledger.lock().unwrap();
            if !self.bank_matches(guard.connection(), bank_id, expected_gen, expected_root) {
                return Ok(Refreshed::default());
            }
            let mut stmt = guard.connection().prepare("SELECT rel_path, modified_ns, bytes FROM memory_files WHERE bank_id = ?1")?;
            let rows = stmt.query_map(params![bank_id], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
            rows.collect::<Result<_, _>>()?
        };
        let mut found = Refreshed::default();
        let mut changed = Vec::new();
        let walk = WalkDir::new(root_path).follow_links(false).into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            e.depth() == 0
                || (!e.path_is_symlink()
                    && !(name.starts_with('.') || name == "target" || name == "node_modules"))
        });
        for entry in walk.flatten() {
            if entry.path_is_symlink()
                || !entry.file_type().is_file()
                || entry.path().extension().and_then(|e| e.to_str()) != Some("md")
            {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root_path) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let Ok(meta) = entry.metadata() else { continue };
            if meta.len() > MOST_NOTE_BYTES {
                continue;
            }
            // Check link count / refusal conditions BEFORE removing `rel` from `known`, so an
            // already-indexed note that later gains a hard link is purged from both index tables
            // instead of staying stale as "unchanged" (`Round-6 Item 2`).
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() > 1 {
                    eprintln!(
                        "catbot: refusing hard-linked note ({} links) during refresh at {}",
                        meta.nlink(),
                        entry.path().display()
                    );
                    continue;
                }
            }
            #[cfg(not(unix))]
            {
                if open_hardened_regular_file_under(&pinned_identity, entry.path(), MOST_NOTE_BYTES, None).is_err() {
                    continue;
                }
            }
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos() as i64);
            let stamp = (modified, meta.len() as i64);
            found.notes += 1;
            let before = known.remove(&rel);
            if before != Some(stamp) {
                changed.push((rel, entry.into_path(), stamp, before.is_some()));
            }
        }
        found.changed = changed.len();
        found.removed = known.len();
        for rel in known.keys() {
            if !self.forget_checked(bank_id, rel, expected_gen, expected_root)? {
                return Ok(Refreshed::default());
            }
        }
        // In small lots, so a first look at a big vault never holds the database for long.
        for lot in changed.chunks(50) {
            let mut refused_known: Vec<&str> = Vec::new();
            let read: Vec<_> = lot
                .iter()
                .filter_map(|(rel, path, stamp, was_known)| {
                    match read_bounded_regular_file_under(&pinned_identity, path, MOST_NOTE_BYTES) {
                        Ok(bytes) => {
                            let body = String::from_utf8_lossy(&bytes).into_owned();
                            Some((rel, extract_title(rel, &body), extract_summary(&body), body, stamp, was_known))
                        }
                        Err(_) => {
                            if *was_known {
                                refused_known.push(rel.as_str());
                            }
                            None
                        }
                    }
                })
                .collect();
            for rel in refused_known {
                if !self.forget_checked(bank_id, rel, expected_gen, expected_root)? {
                    return Ok(Refreshed::default());
                }
            }
            let now = Utc::now().to_rfc3339();
            let mut guard = self.ledger.lock().unwrap();
            if !self.bank_matches(guard.connection(), bank_id, expected_gen, expected_root) {
                return Ok(Refreshed::default());
            }
            let tx = guard.connection_mut().transaction()?;
            for (rel, title, summary, body, (modified, bytes), known) in read {
                if *known {
                    tx.execute("DELETE FROM memory_fts WHERE bank_id = ?1 AND rel_path = ?2", params![bank_id, rel])?;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO memory_files (bank_id, rel_path, title, summary, body, indexed_at, modified_ns, bytes)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![bank_id, rel, title, summary, body, now, modified, bytes],
                )?;
                tx.execute(
                    "INSERT INTO memory_fts (bank_id, rel_path, title, summary, body) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![bank_id, rel, title, summary, body],
                )?;
            }
            tx.commit()?;
        }
        Ok(found)
    }

    fn forget_checked(&self, bank_id: &str, rel: &str, expected_gen: u64, expected_root: &str) -> Result<bool, MemoryError> {
        let mut guard = self.ledger.lock().unwrap();
        if !self.bank_matches(guard.connection(), bank_id, expected_gen, expected_root) {
            return Ok(false);
        }
        let tx = guard.connection_mut().transaction()?;
        tx.execute("DELETE FROM memory_files WHERE bank_id = ?1 AND rel_path = ?2", params![bank_id, rel])?;
        tx.execute("DELETE FROM memory_fts WHERE bank_id = ?1 AND rel_path = ?2", params![bank_id, rel])?;
        tx.commit()?;
        Ok(true)
    }

    /// Looks at every bank, answering what each one gave.
    pub fn refresh_all(&self) -> Result<Vec<BankLook>, MemoryError> {
        Ok(self
            .banks()?
            .into_iter()
            .map(|(bank, root)| {
                let done = self.refresh(&bank, &root).map_err(|e| e.to_string());
                (bank, done)
            })
            .collect())
    }

    /// Searches the banks the bot may read, by its id and teams alone.
    pub fn query_for_bot(&self, bot_id: &str, bot_teams: &[String], query: &str, limit: usize) -> Result<Vec<MemoryHit>, MemoryError> {
        self.search(
            &MemoryAccess {
                bot_id: bot_id.into(),
                note_name: bot_id.into(),
                teams: bot_teams.to_vec(),
                team_notes: bot_teams.to_vec(),
                denied_banks: Vec::new(),
            },
            query,
            limit,
        )
    }

    /// Searches the banks the bot may read, without other bots' own notes.
    pub fn search(&self, access: &MemoryAccess, query: &str, limit: usize) -> Result<Vec<MemoryHit>, MemoryError> {
        self.search_in_banks(access, query, limit, None)
    }

    /// Searches the banks the bot may read, optionally restricted to `only_banks` BEFORE the
    /// result `limit` is applied (`S5`).
    pub fn search_in_banks(
        &self,
        access: &MemoryAccess,
        query: &str,
        limit: usize,
        only_banks: Option<&[String]>,
    ) -> Result<Vec<MemoryHit>, MemoryError> {
        let safe_q = sanitize_fts_query(query);
        if safe_q.is_empty() {
            return Ok(Vec::new());
        }
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut banks = permitted_banks(conn, access)?;
        if let Some(filter) = only_banks {
            banks.retain(|b| filter.iter().any(|want| want == b));
        }
        if banks.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare(
            "SELECT bank_id, rel_path, title, summary, snippet(memory_fts, 4, '[', ']', '...', 14)
             FROM memory_fts
             WHERE memory_fts MATCH ?1 AND bank_id IN (SELECT value FROM json_each(?2))
             ORDER BY rank",
        )?;
        let banks = serde_json::to_string(&banks).unwrap_or_else(|_| "[]".into());
        let rows = stmt.query_map(params![safe_q, banks], |r| {
            Ok(MemoryHit { bank_id: r.get(0)?, rel_path: r.get(1)?, title: r.get(2)?, summary: r.get(3)?, snippet: r.get(4)? })
        })?;
        let mut hits = Vec::new();
        for hit in rows {
            let hit = hit?;
            if access.may_read(&hit.bank_id, &hit.rel_path) {
                hits.push(hit);
                if hits.len() >= limit.max(1) {
                    break;
                }
            }
        }
        Ok(hits)
    }

    /// One note, from the disk as it is now. `access`: the bot that asks, or none for the person.
    pub fn read_note(&self, access: Option<&MemoryAccess>, bank_id: &str, rel_path: &str) -> Result<String, MemoryError> {
        #[cfg(test)]
        {
            self.read_note_with_before_open(access, bank_id, rel_path, || {})
        }
        #[cfg(not(test))]
        {
            let (pinned_identity, cur) = self.prepare_read_note(access, bank_id, rel_path)?;
            let bytes = read_bounded_regular_file_under_for(
                &pinned_identity,
                &cur,
                MOST_NOTE_BYTES,
                access.map(|a| (a, bank_id)),
            )?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
    }

    fn prepare_read_note(
        &self,
        access: Option<&MemoryAccess>,
        bank_id: &str,
        rel_path: &str,
    ) -> Result<(BankRootIdentity, PathBuf), MemoryError> {
        let root_str = {
            let guard = self.ledger.lock().unwrap();
            let conn = guard.connection();
            if let Some(access) = access
                && (!permitted_banks(conn, access)?.iter().any(|b| b == bank_id) || !access.may_read(bank_id, rel_path))
            {
                return Err(MemoryError::NoNote);
            }
            conn.query_row("SELECT root_path FROM memory_banks WHERE bank_id = ?1", params![bank_id], |r| r.get::<_, String>(0))
                .map_err(|_| MemoryError::NoNote)?
        };
        let relative = Path::new(rel_path);
        let plain = relative.components().all(|c| matches!(c, Component::Normal(_)));
        if !plain || !rel_path.ends_with(".md") || rel_path.contains('\\') {
            return Err(MemoryError::NoNote);
        }
        let pinned_identity = match self.pinned_roots.lock().unwrap().get(bank_id).cloned() {
            Some(id) => {
                id.verify().map_err(|_| MemoryError::NoNote)?;
                id
            }
            None => BankRootIdentity::capture(Path::new(&root_str)).map_err(|_| MemoryError::NoNote)?,
        };
        let canon_root = pinned_identity.verify().map_err(|_| MemoryError::NoNote)?;
        // Reject any symlink intermediate folder or target file along `relative` (no-follow, Item 1).
        let mut cur = canon_root.to_path_buf();
        for comp in relative.components() {
            cur.push(comp);
            let meta = cur.symlink_metadata().map_err(|_| MemoryError::NoNote)?;
            if is_symlink_or_reparse(&meta) {
                return Err(MemoryError::NoNote);
            }
        }
        if let (Some(access), Ok(real)) = (access, cur.strip_prefix(canon_root))
            && !access.may_read(bank_id, &real.to_string_lossy().replace('\\', "/"))
        {
            return Err(MemoryError::NoNote);
        }
        Ok((pinned_identity, cur))
    }

    #[cfg(test)]
    fn read_note_with_before_open(
        &self,
        access: Option<&MemoryAccess>,
        bank_id: &str,
        rel_path: &str,
        before_open: impl FnOnce(),
    ) -> Result<String, MemoryError> {
        let (pinned_identity, cur) = self.prepare_read_note(access, bank_id, rel_path)?;
        before_open();
        let bytes = read_bounded_regular_file_under_for(
            &pinned_identity,
            &cur,
            MOST_NOTE_BYTES,
            access.map(|a| (a, bank_id)),
        )?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Returns a compact folder-only map of indexed Markdown notes for small-context local models.
    pub fn folder_map(&self, bank_id: &str) -> Result<Vec<FolderMapEntry>, MemoryError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut stmt = conn.prepare("SELECT rel_path FROM memory_files WHERE bank_id = ?1")?;
        let rows = stmt.query_map(params![bank_id], |r| r.get::<_, String>(0))?;
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for r in rows {
            let rel = r?;
            let folder = rel
                .rsplit_once('/')
                .map(|(dir, _)| dir.to_string())
                .unwrap_or_else(|| ".".into());
            *counts.entry(folder).or_insert(0) += 1;
        }
        Ok(counts
            .into_iter()
            .map(|(folder, note_count)| FolderMapEntry { folder, note_count })
            .collect())
    }
}

fn permitted_banks(conn: &rusqlite::Connection, access: &MemoryAccess) -> Result<Vec<String>, MemoryError> {
    let (bot_id, bot_teams) = (access.bot_id.as_str(), &access.teams);
    let mut stmt = conn.prepare("SELECT bank_id, scope, owner_id FROM memory_banks")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut allowed = Vec::new();
    for r in rows {
        let (bank_id, scope, owner) = r?;
        let ok = match scope.as_str() {
            "global" => true,
            "bot" => owner.as_deref() == Some(bot_id),
            "team" => owner
                .as_deref()
                .is_some_and(|t| bot_teams.iter().any(|bt| bt == t)),
            _ => false,
        };
        if ok && !access.denied_banks.contains(&bank_id) {
            allowed.push(bank_id);
        }
    }
    Ok(allowed)
}

fn extract_title(rel_path: &str, body: &str) -> String {
    for line in body.lines().take(40) {
        if let Some(rest) = line.strip_prefix("# ") {
            let t = rest.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path)
        .to_string()
}

fn extract_summary(body: &str) -> String {
    for line in body.lines().take(20) {
        if let Some(rest) = line.strip_prefix("summary:") {
            return rest.trim().trim_matches('"').to_string();
        }
    }
    String::new()
}

fn sanitize_fts_query(raw: &str) -> String {
    raw.split_whitespace()
        .map(|tok| {
            tok.chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_markdown_and_enforces_private_vs_shared_bank_acls() {
        let tmp = tempfile::tempdir().unwrap();
        let bot_a_dir = tmp.path().join("bot_a");
        let bot_b_dir = tmp.path().join("bot_b");
        let team_dir = tmp.path().join("studio_team");
        std::fs::create_dir_all(&bot_a_dir).unwrap();
        std::fs::create_dir_all(&bot_b_dir).unwrap();
        std::fs::create_dir_all(&team_dir).unwrap();

        std::fs::write(
            bot_a_dir.join("secret_note.md"),
            "---\nsummary: Bot A private draft\n---\n# Secret A\nQuantum shader trick.",
        )
        .unwrap();
        std::fs::write(
            bot_b_dir.join("private_b.md"),
            "# Secret B\nQuantum shader recipe only for B.",
        )
        .unwrap();
        std::fs::write(
            team_dir.join("shared_plan.md"),
            "# Studio Plan\nShared quantum lighting checklist.",
        )
        .unwrap();

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let idx = SqliteMemoryIndex::new(ledger).unwrap();
        idx.register_bank("priv-a", &BankScope::PrivateBot("bot-a".into()), &bot_a_dir)
            .unwrap();
        idx.register_bank("priv-b", &BankScope::PrivateBot("bot-b".into()), &bot_b_dir)
            .unwrap();
        idx.register_bank(
            "team-studio",
            &BankScope::SharedTeam("studio".into()),
            &team_dir,
        )
        .unwrap();

        assert_eq!(idx.index_directory("priv-a", &bot_a_dir).unwrap(), 1);
        assert_eq!(idx.index_directory("priv-b", &bot_b_dir).unwrap(), 1);
        assert_eq!(idx.index_directory("team-studio", &team_dir).unwrap(), 1);

        // Bot A sees its own bank and the shared studio bank, never Bot B's private bank.
        let hits = idx
            .query_for_bot("bot-a", &["studio".into()], "quantum", 10)
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| h.bank_id != "priv-b"));

        let map = idx.folder_map("team-studio").unwrap();
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].note_count, 1);
    }

    #[test]
    fn only_changed_notes_are_read_again_and_a_missing_folder_forgets_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("v");
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join("a.md"), "# A\napples").unwrap();
        std::fs::write(root.join("b.md"), "# B\nbananas").unwrap();
        std::fs::write(root.join(".obsidian/x.md"), "apples").unwrap();
        let idx = SqliteMemoryIndex::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))).unwrap();
        idx.register_bank("v", &BankScope::GlobalReadOnly, &root).unwrap();
        assert_eq!(idx.refresh("v", &root).unwrap(), Refreshed { notes: 2, changed: 2, removed: 0 });
        assert_eq!(idx.refresh("v", &root).unwrap(), Refreshed { notes: 2, changed: 0, removed: 0 });
        std::fs::write(root.join("a.md"), "# A\ncherries now").unwrap();
        std::fs::remove_file(root.join("b.md")).unwrap();
        assert_eq!(idx.refresh("v", &root).unwrap(), Refreshed { notes: 1, changed: 1, removed: 1 });
        let find = |q: &str| idx.query_for_bot("b", &[], q, 5).unwrap().len();
        assert_eq!((find("apples"), find("bananas"), find("cherries")), (0, 0, 1));
        std::fs::rename(&root, tmp.path().join("away")).unwrap();
        assert!(idx.refresh("v", &root).is_err());
        idx.register_bank("v", &BankScope::GlobalReadOnly, &root).unwrap();
        assert_eq!(find("cherries"), 1, "registering again at the next start keeps the index");
    }

    #[test]
    fn a_bot_finds_and_reads_only_what_it_may() {
        let tmp = tempfile::tempdir().unwrap();
        let (vault, codex) = (tmp.path().join("vault"), tmp.path().join("codex"));
        std::fs::create_dir_all(vault.join("Bots")).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(tmp.path().join("out.md"), "beans").unwrap();
        for (path, text) in [("Bots/Scout.md", "beans mine"), ("Bots/Mia.md", "beans hers"), ("Home.md", "beans all")] {
            std::fs::write(vault.join(path), text).unwrap();
        }
        std::fs::write(codex.join("Plan.md"), "beans codex").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(tmp.path().join("out.md"), vault.join("way-out.md")).unwrap();
        let idx = SqliteMemoryIndex::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))).unwrap();
        idx.register_bank(VAULT_BANK, &BankScope::GlobalReadOnly, &vault).unwrap();
        idx.register_bank(CODEX_BANK, &BankScope::GlobalReadOnly, &codex).unwrap();
        idx.refresh_all().unwrap();
        let mut scout = MemoryAccess { bot_id: "scout".into(), note_name: "Scout".into(), ..Default::default() };
        let find = |who: &MemoryAccess| {
            let mut paths: Vec<String> = idx.search(who, "beans", 10).unwrap().into_iter().map(|h| h.rel_path).collect();
            paths.sort();
            paths
        };
        assert_eq!(find(&scout), ["Bots/Scout.md", "Home.md", "Plan.md"]);
        scout.denied_banks = vec![CODEX_BANK.into()];
        assert_eq!(find(&scout), ["Bots/Scout.md", "Home.md"]);
        assert!(idx.read_note(Some(&scout), VAULT_BANK, "Bots/Scout.md").is_ok());
        for (bank, path) in [(CODEX_BANK, "Plan.md"), (VAULT_BANK, "Bots/Mia.md"), (VAULT_BANK, "../out.md"), (VAULT_BANK, "way-out.md"), ("none", "x.md")] {
            assert!(idx.read_note(Some(&scout), bank, path).is_err(), "{path}");
        }
        assert!(idx.read_note(None, VAULT_BANK, "Bots/Mia.md").is_ok(), "the person reads all notes");
        assert!(idx.read_note(None, VAULT_BANK, "../out.md").is_err());
    }

    #[test]
    fn memory_search_and_read_isolate_department_notes_by_team() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("vault");
        vault::prepare(&vault, None).unwrap();
        vault::ensure_team_note(&vault, "Art Team", "Secret sapphire pigment.").unwrap();
        vault::ensure_team_note(&vault, "Ops", "Secret sapphire deploy key.").unwrap();

        let idx = SqliteMemoryIndex::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))).unwrap();
        idx.register_bank(VAULT_BANK, &BankScope::GlobalReadOnly, &vault).unwrap();
        idx.refresh_all().unwrap();

        let art_bot = MemoryAccess { bot_id: "palette".into(), note_name: "Palette".into(), teams: vec!["art-team".into()], team_notes: vec!["Art Team".into()], denied_banks: vec![] };
        let solo_bot = MemoryAccess { bot_id: "scout".into(), note_name: "Scout".into(), ..Default::default() };

        let art_hits: Vec<String> = idx.search(&art_bot, "sapphire", 10).unwrap().into_iter().map(|h| h.rel_path).collect();
        assert_eq!(art_hits, ["Departments/Art Team.md"]);
        assert!(idx.read_note(Some(&art_bot), VAULT_BANK, "Departments/Art Team.md").is_ok());
        assert!(idx.read_note(Some(&art_bot), VAULT_BANK, "Departments/Ops.md").is_err());

        assert!(idx.search(&solo_bot, "sapphire", 10).unwrap().is_empty());
        assert!(idx.read_note(Some(&solo_bot), VAULT_BANK, "Departments/Art Team.md").is_err());
        assert!(idx.read_note(None, VAULT_BANK, "Departments/Ops.md").is_ok(), "the person reads any team note");
    }

    /// M4 regression: a stale refresh captured before a bank root switch cannot commit old rows.
    #[test]
    fn m4_stale_refresh_does_not_commit_after_bank_root_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let old_root = tmp.path().join("old_codex");
        let new_root = tmp.path().join("new_codex");
        std::fs::create_dir_all(&old_root).unwrap();
        std::fs::create_dir_all(&new_root).unwrap();
        std::fs::write(old_root.join("Old.md"), "# Old\nstale-token-alpha\n").unwrap();
        std::fs::write(new_root.join("New.md"), "# New\nfresh-token-beta\n").unwrap();

        let idx = SqliteMemoryIndex::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))).unwrap();
        idx.register_bank(CODEX_BANK, &BankScope::GlobalReadOnly, &old_root).unwrap();
        let old_gen = idx.generation(CODEX_BANK);

        // Bank switches to new_root before the old refresh commits.
        idx.register_bank(CODEX_BANK, &BankScope::GlobalReadOnly, &new_root).unwrap();
        idx.refresh(CODEX_BANK, &new_root).unwrap();

        // Stale refresh with old_gen / old_root must abort and write nothing.
        let res = idx
            .refresh_with_guard(CODEX_BANK, &old_root, old_gen, &old_root.to_string_lossy())
            .unwrap();
        assert_eq!(res, Refreshed::default());
        assert!(idx.query_for_bot("b", &[], "stale-token-alpha", 10).unwrap().is_empty());
        assert_eq!(idx.query_for_bot("b", &[], "fresh-token-beta", 10).unwrap().len(), 1);
    }

    /// Round-3 Item 1 regression: symlinks inside a vault (to outside files, symlinked subfolders,
    /// or even in-vault file symlinks) are skipped during indexing and refused by `read_note`.
    #[cfg(unix)]
    #[test]
    fn r3_1_index_and_read_note_refuse_symlinks_to_outside_and_linked_subfolders() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("vault");
        let outside = tmp.path().join("outside");
        let outside_sub = tmp.path().join("outside_sub");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&outside_sub).unwrap();
        std::fs::write(vault.join("Real.md"), "# Real\n\nreal_vault_token\n").unwrap();
        std::fs::write(outside.join("Secret.md"), "# Secret\n\noutside_secret_r3\n").unwrap();
        std::fs::write(outside_sub.join("Deep.md"), "# Deep\n\noutside_sub_r3\n").unwrap();

        std::os::unix::fs::symlink(outside.join("Secret.md"), vault.join("escape.md")).unwrap();
        std::os::unix::fs::symlink(&outside_sub, vault.join("linked_sub")).unwrap();
        std::os::unix::fs::symlink(vault.join("Real.md"), vault.join("in_vault_link.md")).unwrap();

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let idx = SqliteMemoryIndex::new(ledger).unwrap();
        idx.register_bank(CODEX_BANK, &BankScope::GlobalReadOnly, &vault).unwrap();
        idx.refresh(CODEX_BANK, &vault).unwrap();

        assert!(idx.query_for_bot("moxie", &[], "outside_secret_r3", 10).unwrap().is_empty());
        assert!(idx.query_for_bot("moxie", &[], "outside_sub_r3", 10).unwrap().is_empty());
        assert_eq!(idx.query_for_bot("moxie", &[], "real_vault_token", 10).unwrap().len(), 1);
        assert!(idx.read_note(None, CODEX_BANK, "escape.md").is_err());
        assert!(idx.read_note(None, CODEX_BANK, "linked_sub/Deep.md").is_err());
        assert!(
            idx.read_note(None, CODEX_BANK, "in_vault_link.md").is_err(),
            "read_note must open with no-follow and refuse symlinks"
        );
    }

    /// Round-3 Item 3 regression: a FIFO `.md` inside a vault must not hang `read_note` or `refresh`.
    #[cfg(unix)]
    #[test]
    fn r3_3_fifo_note_does_not_hang() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let fifo = vault.join("pipe.md");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(status.success(), "mkfifo failed");

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let idx = Arc::new(SqliteMemoryIndex::new(ledger).unwrap());
        idx.register_bank(CODEX_BANK, &BankScope::GlobalReadOnly, &vault).unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let idx_clone = Arc::clone(&idx);
        let vault_clone = vault.clone();
        std::thread::spawn(move || {
            let _ = idx_clone.refresh(CODEX_BANK, &vault_clone);
            let res = idx_clone.read_note(None, CODEX_BANK, "pipe.md");
            let _ = tx.send(res);
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("memory_index::read_note hung on FIFO (missing O_NONBLOCK)");
        assert!(got.is_err());
    }

    /// Round-4 regression: an intermediate directory inside Bot A's allowed folder that is
    /// (a) a symlink to Bot B's private folder inside the SAME bank, or (b) swapped to such a
    /// symlink between the permission/scan check and the open, must NEVER let `refresh`, `search`,
    /// or `read_note` / `read_bounded_regular_file_under` read Bot B's private note.
    #[cfg(unix)]
    #[test]
    fn r4_intermediate_symlink_to_other_bot_private_folder_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        std::fs::create_dir_all(vault.join("Bots/Alpha")).unwrap();
        std::fs::create_dir_all(vault.join("Bots/Beta")).unwrap();
        std::fs::write(vault.join("Bots/Alpha/own.md"), "# Alpha\nalpha_own_token\n").unwrap();
        std::fs::write(vault.join("Bots/Beta/secret.md"), "# Beta\nbeta_private_secret_r4\n").unwrap();

        // (a) Intermediate folder inside Alpha's allowed path is a symlink to Beta's private folder
        // inside the SAME bank (`VAULT_BANK`).
        std::os::unix::fs::symlink(vault.join("Bots/Beta"), vault.join("Bots/Alpha/sub")).unwrap();

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let idx = SqliteMemoryIndex::new(ledger).unwrap();
        idx.register_bank(VAULT_BANK, &BankScope::GlobalReadOnly, &vault).unwrap();
        idx.refresh(VAULT_BANK, &vault).unwrap();

        let alpha = MemoryAccess {
            bot_id: "alpha".into(),
            note_name: "Alpha".into(),
            teams: Vec::new(),
            team_notes: Vec::new(),
            denied_banks: Vec::new(),
        };
        assert!(alpha.may_read(VAULT_BANK, "Bots/Alpha/sub/secret.md"));
        assert!(!alpha.may_read(VAULT_BANK, "Bots/Beta/secret.md"));

        // Neither search nor read_note may expose Beta's private content under Alpha's path.
        assert!(
            idx.search(&alpha, "beta_private_secret_r4", 10).unwrap().is_empty(),
            "index/search must not expose Beta's note via intermediate symlink under Alpha"
        );
        assert!(
            idx.read_note(Some(&alpha), VAULT_BANK, "Bots/Alpha/sub/secret.md").is_err(),
            "read_note must refuse intermediate symlink to Beta's private folder"
        );
        // Alpha's own real note remains readable and searchable.
        assert!(idx.read_note(Some(&alpha), VAULT_BANK, "Bots/Alpha/own.md").unwrap().contains("alpha_own_token"));

        // (b) Deterministic swap between permission/scan check and open:
        // `read_bounded_regular_file_under` is the exact open+read step invoked by both `refresh`
        // and `read_note` after path/permission checks; even if `Bots/Alpha/sub` was swapped to
        // a symlink to `Bots/Beta` right before open, opening must refuse and never return Beta's note.
        let pinned = BankRootIdentity::capture(&vault).unwrap();
        let swapped_path = pinned.canonical_path.join("Bots/Alpha/sub/secret.md");
        let res = read_bounded_regular_file_under(&pinned, &swapped_path, MOST_NOTE_BYTES);
        assert!(
            res.is_err(),
            "read_bounded_regular_file_under must refuse intermediate symlink inside the same bank, got: {:?}",
            res.as_ref().map(|b| String::from_utf8_lossy(b).into_owned())
        );
    }

    /// Round-5 Item A regression: a hard link inside Bot A's folder pointing to Bot B's private
    /// note must NOT be indexed, returned by search, or returned by `read_note`.
    #[cfg(unix)]
    #[test]
    fn r5_a_hard_link_to_other_bot_private_note_is_refused_by_index_and_read_note() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        std::fs::create_dir_all(vault.join("Bots/Alpha")).unwrap();
        std::fs::create_dir_all(vault.join("Bots/Beta")).unwrap();
        std::fs::write(vault.join("Bots/Beta/secret.md"), "# Beta\nbeta_hardlink_secret_r5\n").unwrap();
        std::fs::hard_link(vault.join("Bots/Beta/secret.md"), vault.join("Bots/Alpha/stolen.md")).unwrap();

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let idx = SqliteMemoryIndex::new(ledger).unwrap();
        idx.register_bank(VAULT_BANK, &BankScope::GlobalReadOnly, &vault).unwrap();
        idx.refresh(VAULT_BANK, &vault).unwrap();

        let alpha = MemoryAccess {
            bot_id: "alpha".into(),
            note_name: "Alpha".into(),
            teams: Vec::new(),
            team_notes: Vec::new(),
            denied_banks: Vec::new(),
        };
        assert!(
            idx.search(&alpha, "beta_hardlink_secret_r5", 10).unwrap().is_empty(),
            "hard-linked note must not be indexed or returned by search"
        );
        assert!(
            idx.read_note(Some(&alpha), VAULT_BANK, "Bots/Alpha/stolen.md").is_err(),
            "read_note must refuse hard-linked note"
        );
    }

    /// Round-5 Item C regression: real interleaving test where `Bots/Alpha/sub` starts as a real
    /// directory (so BOTH the permission check AND pre-open `symlink_metadata()` pass) and is
    /// deterministically swapped to a symlink pointing to `Bots/Beta` right before open.
    #[cfg(unix)]
    #[test]
    fn r5_c_interleaving_swap_between_permission_check_and_open_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        std::fs::create_dir_all(vault.join("Bots/Alpha/sub")).unwrap();
        std::fs::create_dir_all(vault.join("Bots/Beta")).unwrap();
        std::fs::write(vault.join("Bots/Alpha/sub/secret.md"), "# Alpha Safe\nalpha_safe\n").unwrap();
        std::fs::write(vault.join("Bots/Beta/secret.md"), "# Beta\nbeta_interleave_secret_r5\n").unwrap();

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let idx = SqliteMemoryIndex::new(ledger).unwrap();
        idx.register_bank(VAULT_BANK, &BankScope::GlobalReadOnly, &vault).unwrap();

        let alpha = MemoryAccess {
            bot_id: "alpha".into(),
            note_name: "Alpha".into(),
            teams: Vec::new(),
            team_notes: Vec::new(),
            denied_banks: Vec::new(),
        };

        let swapped = std::cell::Cell::new(false);
        let res = idx.read_note_with_before_open(
            Some(&alpha),
            VAULT_BANK,
            "Bots/Alpha/sub/secret.md",
            || {
                // Runs strictly AFTER permission check and pre-open symlink_metadata() walk passed!
                std::fs::rename(vault.join("Bots/Alpha/sub"), vault.join("Bots/Alpha/sub_aside")).unwrap();
                std::os::unix::fs::symlink(vault.join("Bots/Beta"), vault.join("Bots/Alpha/sub")).unwrap();
                swapped.set(true);
            },
        );
        assert!(swapped.get(), "interleaving swap hook must have executed after pre-open checks");
        assert!(
            res.is_err(),
            "read_note must refuse directory swapped to symlink between check and open, got: {res:?}"
        );
    }

    /// Round-6 Item 2 regression: when an already-indexed note later gains a second hard link,
    /// `refresh` must NOT treat it as unchanged; it must purge the stale entry from both
    /// `memory_files` and `memory_fts` so search returns zero hits and `read_note` refuses.
    #[cfg(unix)]
    #[test]
    fn r6_2_already_indexed_note_gaining_hard_link_is_purged_on_refresh() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        std::fs::create_dir_all(vault.join("Bots/Alpha")).unwrap();
        std::fs::create_dir_all(vault.join("Bots/Beta")).unwrap();
        let note_path = vault.join("Bots/Alpha/live.md");
        std::fs::write(&note_path, "# Live\nstale_hardlink_token_r6\n").unwrap();

        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let idx = SqliteMemoryIndex::new(ledger).unwrap();
        idx.register_bank(VAULT_BANK, &BankScope::GlobalReadOnly, &vault).unwrap();
        idx.refresh(VAULT_BANK, &vault).unwrap();

        let alpha = MemoryAccess {
            bot_id: "alpha".into(),
            note_name: "Alpha".into(),
            teams: Vec::new(),
            team_notes: Vec::new(),
            denied_banks: Vec::new(),
        };
        assert_eq!(idx.search(&alpha, "stale_hardlink_token_r6", 10).unwrap().len(), 1);

        // Add a second hard link AFTER initial indexing (without touching content/mtime/size!).
        std::fs::hard_link(&note_path, vault.join("Bots/Beta/extra_link.md")).unwrap();
        idx.refresh(VAULT_BANK, &vault).unwrap();

        assert!(
            idx.search(&alpha, "stale_hardlink_token_r6", 10).unwrap().is_empty(),
            "refresh must purge already-indexed note after it gains a second hard link"
        );
        assert!(
            idx.read_note(Some(&alpha), VAULT_BANK, "Bots/Alpha/live.md").is_err(),
            "read_note must refuse note after it gains a second hard link"
        );
    }
}
