//! Which folders a bot may use, and where a path it gives really leads.
//!
//! A path outside the bot's folders is refused at every approval level, and so is one that leads
//! outside through a link. A read-only folder inside a writable one stays read-only.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// Where a bot may work, and how freely.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Folders {
    /// Its own folder: relative paths start here, and commands run here.
    pub folder: PathBuf,
    /// Every folder it may read and write, its own first.
    pub roots: Vec<PathBuf>,
    /// Folders it may read but never change, at any approval level.
    pub read_only: Vec<PathBuf>,
    /// Files and folders it may not even read, wherever they are (another bot's own notes).
    pub hidden: Vec<PathBuf>,
    /// Words that make a command ask every time, at any approval level: Catbot's own address.
    pub each_time: Vec<String>,
    /// `default`, `acceptEdits`, `auto`, `plan` or `bypassPermissions`, as it is set now.
    pub mode: String,
}

/// The hidden places, with links followed.
pub(crate) struct Hider(HashSet<PathBuf>);

impl Hider {
    /// `real` is a path with its links followed.
    pub fn hides(&self, real: &Path) -> bool {
        !self.0.is_empty() && real.ancestors().any(|at| self.0.contains(at))
    }
}

impl Folders {
    /// A path the bot gave, made absolute and checked to be inside the folders it may change
    /// (links followed, also those whose target does not exist yet).
    pub fn resolve(&self, given: &str) -> Result<PathBuf, String> {
        let (path, real) = self.locate(given)?;
        if inside(&real, &self.read_only) {
            return Err(format!("{} is in a read-only folder: you can read it but not change it.", given.trim()));
        }
        if inside(&real, &self.roots) { Ok(path) } else { Err(self.outside(given)) }
    }

    /// Like [`resolve`](Self::resolve), for reading: the read-only folders count too.
    pub fn resolve_read(&self, given: &str) -> Result<PathBuf, String> {
        let (path, real) = self.locate(given)?;
        if inside(&real, &self.roots) || inside(&real, &self.read_only) { Ok(path) } else { Err(self.outside(given)) }
    }

    /// For a walk over many files: what is hidden, looked up once.
    pub(crate) fn hider(&self) -> Hider {
        Hider(self.hidden.iter().filter_map(|p| p.canonicalize().ok()).collect())
    }

    /// Whether a command names a read-only or a hidden place (as given, with links followed, or
    /// from the home folder), or something it is asked about every time. It looks at the words
    /// only: a script can still get there.
    pub fn names_guarded(&self, command: &str) -> bool {
        let home = std::env::var("HOME").unwrap_or_default();
        self.each_time.iter().any(|w| command.contains(w.as_str()))
            || self.read_only.iter().chain(&self.hidden).any(|root| {
                let given = root.to_string_lossy().trim_end_matches('/').to_string();
                let real = root.canonicalize().map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
                let short = given.strip_prefix(home.trim_end_matches('/')).filter(|rest| !home.is_empty() && rest.starts_with('/'));
                [given.as_str(), real.as_str()].iter().any(|p| p.len() > 1 && command.contains(p))
                    || short.is_some_and(|rest| ["~", "$HOME", "${HOME}"].iter().any(|h| command.contains(&format!("{h}{rest}"))))
            })
    }

    /// The path made absolute and tidied, and where it really leads.
    fn locate(&self, given: &str) -> Result<(PathBuf, PathBuf), String> {
        let given = given.trim();
        if given.is_empty() {
            return Err("give a path".into());
        }
        let raw = Path::new(given);
        let joined = if raw.is_absolute() { raw.to_path_buf() } else { self.folder.join(raw) };
        let path = tidy(&joined);
        let real = real_path(&path)?;
        if inside(&real, &self.hidden) {
            return Err(self.outside(given));
        }
        Ok((path, real))
    }

    fn outside(&self, given: &str) -> String {
        let mut words = format!("{} is outside your folders; you can only use {}", given.trim(), self.roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", "));
        if !self.read_only.is_empty() {
            words.push_str(&format!(", and read {}", self.read_only.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ")));
        }
        words.push('.');
        words
    }
}

/// Whether `real` (links already followed) is in one of `roots`.
fn inside(real: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().filter_map(|root| root.canonicalize().ok()).any(|root| real.starts_with(&root))
}

/// `a/./b/../c` → `a/c`, without touching the disk.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolves every symlink component along `path`, including dangling symlinks whose target does
/// not exist yet, with a hop cap to prevent symlink loops.
fn real_path(path: &Path) -> Result<PathBuf, String> {
    const MAX_SYMLINKS: usize = 40;
    let mut current = path.to_path_buf();
    let mut hops = 0usize;
    loop {
        let mut resolved = PathBuf::new();
        let parts: Vec<_> = current.components().collect();
        let mut expanded = None;
        for (idx, part) in parts.iter().enumerate() {
            match part {
                Component::Prefix(p) => resolved.push(p.as_os_str()),
                Component::RootDir => resolved.push(part.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::Normal(seg) => {
                    resolved.push(seg);
                    if let Ok(meta) = std::fs::symlink_metadata(&resolved)
                        && meta.file_type().is_symlink()
                    {
                        hops += 1;
                        if hops > MAX_SYMLINKS {
                            return Err("path has too many symbolic links".into());
                        }
                        let target = std::fs::read_link(&resolved).map_err(|e| format!("couldn't follow link: {e}"))?;
                        let mut next = if target.is_absolute() {
                            target
                        } else {
                            resolved.parent().unwrap_or_else(|| Path::new("")).join(target)
                        };
                        for rest in &parts[idx + 1..] {
                            next.push(rest.as_os_str());
                        }
                        expanded = Some(next);
                        break;
                    }
                }
            }
        }
        match expanded {
            Some(next) => current = next,
            None => return Ok(resolved),
        }
    }
}
