//! The teams, and which bots are in them. Owns `bot_teams` and `bot_team_members`.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::bots::normalize_bot_id;
use crate::{ChatHubError, SqliteChatHub, parse_dt};

const NAME_MAX: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotTeam {
    pub team_id: String,
    pub name: String,
    #[serde(default)]
    pub chief_bot_id: Option<String>,
    #[serde(default = "default_team_color")]
    pub color: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub members: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

/// What the person writes about a team. Its order and its bots have calls of their own.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TeamEdit {
    /// Empty: a new team.
    #[serde(default)]
    pub team_id: String,
    pub name: String,
    #[serde(default)]
    pub chief_bot_id: Option<String>,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub instructions: String,
}

fn default_team_color() -> String {
    "teal".to_string()
}

fn refused(why: impl Into<String>) -> ChatHubError {
    ChatHubError::Refused(why.into())
}

/// A team's name as kept, or why not. It also names the team's note, so it has to be a file's name.
fn team_name(name: &str) -> Result<String, ChatHubError> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > NAME_MAX {
        return Err(refused(format!("Give the team a name of 1 to {NAME_MAX} characters.")));
    }
    if name.starts_with('.') || name.chars().any(|c| "/\\@#".contains(c) || c.is_control()) {
        return Err(refused("A team's name can't have / \\ @ or # in it, or start with a dot."));
    }
    Ok(name)
}

fn team_of(conn: &Connection, bot_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT team_id FROM bot_team_members WHERE bot_id = ?1 LIMIT 1", params![bot_id], |r| r.get(0)).optional()
}

fn exists(conn: &Connection, team_id: &str) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM bot_teams WHERE team_id = ?1)", params![team_id], |r| r.get(0))
}

