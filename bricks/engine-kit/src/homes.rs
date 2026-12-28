//! Where things are: Catbot's folder, the person's home, and the programs on this computer.
//! Everything that would read the person's home gets it from here, so a test passes its own.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Homes {
    /// Catbot's own folder.
    pub catbot: PathBuf,
    /// The person's home folder.
    pub user: PathBuf,
    /// Programs the person pointed Catbot to, by AI.
    pub programs: BTreeMap<String, PathBuf>,
    /// Whether this computer's environment counts (`CODEX_HOME`, `PATH`…).
    environment: bool,
}

impl Homes {
    /// This computer's.
    pub fn here(catbot: impl Into<PathBuf>) -> Self {
        let user = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| ".".into());
        Self { catbot: catbot.into(), user, programs: BTreeMap::new(), environment: true }
    }

    /// Only these folders: the environment is not read.
    pub fn at(catbot: impl Into<PathBuf>, user: impl Into<PathBuf>) -> Self {
        Self { catbot: catbot.into(), user: user.into(), programs: BTreeMap::new(), environment: false }
    }

    /// A variable of this computer's environment, when it counts and isn't empty.
    pub fn var(&self, name: &str) -> Option<OsString> {
        self.environment.then(|| std::env::var_os(name)).flatten().filter(|v| !v.is_empty())
    }

    fn folder(&self, variable: &str, usual: &str) -> PathBuf {
        self.var(variable).map(PathBuf::from).unwrap_or_else(|| self.user.join(usual))
    }

    pub fn claude(&self) -> PathBuf {
        self.folder("CLAUDE_CONFIG_DIR", ".claude")
    }
    pub fn codex(&self) -> PathBuf {
        self.folder("CODEX_HOME", ".codex")
    }
    pub fn grok(&self) -> PathBuf {
        self.folder("GROK_HOME", ".grok")
    }
    pub fn pi(&self) -> PathBuf {
        self.folder("PI_CODING_AGENT_DIR", ".pi/agent")
    }
    pub fn config(&self) -> PathBuf {
        self.folder("XDG_CONFIG_HOME", ".config")
    }

    /// What Catbot keeps for one AI program: downloads, its profile, its lists.
    pub fn agent(&self, engine_id: &str) -> PathBuf {
        self.catbot.join("agents").join(engine_id)
    }

    /// The folders installers put programs in, besides the PATH: an app started from the desktop
    /// often has a short PATH that leaves them out.
    fn tool_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = [".local/bin", ".npm-global/bin", "bin", ".bun/bin", ".cargo/bin"].iter().map(|d| self.user.join(d)).collect();
        if let Ok(versions) = std::fs::read_dir(self.user.join(".nvm/versions/node")) {
            let mut found: Vec<PathBuf> = versions.flatten().map(|e| e.path().join("bin")).filter(|p| p.is_dir()).collect();
            found.sort_by_key(|p| version_of(p));
            dirs.extend(found.pop());
        }
        dirs.extend(self.var("APPDATA").map(|a| PathBuf::from(a).join("npm")));
        if self.environment && cfg!(target_os = "macos") {
            dirs.extend(["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
        } else if self.environment && !cfg!(windows) {
            dirs.extend(["/usr/local/bin", "/usr/bin"].map(PathBuf::from));
        }
        dirs
    }

    fn search(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self.var("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        for dir in self.tool_dirs() {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        dirs
    }

    /// The PATH for a program Catbot starts.
    pub fn tool_path(&self) -> OsString {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        dirs.extend(self.tool_dirs().into_iter().filter(|d| d.is_dir()));
        std::env::join_paths(dirs).unwrap_or_default()
    }

    pub fn find_program(&self, program: &str) -> Option<PathBuf> {
        if program.is_empty() {
            return None;
        }
        let given = Path::new(program);
        if given.is_absolute() {
            return given.is_file().then(|| given.to_path_buf());
        }
        let names: Vec<String> = if cfg!(windows) { ["exe", "cmd", "bat"].iter().map(|x| format!("{program}.{x}")).collect() } else { vec![program.into()] };
        self.search().iter().flat_map(|dir| names.iter().map(move |n| dir.join(n))).find(|p| p.is_file())
    }

    /// The program the person or the environment (`CATBOT_AGENT_<ID>`) names for an AI. A path that
    /// isn't there counts as not installed: another copy isn't used behind the person's back.
    pub fn named_program(&self, engine_id: &str) -> Option<Option<PathBuf>> {
        let variable = format!("CATBOT_AGENT_{}", engine_id.to_uppercase().replace('-', "_"));
        let named = self.var(&variable).map(PathBuf::from).or_else(|| self.programs.get(engine_id).cloned())?;
        Some(named.is_file().then_some(named))
    }
}

/// `…/v22.11.0/bin` → (22, 11, 0), to find the newest.
fn version_of(bin: &Path) -> (u32, u32, u32) {
    let name = bin.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or_default();
    let mut parts = name.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_node_wins_and_a_missing_named_program_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        for v in ["v9.99.0", "v22.11.0"] {
            let bin = dir.path().join(".nvm/versions/node").join(v).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("codex"), v).unwrap();
        }
        let mut homes = Homes::at(dir.path().join("catbot"), dir.path());
        if !cfg!(windows) {
            assert!(homes.find_program("codex").unwrap().to_string_lossy().contains("v22.11.0"));
        }
        assert!(homes.named_program("codex").is_none());
        homes.programs.insert("codex".into(), dir.path().join("gone"));
        assert_eq!(homes.named_program("codex"), Some(None));
    }
}
