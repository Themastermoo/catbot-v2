//! The models and thinking levels an agent offers. It only says so inside a session, so Catbot
//! keeps what it said last, in the agent's own folder.

use std::path::PathBuf;

use engine_kit::{AbortOnDrop, Homes, RpcLink};
use engine_port::ApprovalMode;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::ChildStdout;

use crate::Agent;
use crate::talk::{START_TIME, Talk};

/// How an agent takes a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelVia {
    /// A config option, by its id.
    Option(String),
    SetModel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentModels {
    /// Ids and names.
    pub options: Vec<(String, String)>,
    pub current: Option<String>,
    pub(crate) via: ModelVia,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThoughtLevels {
    pub(crate) id: String,
    pub options: Vec<(String, String)>,
    pub current: Option<String>,
}

/// A config option: its id, its values flattened out of any groups, and the one set.
type Choice = (String, Vec<(String, String)>, Option<String>);

fn option(options: &Value, category: &str) -> Option<Choice> {
    let option = options.as_array()?.iter().find(|o| o["category"] == category)?;
    let id = option["id"].as_str().or(option["configId"].as_str())?.to_string();
    let mut values = Vec::new();
    for entry in option["options"].as_array()? {
        let group = entry["options"].as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(entry));
        values.extend(group.iter().filter_map(|v| {
            let value = v["value"].as_str()?;
            Some((value.to_string(), v["name"].as_str().unwrap_or(value).to_string()))
        }));
    }
    (!values.is_empty()).then(|| (id, values, option["currentValue"].as_str().map(str::to_string)))
}

pub fn thought_levels(options: &Value) -> Option<ThoughtLevels> {
    option(options, "thought_level").map(|(id, options, current)| ThoughtLevels { id, options, current })
}

/// The models in the answer to `session/new` or `session/load`.
pub fn agent_models(opened: &Value) -> Option<AgentModels> {
    if let Some((id, options, current)) = option(&opened["configOptions"], "model") {
        return Some(AgentModels { options, current, via: ModelVia::Option(id) });
    }
    let listed = opened["models"]["availableModels"].as_array()?;
    let options: Vec<(String, String)> = listed
        .iter()
        .filter_map(|m| {
            let id = m["modelId"].as_str()?;
            Some((id.to_string(), m["name"].as_str().unwrap_or(id).to_string()))
        })
        .collect();
    (!options.is_empty()).then(|| AgentModels { options, current: opened["models"]["currentModelId"].as_str().map(str::to_string), via: ModelVia::SetModel })
}

fn file(homes: &Homes, engine_id: &str, name: &str) -> PathBuf {
    homes.agent(engine_id).join(name)
}

fn keep(agent: &Agent, name: &str, list: &impl Serialize) {
    let path = file(&agent.homes, agent.profile.id, name);
    if let (Some(dir), Ok(text)) = (path.parent(), serde_json::to_string_pretty(list)) {
        // Only a list for the menu: losing it means asking again.
        let _ = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&path, text));
    }
}

fn kept<T: DeserializeOwned>(homes: &Homes, engine_id: &str, name: &str) -> Option<T> {
    let primary = file(homes, engine_id, name);
    // Read V2's own cached list first, else fall back read-only to Catbot V1's cached list
    // (same pattern as engine-hub reusing V1's downloaded agent binaries).
    let older = homes.user.join(".local/share/catbot/agents").join(engine_id).join(name);
    for path in [primary, older] {
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(parsed) = serde_json::from_str(&text)
        {
            return Some(parsed);
        }
    }
    None
}

pub fn known_models(homes: &Homes, engine_id: &str) -> Option<AgentModels> {
    kept(homes, engine_id, "models.json")
}

pub fn known_levels(homes: &Homes, engine_id: &str) -> Option<ThoughtLevels> {
    kept(homes, engine_id, "thinking.json")
}

/// After a new version or a sign-in: another version or plan can have others.
pub fn forget_lists(homes: &Homes, engine_id: &str) {
    for name in ["models.json", "thinking.json"] {
        let _ = std::fs::remove_file(file(homes, engine_id, name));
    }
}

