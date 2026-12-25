//! How hard an AI can be told to think, where that is known without asking its program.

use crate::catalogue::StaticEngine;
use crate::{EngineGroup, EngineProtocol};

/// The levels from least to most. None when it takes none, or when only its program knows.
pub fn known(engine: &StaticEngine, model: &str) -> Vec<String> {
    levels(engine, model).unwrap_or_default().into_iter().map(str::to_string).collect()
}

/// Whether a level may be passed on. An agent program checks it against its own list.
pub fn takes(engine: &StaticEngine, model: &str, level: &str) -> bool {
    match engine.protocol {
        EngineProtocol::AcpAgent => true,
        EngineProtocol::CodexCli | EngineProtocol::PiRpc => ["minimal", "low", "medium", "high", "xhigh"].contains(&level),
        _ => {
            let model = if model.is_empty() { engine.default_model } else { model };
            levels(engine, model).is_some_and(|all| all.contains(&level))
        }
    }
}

/// - Claude Code: a model without the level gets the nearest one below it.
/// - OpenAI's reasoning models; its Pro and chat models take none. Grok 4.5 and later.
/// - gpt-oss anywhere. Ollama's other thinking models: off or on.
fn levels(engine: &StaticEngine, model: &str) -> Option<Vec<&'static str>> {
    let model = model.trim().to_lowercase();
    let model = model.as_str();
    if engine.protocol == EngineProtocol::ClaudeCli {
        return Some(vec!["low", "medium", "high", "xhigh", "max"]);
    }
    if engine.id == "chatgpt" {
        return Some(vec!["low", "medium", "high"]);
    }
    if engine.group == EngineGroup::Account {
        return None;
    }
    if model.contains("gpt-oss") {
        return Some(vec!["low", "medium", "high"]);
    }
    if engine.id == "ollama" && thinks(model) {
        return Some(vec!["off", "on"]);
    }
    match engine.id {
        "openai" => {
            if model.contains("-pro") || model.contains("-chat") {
                return None;
            }
            if ["o1", "o3", "o4"].iter().any(|o| model == *o || model.starts_with(&format!("{o}-"))) && model != "o1-mini" {
                return Some(vec!["low", "medium", "high"]);
            }
            if model == "gpt-5" || model.starts_with("gpt-5-") {
                return Some(vec!["minimal", "low", "medium", "high"]);
            }
            let minor: u32 = model.strip_prefix("gpt-5.")?.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()?;
            Some(if minor >= 2 { vec!["none", "low", "medium", "high", "xhigh"] } else { vec!["none", "low", "medium", "high"] })
        }
        "xai" => {
            let minor: u32 = model.strip_prefix("grok-4.")?.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()?;
            match minor {
                0..=4 => None,
                5 => Some(vec!["low", "medium", "high"]),
                _ => Some(vec!["low", "medium", "high", "xhigh"]),
            }
        }
        _ => None,
    }
}

/// Ollama's thinking models, by their family's name.
fn thinks(model: &str) -> bool {
    ["qwen3", "deepseek-r1", "magistral", "phi4-reasoning", "cogito"].iter().any(|family| model.starts_with(family))
}
