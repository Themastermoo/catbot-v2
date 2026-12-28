//! What each bot may reach: folders, notes, and what it is told about them. It joins the bots'
//! settings (`chat-hub`) to the bricks that keep the rules.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use chat_hub::{BotProfile, BotTeam, SqliteChatHub};
use markdown_browser::PinnedRoot;
use memory_index::map::{Depth, map_section};
use memory_index::vault::{self, NoteOwner};
use memory_index::{CODEX_BANK, MemoryAccess, MemoryReaders};
use project_hub::SqliteProjectHub;
use project_port::ProjectRecord;
use turn_port::ToolContext;
use workspace_tools::{BotFolders, Folders};

use crate::assembly::validate_codex_root_with_starter;

/// Folders in Catbot's own home that a bot may meet. The rest (keys, the database) is hidden even
/// from a bot whose folder holds all of it.
const NOT_SECRET: &[&str] = &["bots", "memory", "assets", "pages", "VaultCodex"];

/// Pinned Codex root handed to [`BotAccess`] and re-verified on every access (`M2`, `M3`).
#[derive(Debug, Clone)]
pub struct PinnedCodex {
    pub pinned: PinnedRoot,
    pub is_own_starter: bool,
    pub starter_id: Option<String>,
    pub home_dir: PathBuf,
    pub memory_vault: Option<PathBuf>,
    pub user_home: Option<PathBuf>,
}

impl PinnedCodex {
    /// Re-verifies that the registered Codex root is still the exact same non-symlink directory
    /// (canonical path + Unix device/inode) AND still passes [`validate_codex_root_with_starter`].
    pub fn verify(&self) -> Result<PathBuf, String> {
        let canon = self
            .pinned
            .verify()
            .map_err(|e| format!("Codex root failed identity check: {e}"))?;
        validate_codex_root_with_starter(
            &self.pinned.original_path,
            &self.home_dir,
            self.memory_vault.as_deref(),
            self.user_home.as_deref(),
            self.is_own_starter,
            self.starter_id.as_deref(),
        )?;
        Ok(canon.to_path_buf())
    }
}

pub struct BotAccess {
    pub hub: Arc<SqliteChatHub>,
    pub projects: Arc<SqliteProjectHub>,
    pub home: PathBuf,
    /// Catbot's own address, as a command would name it.
    pub own_door: String,
    pub codex: RwLock<Option<PinnedCodex>>,
    pub vault: Option<PathBuf>,
}

fn owner(bot: &BotProfile) -> NoteOwner {
    NoteOwner { name: bot.name.clone(), instructions: bot.instructions.clone() }
}

impl BotAccess {
    /// Returns the verified canonical Codex path, or `None` if no Codex is active or the
    /// registered Codex root was replaced/tampered with (`M2`, `M3`).
    pub fn codex_path(&self) -> Option<PathBuf> {
        let guard = self.codex.read().unwrap();
        let entry = guard.as_ref()?;
        match entry.verify() {
            Ok(p) => Some(p),
            Err(err) => {
                eprintln!(
                    "catbot: refusing Codex access at {}: {err}",
                    entry.pinned.original_path.display()
                );
                None
            }
        }
    }

    pub fn set_codex(&self, next: Option<PinnedCodex>) {
        *self.codex.write().unwrap() = next;
    }

    fn codex_for(&self, bot: &BotProfile) -> Option<PathBuf> {
        self.codex_path().filter(|c| bot.codex_access && c.is_dir())
    }

    fn vault(&self) -> Option<&Path> {
        self.vault.as_deref().filter(|v| v.is_dir())
    }

    fn team_of(&self, bot: &BotProfile) -> Option<BotTeam> {
        let id = bot.team_id.as_deref()?;
        self.hub.list_teams().ok()?.into_iter().find(|t| t.team_id == id)
    }

    /// Ensures `Departments/<team>.md` exists in the memory vault and returns its relative path.
    pub fn ensure_team_note(&self, team_name: &str, instructions: &str) -> Result<String, String> {
        let dir = self.vault().ok_or_else(|| "No memory vault is set up.".to_string())?;
        vault::ensure_team_note(dir, team_name, instructions).map_err(|e| format!("Could not prepare team note: {e}"))
    }

    /// Moves `Departments/<old>.md` to `Departments/<new>.md` when a team is renamed.
    pub fn team_renamed(&self, old_name: &str, new_name: &str) -> Result<(), String> {
        if let Some(dir) = self.vault().filter(|_| old_name != new_name) {
            vault::rename_team_note(dir, old_name, new_name)
                .map_err(|e| format!("Could not rename team note: {e}"))?;
        }
        Ok(())
    }

