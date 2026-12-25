//! Tools for a model with a short memory: their details take room only when they are used.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};

use crate::ToolShelf;

pub const TOOL: &str = "catbot_tool";
pub const TOOL_DETAILS: &str = "catbot_tool_details";

pub struct OnDemand {
    shelf: Arc<ToolShelf>,
    /// The providers whose tools are always listed whole.
    full: Vec<String>,
}

impl OnDemand {
    pub fn new(shelf: Arc<ToolShelf>, full: &[&str]) -> Self {
        Self { shelf, full: full.iter().map(|s| s.to_string()).collect() }
    }

    /// The tools listed whole, and the ones named in a line.
    async fn split(&self, ctx: &ToolContext) -> (Vec<ToolDef>, Vec<ToolDef>) {
        let (mut whole, mut named) = (Vec::new(), Vec::new());
        for (provider, tools) in self.shelf.listed(ctx).await {
            if self.full.iter().any(|id| id == provider.provider_id()) { whole.extend(tools) } else { named.extend(tools) }
        }
        (whole, named)
    }
}

#[async_trait]
impl ToolProviderPort for OnDemand {
    fn provider_id(&self) -> &str {
        "tool-shelf-on-demand"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        let (mut tools, named) = self.split(ctx).await;
        if named.is_empty() {
            return tools;
        }
        let lines: String = named.iter().map(|t| format!("\n- {}: {}", t.name, first_sentence(&t.description))).collect();
        tools.push(ToolDef {
            name: TOOL.into(),
            description: format!("Use one of Catbot's tools. Look it up with {TOOL_DETAILS} first to see what it takes, then give its name and arguments here. Catbot's tools:{lines}"),
            parameters: json!({ "type": "object", "properties": {
                "name": { "type": "string" },
                "arguments": { "type": "object", "description": "What the tool takes, as its details say." }
            }, "required": ["name"] }),
        });
        tools.push(ToolDef {
            name: TOOL_DETAILS.into(),
            description: format!("What one of Catbot's tools does and the arguments it takes, before using it with {TOOL}."),
            parameters: json!({ "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }),
        });
        tools
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        if tool != TOOL && tool != TOOL_DETAILS {
            return self.shelf.call(ctx, tool, args).await;
        }
        let wanted = args["name"].as_str().unwrap_or_default();
        let (_, named) = self.split(ctx).await;
        let Some(found) = named.iter().find(|t| t.name == wanted) else {
            let names: Vec<&str> = named.iter().map(|t| t.name.as_str()).collect();
            return ToolOutput::failed(format!("Catbot has no tool called {wanted}. Its tools: {}.", names.join(", ")));
        };
        if tool == TOOL_DETAILS {
            return ToolOutput::ok(format!("{}\n\nArguments (JSON Schema): {}", found.description, found.parameters));
        }
        let given = match &args["arguments"] {
            Value::Null => json!({}),
            // Small models often send the object as text.
            Value::String(text) => match serde_json::from_str(text) {
                Ok(value) => value,
                Err(_) => return ToolOutput::failed(format!("{TOOL}'s arguments must be a JSON object")),
            },
            other => other.clone(),
        };
        self.shelf.call(ctx, wanted, &given).await
    }
}

/// A description's first sentence, at most 100 characters.
fn first_sentence(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let sentence = line.find(". ").map_or(line, |at| &line[..=at]);
    match sentence.char_indices().nth(99) {
        Some((at, _)) => format!("{}…", sentence[..at].trim_end()),
        None => sentence.to_string(),
    }
}
