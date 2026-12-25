//! Written skills: instructions for doing one kind of job well, in the open Agent Skills format
//! (a folder with a `SKILL.md`: YAML `name` and `description`, then the instructions).
//!
//! The folders are the library; the table says which are on and which bots use them. A folder
//! with no row was put there by something else, so it is off until the person switches it on.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;
use sql_ledger::SqlLedger;

const NAME_MAX: usize = 64;
const DESCRIPTION_MAX: usize = 1024;
pub(crate) const FILE_MAX: usize = 256 * 1024;
/// The most files one imported folder may bring.
const MOST_FILES: usize = 500;
/// Commands the composer already has, which no skill may be called.
const TAKEN: [&str; 1] = ["image"];

/// A skill in the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WrittenSkill {
    pub name: String,
    pub description: String,
    pub body: String,
    pub enabled: bool,
    /// Where it came from: "you", a bot's id, a link or a folder.
    pub source: String,
    pub bot_ids: Vec<String>,
}

pub(crate) struct Parsed {
    pub name: String,
    pub description: String,
    pub body: String,
}

/// The spec's rule: lowercase letters and digits with single hyphens. It's also what keeps a
/// name from reaching outside the library (no dots, no slashes).
pub(crate) fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name.split('-').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
}

/// Reads a SKILL.md.
pub(crate) fn parse(text: &str) -> Result<Parsed, String> {
    if text.len() > FILE_MAX {
        return Err("that SKILL.md is too big".into());
    }
    let text = text.trim_start_matches('\u{feff}').trim();
    let rest = text.strip_prefix("---").ok_or("a SKILL.md starts with its name and description between --- lines")?;
    let end = rest.find("\n---").ok_or("the YAML at the top isn't closed with ---")?;
    let head: Value = serde_yaml_ng::from_str(&rest[..end]).map_err(|e| format!("the YAML at the top doesn't read: {e}"))?;
    let name = head["name"].as_str().map(str::trim).unwrap_or_default().to_string();
    let description = head["description"].as_str().map(|d| d.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    if !is_name(&name) {
        return Err(format!("“{name}” isn't a skill name: lowercase letters, digits and single hyphens, at most {NAME_MAX}"));
    }
    if TAKEN.contains(&name.as_str()) {
        return Err(format!("/{name} is already one of Catbot's own commands"));
    }
    if description.is_empty() || description.len() > DESCRIPTION_MAX {
        return Err(format!("a skill needs a description of at most {DESCRIPTION_MAX} characters"));
    }
    let body = rest[end + 4..].trim_start_matches('-').trim().to_string();
    Ok(Parsed { name, description, body })
}

/// A GitHub page of a SKILL.md, or of the folder it's in, as the raw file.
fn raw_url(url: &str) -> String {
    let url = url.trim();
    let Some((repo, path)) = url.strip_prefix("https://github.com/").and_then(|rest| rest.split_once("/blob/").or_else(|| rest.split_once("/tree/"))) else {
        return url.to_string();
    };
    let path = path.trim_end_matches('/');
    let path = if path.ends_with(".md") { path.to_string() } else { format!("{path}/SKILL.md") };
    format!("https://raw.githubusercontent.com/{repo}/{path}")
}

/// Copies a folder, links left out, within the limits.
fn copy_dir(from: &Path, to: &Path, left: &mut usize) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("couldn't copy the skill: {e}");
    std::fs::create_dir_all(to).map_err(failed)?;
    for entry in std::fs::read_dir(from).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let kind = entry.file_type().map_err(failed)?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &to.join(entry.file_name()), left)?;
        } else if kind.is_file() {
            *left = left.checked_sub(1).ok_or(format!("that skill has more than {MOST_FILES} files"))?;
            std::fs::copy(entry.path(), to.join(entry.file_name())).map_err(failed)?;
        }
    }
    Ok(())
}

pub struct SkillLibrary {
    dir: PathBuf,
    ledger: Arc<Mutex<SqlLedger>>,
    http: reqwest::Client,
}

