//! The skills library: written skills and script skills, in one list.

use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::routing::{get, patch};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use skills_runner::{Given, SkillDefinition, SkillsError, WrittenSkill};

use super::{Answer, Host, Refusal};

pub fn home() -> Router<Host> {
    Router::new().route("/rpc/v1/skills", get(list).post(add)).route("/rpc/v1/skills/{id}", patch(change).delete(remove))
}

pub fn remote() -> Router<Host> {
    Router::new().route("/rpc/v1/skills", get(list))
}

fn refusal(e: SkillsError) -> Refusal {
    e.to_string().into()
}

fn written(s: &WrittenSkill) -> Value {
    json!({ "id": s.name, "kind": "skill", "name": s.name, "description": s.description, "body": s.body, "enabled": s.enabled, "source": s.source, "bot_ids": s.bot_ids })
}

fn script(host: &Host, s: &SkillDefinition) -> Value {
    let given = host.skills_runner.given(&s.skill_id).unwrap_or_default();
    json!({
        "id": s.skill_id, "skill_id": s.skill_id, "kind": "script", "name": s.name, "description": s.description, "steps": s.steps,
        "usage_count": s.usage_count, "enabled": given.enabled, "bot_ids": given.bot_ids,
    })
}

async fn list(State(host): State<Host>) -> Answer {
    let mut all: Vec<Value> = host.tools.skills.library.list().iter().map(written).collect();
    all.extend(host.skills_runner.list_skills().map_err(refusal)?.iter().map(|s| script(&host, s)));
    Ok(Json(json!({ "skills": all })))
}

fn told(host: &Host) {
    host.tools.changed("skills.changed", "skills-runner", json!({}));
}

/// One of: a SKILL.md's text, a link to one, a folder on this computer, or a script.
#[derive(Deserialize)]
struct Add {
    text: Option<String>,
    url: Option<String>,
    folder: Option<PathBuf>,
    script: Option<SkillDefinition>,
    #[serde(default)]
    replace: bool,
    bot_ids: Option<Vec<String>>,
}

async fn add(State(host): State<Host>, Json(body): Json<Add>) -> Answer {
    let library = &host.tools.skills.library;
    let made = if let Some(s) = body.script {
        if s.skill_id.trim().is_empty() || s.steps.is_empty() {
            return Err("a script skill needs an id and at least one step".to_string().into());
        }
        // A new one is on, being the person's own; one that is replaced keeps its switch and bots.
        let had = host.skills_runner.given(&s.skill_id).ok();
        if had.is_some() && !body.replace {
            return Err(format!("there's already a script skill called {}", s.skill_id).into());
        }
        host.skills_runner.save_scripts(std::slice::from_ref(&s)).map_err(refusal)?;
        let mut given = had.unwrap_or(Given { enabled: true, bot_ids: vec![] });
        given.bot_ids = body.bot_ids.unwrap_or(given.bot_ids);
        host.skills_runner.set_given(&s.skill_id, &given).map_err(refusal)?;
        script(&host, &s)
    } else {
        let mut s = match (body.text, body.url, body.folder) {
            (Some(text), _, _) if !text.trim().is_empty() => library.save(&text, "you", true, body.replace)?,
            (_, Some(url), _) => library.import_link(&url).await?,
            (_, _, Some(folder)) => library.import_folder(&folder)?,
            _ => return Err("paste a SKILL.md, or give its link".to_string().into()),
        };
        if body.bot_ids.is_some() {
            s = library.change(&s.name, None, body.bot_ids)?;
        }
        written(&s)
    };
    told(&host);
    Ok(Json(json!({ "skill": made })))
}

#[derive(Deserialize)]
struct Change {
    enabled: Option<bool>,
    bot_ids: Option<Vec<String>>,
    text: Option<String>,
}

fn is_script(host: &Host, id: &str) -> bool {
    host.tools.skills.library.get(id).is_err() && host.skills_runner.given(id).is_ok()
}

async fn change(State(host): State<Host>, Path(id): Path<String>, Json(body): Json<Change>) -> Answer {
    let made = if is_script(&host, &id) {
        let mut given = host.skills_runner.given(&id).map_err(refusal)?;
        given.enabled = body.enabled.unwrap_or(given.enabled);
        given.bot_ids = body.bot_ids.unwrap_or(given.bot_ids);
        host.skills_runner.set_given(&id, &given).map_err(refusal)?;
        host.skills_runner.list_skills().map_err(refusal)?.iter().find(|s| s.skill_id == id).map(|s| script(&host, s))
    } else {
        let library = &host.tools.skills.library;
        if let Some(text) = body.text {
            library.rewrite(&id, &text)?;
        }
        Some(written(&library.change(&id, body.enabled, body.bot_ids)?))
    };
    told(&host);
    Ok(Json(json!({ "skill": made })))
}

async fn remove(State(host): State<Host>, Path(id): Path<String>) -> Answer {
    if is_script(&host, &id) {
        host.skills_runner.remove_script(&id).map_err(refusal)?;
    } else {
        host.tools.skills.library.remove(&id)?;
    }
    told(&host);
    Ok(Json(json!({ "removed": id })))
}
