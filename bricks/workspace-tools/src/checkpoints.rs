//! Checkpoints (`tools.checkpoint/v1`): a snapshot of a bot's folder before and after a turn, so
//! the person can see what the turn changed and take it back.
//!
//! The snapshots live in Catbot's own store, one private git repository for each folder. Every
//! git call names that repository and ignores the person's git settings, so a repository the
//! person keeps in the folder (or around it) is never read or changed: not its history, index,
//! branch or files.
//!
//! An undo brings back only the files that turn changed. A file that changed again since, or that
//! belongs to another repository, stays as it is and is named in the answer.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::WorkspaceError;

/// Never snapshotted: other repositories, dependencies and build output (big, and rebuilt), and
/// the person's attachments (theirs, not the bot's work).
const EXCLUDES: &str = "\
.git
.svn/
.hg/
attachments/
node_modules/
.venv/
venv/
__pycache__/
target/
dist/
build/
.next/
.gradle/
*.log
";

/// Bytes go in and come out as they are, whatever the folder's own .gitattributes says.
const ATTRIBUTES: &str = "* -text -eol -ident -filter -working-tree-encoding\n";

/// A repository inside the folder is listed by git as one entry with this mode.
const NESTED_REPO: &str = "160000";

/// The most of a patch that is shown.
const MOST_PATCH: usize = 400 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    /// `added`, `changed` or `deleted`.
    pub how: String,
    /// Lines added and removed; none for binary files.
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restored {
    /// Files put back as they were.
    pub files: Vec<String>,
    /// Files the turn changed that were left alone, because they changed again since.
    pub kept: Vec<String>,
    /// The folder just before this undo, so the undo can be undone.
    pub undo_point: String,
}

struct RawChange {
    path: String,
    old_mode: String,
    new_mode: String,
    status: char,
}

/// The checkpoints of one folder.
#[derive(Debug, Clone)]
pub struct Checkpoints {
    repo: PathBuf,
    folder: PathBuf,
}

impl Checkpoints {
    /// `store` is Catbot's own folder for snapshots. A `folder` that holds the store is refused:
    /// each snapshot would then contain the ones before it.
    pub fn new(store: &Path, folder: &Path) -> Result<Self, WorkspaceError> {
        let folder = std::fs::canonicalize(folder)?;
        std::fs::create_dir_all(store)?;
        let store = std::fs::canonicalize(store)?;
        if store.starts_with(&folder) || folder.starts_with(&store) {
            return Err(WorkspaceError::Git("this folder holds Catbot's own data, so it has no undo".into()));
        }
        // FNV-1a of the folder's path: short, and the same every time.
        let hash = folder
            .to_string_lossy()
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        Ok(Self { repo: store.join(format!("folder-{hash:016x}.git")), folder })
    }

