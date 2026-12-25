//! What a running turn has said and done so far.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use turn_port::{TurnEvent, TurnObserver};
use uuid::Uuid;

use super::TurnView;
use crate::links::ChatHost;
use crate::threads::ToolTraceItem;

#[derive(Debug, Clone, Serialize)]
pub struct LiveTool {
    pub call_id: String,
    pub tool: String,
    pub summary: String,
    pub args: Value,
    /// `running`, `ok` or `failed`.
    pub state: &'static str,
    pub preview: String,
}

#[derive(Default)]
struct State {
    seq: u64,
    text: String,
    thinking: String,
    tools: Vec<LiveTool>,
    notices: Vec<String>,
}

/// Counts a turn's events, passes them on in order, and keeps what a page needs to catch up.
pub(crate) struct Live {
    turn_id: Uuid,
    thread_id: Uuid,
    bot_id: String,
    host: Arc<dyn ChatHost>,
    watcher: Option<Arc<dyn TurnObserver>>,
    state: Mutex<State>,
}

impl Live {
    pub fn new(turn_id: Uuid, thread_id: Uuid, bot_id: &str, host: Arc<dyn ChatHost>, watcher: Option<Arc<dyn TurnObserver>>) -> Self {
        Self { turn_id, thread_id, bot_id: bot_id.into(), host, watcher, state: Mutex::default() }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn view(&self, started_at: DateTime<Utc>, thread_id: Uuid) -> TurnView {
        let state = self.state();
        TurnView {
            turn_id: self.turn_id,
            bot_id: self.bot_id.clone(),
            thread_id,
            state: "running",
            started_at,
            seq: state.seq,
            text: state.text.clone(),
            thinking: state.thinking.clone(),
            tools: state.tools.clone(),
        }
    }

    pub fn text(&self) -> String {
        self.state().text.clone()
    }

    pub fn text_len(&self) -> usize {
        self.state().text.len()
    }

    /// The words since a place in the text.
    pub fn text_from(&self, at: usize) -> String {
        self.state().text.get(at..).unwrap_or_default().to_string()
    }

    /// The next words are a new paragraph.
    pub fn paragraph(&self) {
        let needed = {
            let state = self.state();
            !state.text.trim().is_empty() && !state.text.ends_with("\n\n")
        };
        if needed {
            self.on_event(TurnEvent::Text { delta: "\n\n".into() });
        }
    }

    pub fn notice(&self, text: impl Into<String>) {
        self.on_event(TurnEvent::Notice { text: text.into() });
    }

    /// The words, the steps and the notices, for the saved message.
    pub fn taken(&self) -> (String, Vec<ToolTraceItem>, Vec<String>) {
        let state = self.state();
        let trace = state
            .tools
            .iter()
            .map(|t| ToolTraceItem {
                tool: t.tool.clone(),
                args: t.args.clone(),
                ok: t.state == "ok",
                output_preview: if t.state == "running" { "(stopped before it finished)".into() } else { t.preview.clone() },
            })
            .collect();
        (state.text.clone(), trace, state.notices.clone())
    }
}

impl TurnObserver for Live {
    fn on_event(&self, event: TurnEvent) {
        // The lock is held while the event goes out, so events leave in the order of their numbers.
        let mut state = self.state();
        match &event {
            TurnEvent::Text { delta } => state.text.push_str(delta),
            TurnEvent::Thinking { delta } => state.thinking.push_str(delta),
            TurnEvent::ToolStarted { call_id, tool, summary, args } => state.tools.push(LiveTool {
                call_id: call_id.clone(),
                tool: tool.clone(),
                summary: summary.clone(),
                args: args.clone(),
                state: "running",
                preview: String::new(),
            }),
            TurnEvent::ToolFinished { call_id, ok, preview } => {
                if let Some(tool) = state.tools.iter_mut().rev().find(|t| t.call_id == *call_id) {
                    tool.state = if *ok { "ok" } else { "failed" };
                    tool.preview = preview.clone();
                }
            }
            TurnEvent::Notice { text } => state.notices.push(text.clone()),
            TurnEvent::Usage { .. } => {}
        }
        state.seq += 1;
        self.host.publish(
            "turn.event",
            json!({ "turn_id": self.turn_id, "thread_id": self.thread_id, "bot_id": self.bot_id, "seq": state.seq, "event": event }),
        );
        if let Some(watcher) = &self.watcher {
            watcher.on_event(event);
        }
    }
}