    fn projects_of(&self, bot: &BotProfile) -> (Vec<ProjectRecord>, Vec<ProjectRecord>) {
        let teams: Vec<String> = bot.team_id.clone().into_iter().collect();
        let all = self.projects.list_projects().unwrap_or_default();
        all.into_iter().partition(|p| p.has_bot_access(&bot.bot_id, &teams))
    }

    /// The folder of a file on the Asset Bus.
    pub fn asset_folder(&self, asset_id: uuid::Uuid) -> PathBuf {
        self.home.join("assets").join(asset_id.to_string())
    }

    /// Resolves the allowed [`Folders`] for a bot (`REQ-CXS-042`, `M4(d)`).
    ///
    /// - Catbot's built-in `WorkspaceToolProvider` calls `BotFolders::folders` on every tool call,
    ///   so tool calls after a Codex switch immediately see the new Codex root and stop seeing the
    ///   old one.
    /// - External account engines call [`engine_folders`] once when a turn starts, so an
    ///   already-launched external process keeps its launch folders until the next turn.
    pub fn folders_of(&self, bot: &BotProfile, ctx: &ToolContext) -> Folders {
        let mut roots = vec![ctx.workspace_dir.clone()];
        roots.extend(self.vault().map(Path::to_path_buf));
        roots.extend(self.codex_for(bot));
        let mut read_only = Vec::new();
        for extra in &bot.extra_folders {
            if extra.mode.eq_ignore_ascii_case("write") { roots.push(extra.path.clone()) } else { read_only.push(extra.path.clone()) }
        }
        roots.extend(self.projects_of(bot).0.into_iter().map(|p| p.root_path));
        // The files attached in this chat, and no other chat's.
        let attached = ctx.thread_id.and_then(|t| self.hub.thread_assets(t).ok()).unwrap_or_default();
        read_only.extend(attached.into_iter().map(|id| self.asset_folder(id)));

        let mut hidden = Vec::new();
        if let Some(vault) = self.vault() {
            let my_teams: Vec<String> = self.team_of(bot).into_iter().map(|t| t.name).collect();
            hidden.extend(vault::hidden_from(vault, &vault::note_name(&bot.name), &my_teams));
        }
        if let Some(codex) = self.codex_path() {
            if !bot.codex_access && !ctx.workspace_dir.starts_with(&codex) {
                hidden.push(codex.clone());
            }
            // Hide the starter ownership marker from all bot workspace tools so bots cannot
            // read or corrupt it (Round-3 Item 2(a)).
            hidden.push(codex.join(codex_starter::OWNER_MARKER));
        }
        hidden.push(
            codex_starter::expected_own_dir(&self.home).join(codex_starter::OWNER_MARKER),
        );
        if let Ok(entries) = std::fs::read_dir(&self.home) {
            hidden.extend(entries.flatten().filter(|e| !NOT_SECRET.iter().any(|n| e.file_name() == *n)).map(|e| e.path()));
        }
        Folders { folder: ctx.workspace_dir.clone(), roots, read_only, hidden, each_time: vec![self.own_door.clone()], mode: bot.approval_mode.clone() }
    }

    /// The same for an account program, which opens files itself and knows no hidden ones: of the
    /// memory vault it gets only the shared notes. Its own are reached with Catbot's tools.
    pub fn engine_folders(&self, bot: &BotProfile, ctx: &ToolContext) -> engine_port::Folders {
        let own = self.folders_of(bot, ctx);
        let vault = self.vault();
        let writable = own.roots.iter().skip(1).map(|root| match vault {
            Some(vault) if root == vault => vault.join("Projects"),
            _ => root.clone(),
        });
        engine_port::Folders { workspace: own.folder.clone(), writable: writable.filter(|p| p.is_dir()).collect(), read_only: own.read_only }
    }

