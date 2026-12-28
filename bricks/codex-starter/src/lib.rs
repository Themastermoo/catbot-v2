//! Starter Codex resolver and vault initializer (`codex.starter/v1`).
//!
//! - [`resolve`] is pure: it inspects inputs and checks directory presence without writing files.
//! - [`prepare`] creates missing starter folders and files, never modifying or deleting anything
//!   that already exists.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONTRACT: &str = "codex.starter/v1";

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

/// Files created by [`prepare`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub written: Vec<PathBuf>,
}

/// Port trait for brick substitution (spec §5.1, §7).
pub trait CodexStarterPort: Send + Sync {
    fn resolve(&self, inputs: &ResolveInputs) -> CodexChoice;
    fn prepare(&self, dir: &Path) -> io::Result<Report>;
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
}

/// Resolves which Codex folder to use in fixed precedence order (`REQ-CXS-001`..`REQ-CXS-013`):
/// 1. `CATBOT_CODEX` (`off` disables Codex; any other non-empty path uses that folder)
/// 2. Saved path from an earlier start (`Own` is recreated if missing; user folder missing -> None + notice)
/// 3. `~/VaultCodex` if that folder exists
/// 4. Catbot's own starter folder at `<home_dir>/VaultCodex`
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

    if let Some(saved) = &inputs.saved {
        match saved.source {
            CodexSource::Own => {
                return CodexChoice {
                    path: Some(saved.path.clone()),
                    source: CodexSource::Own,
                    missing_saved: None,
                };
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

    CodexChoice {
        path: Some(inputs.home_dir.join("VaultCodex")),
        source: CodexSource::Own,
        missing_saved: None,
    }
}

/// Writes missing starter folders and files under `dir`. Never modifies or deletes existing files.
pub fn prepare(dir: &Path) -> io::Result<Report> {
    std::fs::create_dir_all(dir)?;
    for folder in STARTER_FOLDERS {
        std::fs::create_dir_all(dir.join(folder))?;
    }

    let mut report = Report::default();
    for &(rel, content) in STARTER_FILES {
        let target = dir.join(rel);
        if target.symlink_metadata().is_ok() {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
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
                // Word-boundary check for short tokens (e.g. 3-letter usernames) to avoid false
                // positives inside normal English words, and substring check for paths/longer names.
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
}
