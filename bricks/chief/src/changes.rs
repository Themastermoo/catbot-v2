//! Team changes: read, shown, approved, done, and undone.

use chrono::{SecondsFormat, Utc};
use crew_port::{one_line, short};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ToolContext};
use uuid::Uuid;

use crate::Chief;

/// The two answers on the card. A question with choices is never answered by an "Always allow".
const YES: &str = "Do it";
const NO: &str = "Leave it";

/// What the Chief can change about a bot. Its folders and tools are not here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSettings {
    pub name: String,
    pub title: String,
    pub instructions: String,
    pub engine_id: String,
    pub model: Option<String>,
    /// `plan`, `default`, `acceptEdits` or `bypassPermissions`.
    pub approval_mode: String,
    pub team_id: Option<String>,
    pub archived: bool,
}

/// The host joins this to the brick that keeps the bots.
pub trait TeamAdminPort: Send + Sync {
    fn settings(&self, bot_id: &str) -> Option<BotSettings>;
    /// Answers the new bot's id.
    fn create(&self, settings: &BotSettings) -> Result<String, String>;
    fn save(&self, bot_id: &str, settings: &BotSettings) -> Result<(), String>;
    /// Permanently removes a bot and its chats (files on disk stay untouched).
    fn delete_bot(&self, _bot_id: &str) -> Result<(), String> {
        Err("Deleting bots is not enabled on this host.".into())
    }
    /// Permanently removes a team (no bots are deleted).
    fn delete_team(&self, _team_id: &str) -> Result<(), String> {
        Err("Deleting teams is not enabled on this host.".into())
    }
    /// Whether there is an AI with this id.
    fn knows_engine(&self, engine_id: &str) -> bool;
    /// What a new bot gets when nothing is said about its AI.
    fn default_engine(&self) -> String;
}

/// A change that was made.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TeamChange {
    pub id: Uuid,
    pub at: String,
    pub title: String,
    pub lines: Vec<String>,
    pub bot_id: String,
    /// None: the bot was made by this change.
    pub before: Option<BotSettings>,
    pub after: BotSettings,
    pub undone: bool,
}

/// How freely a bot acts. None: a level that Catbot does not know, which nothing may set.
fn freedom(mode: &str) -> Option<u8> {
    Some(match mode {
        "plan" => 0,
        "default" => 1,
        "acceptEdits" => 2,
        "bypassPermissions" => 4,
        _ => return None,
    })
}

fn level_words(mode: &str) -> &'static str {
    match mode {
        "plan" => "plans only",
        "default" => "asks before it acts",
        "acceptEdits" => "edits files without asking",
        _ => "acts without asking",
    }
}

enum ReadyKind {
    SaveBot,
    DeleteBot,
    DeleteTeam { team_id: String },
}

struct Ready {
    kind: ReadyKind,
    title: String,
    lines: Vec<String>,
    bot_id: Option<String>,
    before: Option<BotSettings>,
    after: BotSettings,
}

