//! Where a bot may read and write, links followed. Every file an AI program names goes through here.

use std::path::{Component, Path, PathBuf};

use engine_port::Folders;

/// The folders of one turn: the bot's own first, then the others it may change, then those it may
/// only read. One inside a writable folder stays read-only.
#[derive(Debug, Clone)]
pub struct Workspace {
    pub folder: PathBuf,
    pub roots: Vec<PathBuf>,
    pub read_only: Vec<PathBuf>,
}

impl Workspace {
    pub fn new(folders: &Folders) -> Self {
        let roots = std::iter::once(folders.workspace.clone()).chain(folders.writable.iter().cloned()).collect();
        Self { folder: folders.workspace.clone(), roots, read_only: folders.read_only.clone() }
    }

    /// A path to change, made absolute, when it is inside a folder the bot may change.
    pub fn resolve(&self, given: &str) -> Result<PathBuf, String> {
        let (_, real) = self.locate(given)?;
        if inside(&real, &self.read_only) {
            return Err(format!("{} is in a read-only folder: you can read it but not change it.", given.trim()));
        }
        // Where the links lead is what was checked, so that is what gets used.
        if inside(&real, &self.roots) { Ok(real) } else { Err(self.outside(given)) }
    }

    /// Like [`resolve`](Self::resolve), for reading: the read-only folders count too.
    pub fn resolve_read(&self, given: &str) -> Result<PathBuf, String> {
        let (_, real) = self.locate(given)?;
        if inside(&real, &self.roots) || inside(&real, &self.read_only) { Ok(real) } else { Err(self.outside(given)) }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside_even_through_links() {
        let dir = tempfile::tempdir().unwrap();
        let (own, notes, away) = (dir.path().join("own"), dir.path().join("own/notes"), dir.path().join("away"));
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::create_dir_all(&away).unwrap();
        let ws = Workspace::new(&Folders { workspace: own.clone(), writable: vec![], read_only: vec![notes.clone()] });
        assert!(ws.resolve("new.md").is_ok());
        assert!(ws.resolve("../away/x").is_err());
        assert!(ws.resolve(&notes.join("x").to_string_lossy()).is_err(), "read-only inside a writable folder");
        assert!(ws.resolve_read(&notes.join("x").to_string_lossy()).is_ok());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&away, own.join("link")).unwrap();
            std::os::unix::fs::symlink(away.join("not-there"), own.join("dangling")).unwrap();
            assert!(ws.resolve("link/x").is_err());
            assert!(ws.resolve("dangling").is_err(), "a link to a file that isn't there yet");
        }
    }
}