/// Keeps what a session offers, and sets the turn's model and thinking level on it. The words for
/// the chat when one couldn't be set.
pub async fn choose(agent: &Agent, link: &RpcLink, session: &str, opened: &Value, model: &str, effort: Option<&str>) -> Option<String> {
    let mut trouble = None;
    let mut options = opened["configOptions"].clone();
    if let Some(models) = agent_models(opened) {
        keep(agent, "models.json", &models);
        if !model.is_empty() && models.current.as_deref() != Some(model) {
            if models.options.iter().any(|(id, _)| id == model) {
                let set = match &models.via {
                    ModelVia::Option(id) => link.call("session/set_config_option", json!({ "sessionId": session, "configId": id, "value": model }), Some(START_TIME)).await,
                    ModelVia::SetModel => link.call("session/set_model", json!({ "sessionId": session, "modelId": model }), Some(START_TIME)).await,
                };
                match set {
                    // Another model can have other thinking levels: the answer lists them.
                    Ok(now) if now["configOptions"].is_array() => options = now["configOptions"].clone(),
                    Ok(_) => {}
                    Err(why) => trouble = Some(format!("{} didn't take the model {model} ({why}), so it uses its own.", agent.name)),
                }
            } else if !agent.profile.args(&agent.homes, ApprovalMode::Default, model).iter().any(|a| a == model) {
                // Not one it was started with either.
                trouble = Some(format!("{} doesn't offer the model {model} to this account, so it uses its own. Pick another in the bot's settings.", agent.name));
            }
        }
    }
    if let Some(levels) = thought_levels(&options) {
        keep(agent, "thinking.json", &levels);
        if let Some(level) = effort.filter(|e| levels.options.iter().any(|(value, _)| value == e)) {
            // Before every prompt: some agents forget it in between.
            let set = json!({ "sessionId": session, "configId": levels.id, "value": level });
            if link.call("session/set_config_option", set, Some(START_TIME)).await.is_err() {
                trouble.get_or_insert_with(|| format!("{} didn't take the thinking level {level}.", agent.name));
            }
        }
    }
    trouble
}

/// Asks the program for its models without a chat: starts it, opens a session, and ends it.
pub async fn ask_models(agent: &Agent) -> Result<AgentModels, String> {
    // One at a time: each is a whole program started.
    static ASKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ASKING.lock().await;
    let folder = agent.homes.agent(agent.profile.id).join("asking");
    std::fs::create_dir_all(&folder).map_err(|e| format!("Catbot couldn't make a folder for {}: {e}", agent.name))?;
    let (talk, stdout) = Talk::start(agent, &folder, ApprovalMode::Default, "").map_err(|e| e.message)?;
    let _reader = AbortOnDrop(tokio::spawn(answers_only(stdout, talk.link.clone())));
    let asked = async {
        talk.introduce(agent, false).await?;
        talk.link.call("session/new", json!({ "cwd": folder, "mcpServers": [] }), Some(START_TIME)).await
    };
    let opened = match asked.await {
        Ok(opened) => opened,
        Err(problem) => return Err(talk.failed(agent, &problem).await.message),
    };
    if let Some(levels) = thought_levels(&opened["configOptions"]) {
        keep(agent, "thinking.json", &levels);
    }
    let models = agent_models(&opened).ok_or_else(|| format!("{} doesn't say which models it has; it uses its own.", agent.name))?;
    keep(agent, "models.json", &models);
    Ok(models)
}

/// Takes the program's answers and refuses anything it asks: there is no chat.
async fn answers_only(stdout: ChildStdout, link: RpcLink) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else { continue };
        if !link.answered(&message) && let Some(id) = message.get("id") {
            link.refuse(id, -32601, "not now").await;
        }
    }
    link.closed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_come_in_two_ways_and_in_groups() {
        let grouped = json!({ "configOptions": [{ "id": "m", "category": "model", "currentValue": "a", "options": [{ "name": "Group", "options": [{ "value": "a", "name": "A" }, { "value": "b" }] }] }] });
        let models = agent_models(&grouped).unwrap();
        assert_eq!((models.options.len(), models.options[1].1.as_str(), models.via), (2, "b", ModelVia::Option("m".into())));
        let listed = json!({ "models": { "availableModels": [{ "modelId": "x", "name": "X" }], "currentModelId": "x" } });
        assert_eq!(agent_models(&listed).unwrap().via, ModelVia::SetModel);
        assert!(agent_models(&json!({})).is_none());
    }
}
