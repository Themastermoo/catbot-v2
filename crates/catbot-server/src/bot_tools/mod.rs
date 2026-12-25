//! Tools for bots from bricks that do not give them themselves yet, one adapter for each.

mod os;
mod work;

use std::sync::Arc;

use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef};
use uuid::Uuid;

pub use os::OsTools;
pub use work::WorkTools;

fn def(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolDef {
    ToolDef {
        name: name.into(),
        description: description.into(),
        parameters: json!({ "type": "object", "properties": properties, "required": required }),
    }
}

/// `each_time`: asked at full access too.
async fn ask(asks: &Arc<dyn ApprovalAskPort>, each_time: bool, ctx: &ToolContext, kind: String, summary: String, detail: String) -> Result<(), String> {
    if ctx.approval_mode == "plan" {
        return Err("This bot is in plan mode: it may look, but change nothing. Describe the change instead.".into());
    }
    if ctx.approval_mode == "bypassPermissions" && !each_time {
        return Ok(());
    }
    let ask = ApprovalAsk {
        ask_id: Uuid::new_v4(),
        turn_id: ctx.turn_id,
        thread_id: ctx.thread_id,
        bot_id: ctx.bot_id.clone(),
        action_kind: kind,
        summary,
        detail,
        choices: Vec::new(),
    };
    match asks.ask(ask).await {
        answer if answer.allows() => Ok(()),
        ApprovalAnswer::Deny { reason: Some(why) } => Err(format!("The person said no: {why}")),
        _ => Err("The person said no.".into()),
    }
}