impl SkillLibrary {
    /// Give it the ledger only after `SqliteSkillsRunner::new`, which makes the tables of both.
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, dir: PathBuf, http: reqwest::Client) -> Self {
        Self { dir, ledger, http }
    }

    fn row(&self, name: &str) -> Result<Option<(bool, String, Vec<String>)>, String> {
        let guard = self.ledger.lock().unwrap();
        guard
            .connection()
            .query_row("SELECT enabled, source, bots_json FROM skills_library WHERE name = ?1", params![name], |r| {
                Ok((r.get::<_, i64>(0)? != 0, r.get(1)?, serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default()))
            })
            .optional()
            .map_err(|e| format!("couldn't read the skills: {e}"))
    }

    fn keep(&self, name: &str, enabled: bool, source: &str, bots: &[String]) -> Result<(), String> {
        self.ledger
            .lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT OR REPLACE INTO skills_library (name, enabled, source, bots_json) VALUES (?1, ?2, ?3, ?4)",
                params![name, enabled, source, serde_json::to_string(bots).unwrap_or_default()],
            )
            .map(|_| ())
            .map_err(|e| format!("couldn't save the skill: {e}"))
    }

    /// Every skill in the library, by name.
    pub fn list(&self) -> Vec<WrittenSkill> {
        let mut all: Vec<WrittenSkill> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let parsed = parse(&std::fs::read_to_string(entry.path().join("SKILL.md")).ok()?).ok()?;
                // The folder's name is what paths are made of, so the two must agree.
                if entry.file_name() != parsed.name.as_str() {
                    return None;
                }
                let (enabled, source, bot_ids) = self.row(&parsed.name).ok()?.unwrap_or((false, "found in the skills folder".into(), vec![]));
                Some(WrittenSkill { name: parsed.name, description: parsed.description, body: parsed.body, enabled, source, bot_ids })
            })
            .collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    pub fn get(&self, name: &str) -> Result<WrittenSkill, String> {
        self.list().into_iter().find(|s| s.name == name).ok_or_else(|| format!("there's no skill called {name}"))
    }

    /// The skills switched on for a bot.
    pub fn of_bot(&self, bot_id: &str) -> Vec<WrittenSkill> {
        let mut mine = self.list();
        mine.retain(|s| s.enabled && s.bot_ids.iter().any(|b| b == bot_id));
        mine
    }

    /// Saves a skill's text. A new one starts `enabled` or not; one that is there already keeps
    /// its switch and its bots, and is only written over with `replace`.
    pub fn save(&self, text: &str, source: &str, enabled: bool, replace: bool) -> Result<WrittenSkill, String> {
        let skill = parse(text)?;
        let folder = self.dir.join(&skill.name);
        if folder.join("SKILL.md").exists() && !replace {
            return Err(format!("there's already a skill called {}", skill.name));
        }
        std::fs::create_dir_all(&folder)
            .and_then(|_| std::fs::write(folder.join("SKILL.md"), text.trim_start_matches('\u{feff}').trim().to_string() + "\n"))
            .map_err(|e| format!("couldn't save the skill: {e}"))?;
        if self.row(&skill.name)?.is_none() {
            self.keep(&skill.name, enabled, source, &[])?;
        }
        self.get(&skill.name)
    }

    /// Brings in a skill from its link (a GitHub page of it works). Off until switched on.
    pub async fn import_link(&self, link: &str) -> Result<WrittenSkill, String> {
        if !link.trim().starts_with("https://") {
            return Err("skill links start with https://".into());
        }
        let answer = self.http.get(raw_url(link)).timeout(Duration::from_secs(20)).send().await.map_err(|e| format!("couldn't fetch it: {e}"))?;
        if !answer.status().is_success() {
            return Err(format!("couldn't fetch it: {}", answer.status()));
        }
        if answer.content_length().is_some_and(|n| n > FILE_MAX as u64) {
            return Err("that SKILL.md is too big".into());
        }
        let bytes = answer.bytes().await.map_err(|e| format!("couldn't fetch it: {e}"))?;
        let text = String::from_utf8(bytes.to_vec()).map_err(|_| "that link isn't a text file")?;
        self.save(&text, link.trim(), false, false)
    }

    /// Brings in a skill's whole folder: its SKILL.md and the files beside it, links left out.
    /// Off until switched on.
    pub fn import_folder(&self, from: &Path) -> Result<WrittenSkill, String> {
        let text = std::fs::read_to_string(from.join("SKILL.md")).map_err(|_| "that folder has no SKILL.md")?;
        let skill = parse(&text)?;
        let to = self.dir.join(&skill.name);
        if to.exists() {
            return Err(format!("there's already a skill called {}", skill.name));
        }
        if let Err(why) = copy_dir(from, &to, &mut { MOST_FILES }) {
            let _ = std::fs::remove_dir_all(&to);
            return Err(why);
        }
        self.save(&text, &from.display().to_string(), false, true)
    }

    /// Switches a skill on or off, and says which bots use it.
    pub fn change(&self, name: &str, enabled: Option<bool>, bot_ids: Option<Vec<String>>) -> Result<WrittenSkill, String> {
        let s = self.get(name)?;
        self.keep(name, enabled.unwrap_or(s.enabled), &s.source, &bot_ids.unwrap_or(s.bot_ids))?;
        self.get(name)
    }

    /// Changes a skill's text. Its name stays: other things point to it.
    pub fn rewrite(&self, name: &str, text: &str) -> Result<WrittenSkill, String> {
        let before = self.get(name)?;
        if parse(text)?.name != name {
            return Err("a skill's name can't change; add it as a new skill instead".into());
        }
        self.save(text, &before.source, before.enabled, true)
    }

    pub fn remove(&self, name: &str) -> Result<(), String> {
        self.get(name)?;
        std::fs::remove_dir_all(self.dir.join(name)).map_err(|e| format!("couldn't remove it: {e}"))?;
        self.ledger.lock().unwrap().connection().execute("DELETE FROM skills_library WHERE name = ?1", params![name]).map(|_| ()).map_err(|e| e.to_string())
    }

    /// What a bot's instructions say about its skills; nothing when it has none.
    pub fn instructions_for(&self, bot_id: &str) -> String {
        let mine = self.of_bot(bot_id);
        if mine.is_empty() {
            return String::new();
        }
        let lines: Vec<String> = mine.iter().map(|s| format!("- {}: {}", s.name, s.description)).collect();
        format!("You have skills: instructions for doing certain jobs well. When a job matches one, read it first with skill_read and follow it.\n{}", lines.join("\n"))
    }

    /// `/name request` at the start of a message runs one of the bot's skills: the words the bot
    /// reads instead. None for anything else, which stays as it is.
    pub fn command(&self, bot_id: &str, text: &str) -> Option<String> {
        let rest = text.trim_start().strip_prefix('/')?;
        let (name, request) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let name = name.trim_end_matches(|c: char| ".,;:!?".contains(c));
        if !is_name(name) || !self.of_bot(bot_id).iter().any(|s| s.name == name) {
            return None;
        }
        let ask = if request.trim().is_empty() { "Run it now.".to_string() } else { format!("The request: {}", request.trim()) };
        Some(format!("Use your skill “{name}” for this: read it with skill_read and follow it. {ask}"))
    }

    /// A skill's text for a bot, or one of the files beside it, never one outside its folder.
    pub(crate) fn read(&self, bot_id: &str, name: &str, file: &str) -> Result<String, String> {
        if !self.of_bot(bot_id).iter().any(|s| s.name == name) {
            return Err(format!("you have no skill called {name:?}"));
        }
        let folder = self.dir.join(name).canonicalize().map_err(|_| "that skill's folder is gone")?;
        let whole = file.is_empty() || file == "SKILL.md";
        let path = folder.join(if whole { "SKILL.md" } else { file }).canonicalize().map_err(|_| format!("the skill has no file {file:?}"))?;
        if !path.starts_with(&folder) || !path.is_file() {
            return Err(format!("the skill has no file {file:?}"));
        }
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > FILE_MAX as u64) {
            return Err(format!("{file} is too big to read here; it is at {}", path.display()));
        }
        let mut text = std::fs::read_to_string(&path).map_err(|_| format!("{file} isn't text; it is at {}", path.display()))?;
        if whole {
            let mut files = Vec::new();
            names_in(&folder, &folder, &mut files);
            if !files.is_empty() {
                text.push_str(&format!("\n\n(The skill's folder is {}. Beside this file it has: {}. Read one with skill_read's file.)", folder.display(), files.join(", ")));
            }
        }
        Ok(text)
    }
}

fn names_in(root: &Path, dir: &Path, into: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            names_in(root, &entry.path(), into);
        } else if kind.is_file()
            && into.len() < MOST_FILES
            && let Ok(name) = entry.path().strip_prefix(root)
            && name != Path::new("SKILL.md")
        {
            into.push(name.display().to_string());
        }
    }
    into.sort();
}
