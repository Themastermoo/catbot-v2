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

/// A turn on this computer can run for days, so what is kept of it has limits: the newest steps, the
/// newest thinking, and the first and the newest notices. The events themselves go out whole.
const MOST_TOOLS: usize = 1_000;
const MOST_THINKING: usize = 200_000;
const MOST_NOTICES: usize = 100;
const MOST_ARG: usize = 2_000;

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
            notices: state.notices.clone(),
        }
    }

    pub fn text(&self) -> String {
        self.state().text.clone()
    }

    pub fn text_len(&self) -> usize {
        self.state().text.len()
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

/// The arguments with long texts cut: a file that was written is on the disk already.
fn clipped(args: &Value) -> Value {
    match args {
        Value::String(text) if text.len() > MOST_ARG => {
            let short: String = text.chars().take(MOST_ARG).collect();
            json!(format!("{short}… ({} bytes)", text.len()))
        }
        Value::Object(all) => all.iter().map(|(k, v)| (k.clone(), clipped(v))).collect(),
        Value::Array(all) => all.iter().map(clipped).collect(),
        other => other.clone(),
    }
}

impl TurnObserver for Live {
    fn on_event(&self, event: TurnEvent) {
        // The lock is held while the event goes out, so events leave in the order of their numbers.
        let mut state = self.state();
        match &event {
            TurnEvent::Text { delta } => state.text.push_str(delta),
            TurnEvent::Thinking { delta } => {
                state.thinking.push_str(delta);
                if state.thinking.len() > MOST_THINKING {
                    let mut cut = state.thinking.len() - MOST_THINKING / 2;
                    while !state.thinking.is_char_boundary(cut) {
                        cut += 1;
                    }
                    state.thinking.drain(..cut);
                }
            }
            TurnEvent::ToolStarted { call_id, tool, summary, args } => {
                if state.tools.len() >= MOST_TOOLS {
                    state.tools.remove(0);
                }
                state.tools.push(LiveTool {
                    call_id: call_id.clone(),
                    tool: tool.clone(),
                    summary: summary.clone(),
                    args: clipped(args),
                    state: "running",
                    preview: String::new(),
                });
            }
            TurnEvent::ToolFinished { call_id, ok, preview } => {
                if let Some(tool) = state.tools.iter_mut().rev().find(|t| t.call_id == *call_id) {
                    tool.state = if *ok { "ok" } else { "failed" };
                    tool.preview = preview.clone();
                }
            }
            TurnEvent::Notice { text } => {
                if state.notices.len() >= MOST_NOTICES {
                    state.notices.remove(MOST_NOTICES / 2);
                }
                state.notices.push(text.clone());
            }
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