impl Chief {
    /// Reads a proposal against the team as it is.
    fn ready(&self, me: &str, change: &Value) -> Result<Ready, String> {
        let crew = &self.inner.links.crew;
        let admin = &self.inner.admin;
        let word = |key: &str| change[key].as_str().map(str::trim).filter(|w| !w.is_empty());
        let action = word("action").unwrap_or_default();
        if action == "delete_team" {
            let team_q = word("team").ok_or("Say which team to delete.")?;
            let teams = crew.teams()?;
            let found = teams
                .iter()
                .find(|t| t.id == team_q || t.name.eq_ignore_ascii_case(team_q))
                .ok_or_else(|| format!("There is no team called {team_q}."))?;
            let lines = vec![
                format!("Team: {}", found.name),
                if found.members.is_empty() {
                    "It has no bots. Its shared instructions are deleted.".into()
                } else {
                    format!("No bot is deleted: {} bot(s) will move to Unassigned. Its shared instructions are deleted.", found.members.len())
                },
            ];
            return Ok(Ready {
                kind: ReadyKind::DeleteTeam { team_id: found.id.clone() },
                title: format!("Delete team {}", found.name),
                lines,
                bot_id: None,
                before: None,
                after: BotSettings {
                    name: found.name.clone(),
                    title: String::new(),
                    instructions: String::new(),
                    engine_id: admin.default_engine(),
                    model: None,
                    approval_mode: "default".into(),
                    team_id: Some(found.id.clone()),
                    archived: false,
                },
            });
        }
        let (bot_id, before) = if action == "create_bot" {
            (None, None)
        } else {
            let bot = crew.find(word("bot").ok_or("Say which bot.")?).ok_or("There is no bot with that name.")?;
            let settings = admin.settings(&bot.id).ok_or("There is no bot with that name.")?;
            (Some(bot.id), Some(settings))
        };
        let own = bot_id.as_deref() == Some(me);
        let mut after = before.clone().unwrap_or_else(|| BotSettings {
            name: String::new(),
            title: String::new(),
            instructions: String::new(),
            engine_id: admin.default_engine(),
            model: None,
            approval_mode: "default".into(),
            team_id: None,
            archived: false,
        });
        let mut lines = Vec::new();
        let title = match action {
            "create_bot" | "change_bot" => {
                if let Some(name) = word("name") {
                    let name = one_line(name);
                    if crew.bots().iter().any(|b| b.name.eq_ignore_ascii_case(&name) && Some(&b.id) != bot_id.as_ref()) {
                        return Err(format!("There is a bot called {name} already."));
                    }
                    lines.push(format!("Name: {name}"));
                    after.name = name;
                }
                if let Some(title) = word("title") {
                    after.title = one_line(title);
                    lines.push(format!("Title: {}", after.title));
                }
                if let Some(text) = word("instructions") {
                    // In full: the person says yes to all of it.
                    lines.push(format!("Instructions:\n{text}"));
                    after.instructions = text.into();
                }
                if let Some(ai) = word("ai") {
                    if !admin.knows_engine(ai) {
                        return Err(format!("Catbot does not know the AI \"{ai}\"."));
                    }
                    after.engine_id = ai.into();
                    after.model = None;
                    lines.push(format!("AI: {ai}"));
                }
                if let Some(model) = word("model") {
                    after.model = Some(model.into());
                    lines.push(format!("Model: {model}"));
                }
                if let Some(level) = word("approval") {
                    let now = before.as_ref().map_or("default", |b| b.approval_mode.as_str());
                    let new = freedom(level).ok_or("The levels are plan, default, acceptEdits and bypassPermissions.")?;
                    if own {
                        return Err("You cannot change your own approval level. Only the person can.".into());
                    }
                    if freedom(now).is_none_or(|now| new > now) {
                        return Err("You cannot raise an approval level. Only the person can, in the bot's settings.".into());
                    }
                    after.approval_mode = level.into();
                    lines.push(format!("Approval level: {}", level_words(level)));
                }
                if after.name.is_empty() {
                    return Err("A new bot needs a name.".into());
                }
                if action == "create_bot" { format!("Make a new bot, {}", after.name) } else { format!("Change {}", before.as_ref().map_or("", |b| &b.name)) }
            }
            "move_bot" => {
                let team = word("team").ok_or("Say which team, or \"none\".")?;
                let teams = crew.teams()?;
                let found = teams.iter().find(|t| t.id == team || t.name.eq_ignore_ascii_case(team));
                if found.is_none() && !team.eq_ignore_ascii_case("none") {
                    return Err(format!("There is no team called {team}."));
                }
                after.team_id = found.map(|t| t.id.clone());
                let name = found.map_or("no team", |t| t.name.as_str());
                lines.push(format!("Team: {name}"));
                format!("Move {} to {name}", after.name)
            }
            "archive_bot" | "restore_bot" => {
                if own {
                    return Err("You cannot archive yourself.".into());
                }
                after.archived = action == "archive_bot";
                lines.push(if after.archived { "It takes no more work. Its chats and files stay." } else { "It takes work again." }.into());
                format!("{} {}", if after.archived { "Archive" } else { "Bring back" }, after.name)
            }
            "delete_bot" => {
                if own {
                    return Err("You cannot delete yourself.".into());
                }
                lines.push("Permanently removes this bot and its chat threads from Catbot V2. Its files on disk stay untouched.".into());
                return Ok(Ready {
                    kind: ReadyKind::DeleteBot,
                    title: format!("Delete {}", after.name),
                    lines,
                    bot_id,
                    before,
                    after,
                });
            }
            _ => return Err("The changes are create_bot, change_bot, move_bot, archive_bot, restore_bot, delete_bot and delete_team.".into()),
        };
        if before.as_ref() == Some(&after) {
            return Err("That changes nothing.".into());
        }
        Ok(Ready { kind: ReadyKind::SaveBot, title, lines, bot_id, before, after })
    }