    /// The private repository's name in the store. A saved checkpoint keeps it, as proof that
    /// its ids belong here.
    pub fn store_name(&self) -> String {
        self.repo.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    /// Snapshots the folder as it is now; answers the snapshot's id.
    pub fn snapshot(&self, label: &str) -> Result<String, WorkspaceError> {
        let lock = self.lock();
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        self.snapshot_locked(label)
    }

    /// What changed between two snapshots.
    pub fn changes(&self, before: &str, after: &str) -> Result<Vec<ChangedFile>, WorkspaceError> {
        let mut files: Vec<ChangedFile> = self
            .raw_changes(before, after)?
            .into_iter()
            .map(|c| ChangedFile {
                how: match c.status {
                    'A' => "added",
                    'D' => "deleted",
                    _ => "changed",
                }
                .into(),
                path: c.path,
                added: None,
                removed: None,
            })
            .collect();
        let counts: HashMap<String, (Option<u64>, Option<u64>)> = self
            .git(&["diff", "--numstat", "-z", "--no-renames", before, after], None)?
            .split('\0')
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let (added, removed, path) = (parts.next()?, parts.next()?, parts.next()?);
                Some((path.to_string(), (added.parse().ok(), removed.parse().ok())))
            })
            .collect();
        for file in &mut files {
            if let Some((added, removed)) = counts.get(&file.path) {
                file.added = *added;
                file.removed = *removed;
            }
        }
        Ok(files)
    }

    /// The changes between two snapshots as a patch, cut short when it is very long.
    pub fn patch(&self, before: &str, after: &str) -> Result<String, WorkspaceError> {
        check(before)?;
        check(after)?;
        let mut patch = self.git(&["diff", "--no-renames", "--no-color", "--no-ext-diff", before, after], None)?;
        if patch.len() > MOST_PATCH {
            let mut cut = MOST_PATCH;
            while !patch.is_char_boundary(cut) {
                cut -= 1;
            }
            patch.truncate(cut);
            patch.push_str("\n… (the rest is too long to show)\n");
        }
        Ok(patch)
    }

    /// Takes back what changed from `before` to `after`, and nothing else.
    pub fn undo(&self, before: &str, after: &str) -> Result<Restored, WorkspaceError> {
        let lock = self.lock();
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let turn = self.raw_changes(before, after)?;
        let now = self.snapshot_locked("before undo")?;
        let changed_since: HashSet<String> = self.raw_changes(after, &now)?.into_iter().map(|c| c.path).collect();

        let mut restored = Restored { undo_point: now, ..Default::default() };
        let mut bring_back = Vec::new();
        for change in turn {
            let nested = change.old_mode == NESTED_REPO || change.new_mode == NESTED_REPO;
            if nested || changed_since.contains(&change.path) || !self.safe_to_touch(&change) {
                restored.kept.push(change.path);
            } else if change.status == 'A' {
                std::fs::remove_file(self.folder.join(&change.path))?;
                restored.files.push(change.path);
            } else {
                bring_back.push(change.path);
            }
        }
        if !bring_back.is_empty() {
            let list = bring_back.join("\0");
            self.git(
                &["checkout", "-q", before, "--pathspec-from-file=-", "--pathspec-file-nul"],
                Some(list.as_bytes()),
            )?;
            restored.files.append(&mut bring_back);
        }
        restored.files.sort();
        Ok(restored)
    }

    /// The path is made of plain names, no folder on the way is a link or a file, and a file that
    /// the turn deleted has not come back in a form the snapshots leave out.
    fn safe_to_touch(&self, change: &RawChange) -> bool {
        let relative = Path::new(&change.path);
        if !relative.components().all(|c| matches!(c, Component::Normal(_))) {
            return false;
        }
        let mut at = self.folder.clone();
        for part in relative.parent().into_iter().flat_map(Path::components) {
            at.push(part);
            match std::fs::symlink_metadata(&at) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return false,
                Err(_) => break,
            }
        }
        change.status != 'D' || std::fs::symlink_metadata(self.folder.join(relative)).is_err()
    }

    /// One lock for each repository: two chats of a bot can end a turn at the same moment.
    fn lock(&self) -> Arc<Mutex<()>> {
        static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
        let mut all = LOCKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(all.entry(self.repo.clone()).or_default())
    }

    fn snapshot_locked(&self, label: &str) -> Result<String, WorkspaceError> {
        self.ready()?;
        self.git(&["add", "-A", "."], None)?;
        self.git(&["commit", "-q", "--allow-empty", "--no-verify", "-m", label], None)?;
        Ok(self.git(&["rev-parse", "HEAD"], None)?.trim().to_string())
    }

    fn ready(&self) -> Result<(), WorkspaceError> {
        if !self.repo.join("HEAD").exists() {
            std::fs::create_dir_all(&self.repo)?;
            self.git(&["init", "-q"], None)?;
        }
        // Written each time, so a newer list reaches older repositories.
        let info = self.repo.join("info");
        std::fs::create_dir_all(&info)?;
        std::fs::write(info.join("exclude"), EXCLUDES)?;
        std::fs::write(info.join("attributes"), ATTRIBUTES)?;
        // Left by a Catbot that was closed in the middle of a snapshot.
        let left_over = self.repo.join("index.lock");
        let old = std::fs::metadata(&left_over)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(600)));
        if old {
            let _ = std::fs::remove_file(left_over);
        }
        Ok(())
    }

    fn raw_changes(&self, before: &str, after: &str) -> Result<Vec<RawChange>, WorkspaceError> {
        check(before)?;
        check(after)?;
        let out = self.git(&["diff", "--raw", "-z", "--no-renames", before, after], None)?;
        let mut parts = out.split('\0');
        let mut changes = Vec::new();
        // ":<old mode> <new mode> <old id> <new id> <status>", then the path.
        while let (Some(head), Some(path)) = (parts.next(), parts.next()) {
            let fields: Vec<&str> = head.trim_start_matches(':').split(' ').collect();
            let [old_mode, new_mode, _, _, status] = fields[..] else { continue };
            changes.push(RawChange {
                path: path.to_string(),
                old_mode: old_mode.into(),
                new_mode: new_mode.into(),
                status: status.chars().next().unwrap_or('M'),
            });
        }
        Ok(changes)
    }

    fn git(&self, args: &[&str], input: Option<&[u8]>) -> Result<String, WorkspaceError> {
        let mut command = Command::new("git");
        // Whatever git settings Catbot was started with must not redirect these calls.
        let inherited: Vec<OsString> =
            std::env::vars_os().map(|(k, _)| k).filter(|k| k.to_string_lossy().starts_with("GIT_")).collect();
        for key in inherited {
            command.env_remove(key);
        }
        let nowhere = if cfg!(windows) { "NUL" } else { "/dev/null" };
        command
            .args(["-c", "core.autocrlf=false", "-c", "core.quotepath=false", "-c", "commit.gpgsign=false"])
            .args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", "-c", "advice.addEmbeddedRepo=false"])
            .args(["-c", "user.name=Catbot", "-c", "user.email=catbot@localhost"])
            .args(args)
            .env("GIT_DIR", &self.repo)
            .env("GIT_WORK_TREE", &self.folder)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", nowhere)
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .current_dir(&self.folder)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().map_err(|e| WorkspaceError::Git(format!("git isn't available ({e})")))?;
        if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(bytes)?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(WorkspaceError::Git(String::from_utf8_lossy(&out.stderr).trim().to_string()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// Only full snapshot ids reach git, never other revision words.
fn check(id: &str) -> Result<(), WorkspaceError> {
    if id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        Ok(())
    } else {
        Err(WorkspaceError::Git("not a checkpoint".into()))
    }
}