    /// What a bot is told besides its own instructions.
    pub fn told(&self, bot: &BotProfile, whole: bool) -> String {
        let depth = if whole { Depth::Notes } else { Depth::Folders };
        let mut text = String::new();
        let list = |write: bool| -> String {
            let of = bot.extra_folders.iter().filter(|f| f.mode.eq_ignore_ascii_case("write") == write);
            of.map(|f| f.path.display().to_string()).collect::<Vec<_>>().join(", ")
        };
        let (read, write) = (list(false), list(true));
        if !read.is_empty() {
            text.push_str(&format!("\n\nYou may also read {read}, but never change anything there: Catbot refuses it."));
        }
        if !write.is_empty() {
            text.push_str(&format!("\n\nYou may also read and change files in {write}."));
        }
        let projects: Vec<String> = self.projects_of(bot).0.iter().map(|p| format!("{} (id {}) in {}", p.name, p.project_id, p.root_path.display())).collect();
        if !projects.is_empty() {
            text.push_str(&format!("\n\nYour projects: {}.", projects.join("; ")));
        }
        let team = self.team_of(bot);
        if let Some(team) = &team {
            let names: std::collections::HashMap<String, String> = self
                .hub
                .list_bots()
                .unwrap_or_default()
                .into_iter()
                .map(|b| (b.bot_id, b.name))
                .collect();
            let who = |id: &str| match names.get(id) {
                Some(name) if !name.is_empty() => format!("{name} (@{id})"),
                _ => format!("@{id}"),
            };
            let mut parts = vec![format!("Your team: {}.", team.name)];
            if let Some(chief_id) = team.chief_bot_id.as_deref() {
                if chief_id == bot.bot_id {
                    parts.push("You lead this team.".into());
                } else {
                    parts.push(format!("Lead: {}.", who(chief_id)));
                }
            }
            let peers: Vec<String> = team.members.iter().filter(|m| m.as_str() != bot.bot_id).map(|m| who(m)).collect();
            if !peers.is_empty() {
                parts.push(format!("Teammates: {}.", peers.join(", ")));
            }
            if let Some(dir) = self.vault() {
                let _ = vault::ensure_team_note(dir, &team.name, &team.instructions);
                parts.push(format!("Shared note: {}.", vault::team_note(&team.name)));
            }
            if !team.instructions.trim().is_empty() {
                parts.push(format!("Instructions: {}", team.instructions.trim()));
            }
            text.push_str("\n\n");
            text.push_str(&parts.join(" "));
        }
        let codex = self.codex_for(bot);
        if let Some(ref codex) = codex {
            text.push_str(&format!(
                "\n\nCodex, the shared memory of all the person's bots, is an Obsidian vault of Markdown notes at {}. When a question is \
                 about the person, their projects or earlier decisions, look there: the map below says what's where, so open only the \
                 notes the question needs. When you learn something durable that future bots should know, add or update a note there: \
                 follow the vault's structure and naming, and link related notes with [[wikilinks]]. Say briefly what you're saving \
                 there and why. Never put passwords, keys or other secrets in it. Before you write or change a Codex note, read the \
                 vault's AGENTS.md if it has one, and follow it.",
                codex.display()
            ));
            text.push_str(&map_section("Codex", codex, depth, None, &[]));
        }
        if let Some(dir) = self.vault() {
            let me = owner(bot);
            let _ = vault::ensure_bot_note(dir, &me);
            text.push_str(&vault::prompt(dir, &me, team.as_ref().map(|t| t.name.as_str()), codex.is_some() && vault::has_codex(dir), depth));
            if whole {
                text.push_str("\nYour own note, journal, and team note are private. Read and write them with Catbot's tools (read_file, write_file, edit_file), not your own.");
            }
        }
        text
    }

    /// Keeps the bot's note with the bot when its name changes.
    pub fn renamed(&self, before: &BotProfile, after: &BotProfile) -> Result<(), String> {
        if let Some(dir) = self.vault().filter(|_| before.name != after.name) {
            vault::rename_bot(dir, &owner(before), &owner(after))
                .map_err(|e| format!("Could not rename bot note: {e}"))?;
        }
        Ok(())
    }
}

impl BotFolders for BotAccess {
    fn folders(&self, ctx: &ToolContext) -> Option<Folders> {
        self.hub.get_bot(&ctx.bot_id).ok().map(|bot| self.folders_of(&bot, ctx))
    }
}

impl MemoryReaders for BotAccess {
    fn access(&self, bot_id: &str) -> Option<MemoryAccess> {
        let bot = self.hub.get_bot(bot_id).ok()?;
        let mut denied: Vec<String> = self.projects_of(&bot).1.iter().map(|p| format!("project:{}", p.project_id)).collect();
        if !bot.codex_access || self.codex_path().is_none() {
            denied.push(CODEX_BANK.into());
        }
        let team_notes: Vec<String> = self.team_of(&bot).into_iter().map(|t| t.name).collect();
        Some(MemoryAccess {
            bot_id: bot.bot_id,
            note_name: vault::note_name(&bot.name),
            teams: bot.team_id.into_iter().collect(),
            team_notes,
            denied_banks: denied,
        })
    }
}
