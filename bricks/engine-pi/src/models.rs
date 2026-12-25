//! What Pi can use on this computer.

use std::path::Path;
use std::time::Duration;

use engine_kit::Homes;
use serde_json::Value;

/// A model Pi has a sign-in or a key for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiModel {
    /// `provider/model`.
    pub id: String,
    pub label: String,
    pub thinks: bool,
}

/// Some(true) when Pi has a sign-in saved or models of the person's own. None when Catbot can't
/// tell: a provider's key may be in the environment.
pub fn signed_in(homes: &Homes) -> Option<bool> {
    let dir = homes.pi();
    let saved = std::fs::read_to_string(dir.join("auth.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).is_some_and(|v| v.as_object().is_some_and(|o| !o.is_empty()));
    (saved || dir.join("models.json").is_file()).then_some(true)
}

pub async fn models(program: &Path, homes: &Homes) -> Result<Vec<PiModel>, String> {
    let output = crate::quiet(program, homes).arg("--list-models").output();
    let output = tokio::time::timeout(Duration::from_secs(60), output).await.map_err(|_| "Pi took too long to list its models.")?.map_err(|e| format!("Couldn't start Pi: {e}"))?;
    if !output.status.success() {
        let said: String = String::from_utf8_lossy(&output.stderr).trim().chars().take(300).collect();
        return Err(format!("Pi couldn't list its models. {said}"));
    }
    let listed = parse(&String::from_utf8_lossy(&output.stdout));
    if listed.is_empty() { Err(format!("Pi has no models with a sign-in yet. {}", crate::SET_UP)) } else { Ok(listed) }
}

/// The table: a header, then `provider model context … thinking …` a line.
fn parse(table: &str) -> Vec<PiModel> {
    let mut lines = table.lines();
    let Some(head) = lines.next().filter(|h| h.split_whitespace().take(2).eq(["provider", "model"])) else { return Vec::new() };
    let thinking = head.split_whitespace().position(|w| w == "thinking");
    lines
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let (provider, model) = (words.first()?, words.get(1)?);
            let thinks = thinking.and_then(|at| words.get(at)).is_some_and(|w| *w == "yes");
            Some(PiModel { id: format!("{provider}/{model}"), label: format!("{model} ({provider})"), thinks })
        })
        .collect()
}