impl SqliteChatHub {
    /// In the person's order.
    pub fn list_teams(&self) -> Result<Vec<BotTeam>, ChatHubError> {
        let guard = self.ledger.lock().unwrap();
        let conn = guard.connection();
        let mut stmt = conn.prepare(
            "SELECT team_id, name, chief_bot_id, color, instructions, sort_order, updated_at
             FROM bot_teams
             ORDER BY sort_order ASC, name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(BotTeam {
                team_id: r.get(0)?,
                name: r.get(1)?,
                chief_bot_id: r.get(2)?,
                color: r.get(3)?,
                instructions: r.get(4)?,
                sort_order: r.get(5)?,
                members: Vec::new(),
                updated_at: parse_dt(&r.get::<_, String>(6)?),
            })
        })?;
        let mut teams = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut members = conn.prepare(
            "SELECT m.bot_id
             FROM bot_team_members m
             JOIN bot_profiles b ON b.bot_id = m.bot_id
             WHERE m.team_id = ?1
             ORDER BY m.sort_order ASC, b.name COLLATE NOCASE ASC",
        )?;
        for team in &mut teams {
            team.members = members.query_map(params![team.team_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        }
        Ok(teams)
    }

    /// Makes or changes a team as the person asked, after checks. A new one goes last.
    pub fn save_team(&self, edit: TeamEdit) -> Result<BotTeam, ChatHubError> {
        let name = team_name(&edit.name)?;
        let teams = self.list_teams()?;
        let old = teams.iter().find(|t| t.team_id == edit.team_id);
        if old.is_none() && !edit.team_id.is_empty() {
            return Err(ChatHubError::UnknownTeam);
        }
        let lower = name.to_lowercase();
        if teams.iter().any(|t| t.team_id != edit.team_id && t.name.to_lowercase() == lower) {
            return Err(refused(format!("There is a team called {name} already.")));
        }
        let chief = edit.chief_bot_id.filter(|c| !c.trim().is_empty());
        if let (Some(chief), Some(old)) = (&chief, old)
            && !old.members.contains(chief)
        {
            return Err(refused("A team's chief has to be one of its bots. Move the bot to the team first."));
        }
        if let (Some(chief), None) = (&chief, old) {
            self.get_bot(chief)?;
        }
        let team_id = match old {
            Some(old) => old.team_id.clone(),
            None => {
                let base = normalize_bot_id(&name, "team");
                // Two names can give one id. Never write over the team that has it.
                std::iter::once(base.clone())
                    .chain((2..).map(|n| format!("{base}-{n}")))
                    .find(|id| !teams.iter().any(|t| t.team_id == *id))
                    .unwrap_or(base)
            }
        };
        let saved = self.upsert_team(BotTeam {
            team_id,
            name,
            chief_bot_id: chief.clone(),
            color: edit.color,
            instructions: edit.instructions,
            sort_order: old.map_or_else(|| teams.iter().map(|t| t.sort_order + 1).max().unwrap_or(0), |t| t.sort_order),
            members: old.map(|t| t.members.clone()).unwrap_or_default(),
            updated_at: Utc::now(),
        })?;
        // The chief of a new team is its first bot.
        if let (Some(chief), None) = (&chief, old) {
            self.set_bot_team(chief, Some(&saved.team_id))?;
            return Ok(BotTeam { members: vec![chief.clone()], ..saved });
        }
        Ok(saved)
    }

    /// Writes a team as it is given, without the checks of [`Self::save_team`].
    pub fn upsert_team(&self, mut team: BotTeam) -> Result<BotTeam, ChatHubError> {
        team.updated_at = Utc::now();
        if team.team_id.trim().is_empty() {
            team.team_id = normalize_bot_id(&team.name, "team");
        }
        if team.color.trim().is_empty() {
            team.color = default_team_color();
        }
        let guard = self.ledger.lock().unwrap();
        guard.connection().execute(
            "INSERT INTO bot_teams (team_id, name, chief_bot_id, color, instructions, sort_order, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(team_id) DO UPDATE SET
               name = excluded.name,
               chief_bot_id = excluded.chief_bot_id,
               color = excluded.color,
               instructions = excluded.instructions,
               sort_order = excluded.sort_order,
               updated_at = excluded.updated_at",
            params![team.team_id, team.name, team.chief_bot_id, team.color, team.instructions, team.sort_order, team.updated_at.to_rfc3339()],
        )?;
        Ok(team)
    }

    /// Its bots stay, without a team. Answers the team as it was.
    pub fn delete_team(&self, team_id: &str) -> Result<BotTeam, ChatHubError> {
        let team = self.list_teams()?.into_iter().find(|t| t.team_id == team_id).ok_or(ChatHubError::UnknownTeam)?;
        let guard = self.ledger.lock().unwrap();
        let tx = guard.connection().unchecked_transaction()?;
        tx.execute("DELETE FROM bot_team_members WHERE team_id = ?1", params![team_id])?;
        tx.execute("DELETE FROM bot_teams WHERE team_id = ?1", params![team_id])?;
        tx.commit()?;
        Ok(team)
    }

    /// Puts the teams in this order. Those it does not name come after, in the order they had.
    pub fn order_teams(&self, first: &[String]) -> Result<Vec<BotTeam>, ChatHubError> {
        let mut ids: Vec<String> = self.list_teams()?.into_iter().map(|t| t.team_id).collect();
        if first.iter().any(|id| !ids.contains(id)) {
            return Err(ChatHubError::UnknownTeam);
        }
        // Sorting keeps the order of equals.
        ids.sort_by_key(|id| first.iter().position(|f| f == id).unwrap_or(first.len()));
        {
            let guard = self.ledger.lock().unwrap();
            let tx = guard.connection().unchecked_transaction()?;
            for (at, id) in ids.iter().enumerate() {
                tx.execute("UPDATE bot_teams SET sort_order = ?2 WHERE team_id = ?1", params![id, at as i64])?;
            }
            tx.commit()?;
        }
        self.list_teams()
    }

    /// Moves a bot to a team, or out of its team. The team it leaves has it as chief no more.
    pub fn set_bot_team(&self, bot_id: &str, team_id: Option<&str>) -> Result<(), ChatHubError> {
        let to = team_id.map(str::trim).filter(|t| !t.is_empty());
        let guard = self.ledger.lock().unwrap();
        let tx = guard.connection().unchecked_transaction()?;
        if let Some(to) = to
            && !exists(&tx, to)?
        {
            return Err(ChatHubError::UnknownTeam);
        }
        if team_of(&tx, bot_id)?.as_deref() == to {
            return Ok(());
        }
        tx.execute(
            "UPDATE bot_teams SET chief_bot_id = NULL
             WHERE chief_bot_id = ?1 AND team_id IN (SELECT team_id FROM bot_team_members WHERE bot_id = ?1)",
            params![bot_id],
        )?;
        tx.execute("DELETE FROM bot_team_members WHERE bot_id = ?1", params![bot_id])?;
        if let Some(to) = to {
            tx.execute("INSERT INTO bot_team_members (team_id, bot_id, sort_order) VALUES (?1, ?2, 0)", params![to, bot_id])?;
        }
        tx.commit()?;
        Ok(())
    }
}