    /// Shows the person what would change and waits. Done only after a yes to exactly this.
    pub(crate) async fn propose(&self, ctx: &ToolContext, change: &Value) -> Result<String, String> {
        let me = self.who().filter(|c| c.id == ctx.bot_id).ok_or("Only the Chief of Staff can change the team.")?;
        let ready = self.ready(&me.id, change)?;
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(),
            turn_id: ctx.turn_id,
            thread_id: ctx.thread_id,
            bot_id: me.id.clone(),
            action_kind: "team.change".into(),
            summary: ready.title.clone(),
            detail: ready.lines.join("\n"),
            choices: vec![YES.into(), NO.into()],
        };
        match self.asks().ask(ask).await {
            ApprovalAnswer::Choice { text } if text == YES => {}
            ApprovalAnswer::Choice { text } if text != NO => return Err(format!("Not done. The person says: {text}")),
            ApprovalAnswer::Deny { reason: Some(why) } => return Err(format!("Not done: {why}")),
            _ => return Err("The person declined.".into()),
        }
        // The team may have changed while the question was open. The yes was to what was shown.
        if self.who().is_none_or(|c| c.id != me.id) {
            return Err("Not done: you are not the Chief of Staff any more.".into());
        }
        match ready.kind {
            ReadyKind::DeleteTeam { team_id } => {
                self.inner.admin.delete_team(&team_id)?;
                self.inner.links.events.publish("teams.changed", json!({ "deleted": team_id }));
                self.inner.links.events.publish("bots.changed", json!({ "team_deleted": team_id }));
                return Ok(format!("Done: {}.", ready.title));
            }
            ReadyKind::DeleteBot => {
                let id = ready.bot_id.as_deref().ok_or("Missing bot id.")?;
                if self.inner.admin.settings(id) != ready.before {
                    return Err("Not done: that bot changed while the question was open. Look again and propose it anew.".into());
                }
                self.inner.admin.delete_bot(id)?;
                self.inner.links.events.publish("bots.changed", json!({ "deleted": id }));
                self.inner.links.events.publish("teams.changed", json!({ "bot_deleted": id }));
                return Ok(format!("Done: {}.", ready.title));
            }
            ReadyKind::SaveBot => {}
        }
        let bot_id = match &ready.bot_id {
            Some(id) => {
                if self.inner.admin.settings(id) != ready.before {
                    return Err("Not done: that bot changed while the question was open. Look again and propose it anew.".into());
                }
                self.inner.admin.save(id, &ready.after)?;
                id.clone()
            }
            None => self.inner.admin.create(&ready.after)?,
        };
        self.inner.links.events.publish("bots.changed", json!({ "bot_id": &bot_id }));
        self.inner.links.events.publish("teams.changed", json!({ "bot_id": &bot_id }));
        // As it was kept: undo compares with this.
        let after = self.inner.admin.settings(&bot_id).unwrap_or(ready.after);
        let done = TeamChange {
            id: Uuid::new_v4(),
            at: Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true),
            title: ready.title,
            lines: ready.lines,
            bot_id,
            before: ready.before,
            after,
            undone: false,
        };
        self.record(&done);
        Ok(format!("The person said yes, and it is done: {}.", done.title))
    }

    fn record(&self, c: &TeamChange) {
        let _ = self.inner.ledger.lock().unwrap().connection().execute(
            "INSERT OR REPLACE INTO chief_changes (id, at, title, lines_json, bot_id, before_json, after_json, undone) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![c.id.to_string(), c.at, c.title, json!(c.lines).to_string(), c.bot_id, json!(c.before).to_string(), json!(c.after).to_string(), c.undone],
        );
        self.inner.links.events.publish("team.changed", json!({ "change": c }));
    }

    /// Newest first.
    pub fn changes(&self) -> Vec<TeamChange> {
        let guard = self.inner.ledger.lock().unwrap();
        let sql = "SELECT id, at, title, lines_json, bot_id, before_json, after_json, undone FROM chief_changes ORDER BY at DESC LIMIT 200";
        let Ok(mut stmt) = guard.connection().prepare(sql) else { return Vec::new() };
        let rows = stmt.query_map([], |r| {
            let text = |at: usize| r.get::<_, String>(at);
            Ok((text(0)?, text(1)?, text(2)?, text(3)?, text(4)?, text(5)?, text(6)?, r.get::<_, bool>(7)?))
        });
        let Ok(rows) = rows else { return Vec::new() };
        rows.flatten()
            .filter_map(|(id, at, title, lines, bot_id, before, after, undone)| {
                Some(TeamChange {
                    id: Uuid::parse_str(&id).ok()?,
                    at,
                    title,
                    lines: serde_json::from_str(&lines).ok()?,
                    bot_id,
                    before: serde_json::from_str(&before).ok()?,
                    after: serde_json::from_str(&after).ok()?,
                    undone,
                })
            })
            .collect()
    }

    /// The person takes a change back. A bot that was changed again since then is left as it is. One
    /// that was made is archived, not deleted: it may have chats by now.
    pub fn undo(&self, id: Uuid) -> Result<TeamChange, String> {
        let mut c = self.changes().into_iter().find(|c| c.id == id).ok_or("There is no such change.")?;
        if c.undone {
            return Err("It is undone already.".into());
        }
        let now = self.inner.admin.settings(&c.bot_id).ok_or("That bot is gone.")?;
        if now != c.after {
            return Err(format!("{} changed again since then, so it stays as it is.", short(&now.name, 40)));
        }
        let back = c.before.clone().unwrap_or(BotSettings { archived: true, ..now });
        self.inner.admin.save(&c.bot_id, &back)?;
        c.undone = true;
        self.record(&c);
        Ok(c)
    }
}
