//! Tells the observer what an AI says and does, and keeps the reply as one text.

use std::sync::{Arc, Mutex};

use engine_port::EngineUsage;
use serde_json::Value;
use turn_port::{TurnEvent, TurnObserver};

#[derive(Default)]
struct Spoken {
    text: String,
    /// The words of the block now being written, for [`Speaker::whole`].
    block: String,
    /// Something else came since the last words: the next ones start a paragraph.
    gap: bool,
}

#[derive(Clone)]
pub struct Speaker {
    observer: Arc<dyn TurnObserver>,
    spoken: Arc<Mutex<Spoken>>,
}

impl Speaker {
    pub fn new(observer: Arc<dyn TurnObserver>) -> Self {
        Self { observer, spoken: Arc::default() }
    }

    fn spoken(&self) -> std::sync::MutexGuard<'_, Spoken> {
        self.spoken.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// More words of the reply.
    pub fn delta(&self, words: &str) {
        if words.is_empty() {
            return;
        }
        let delta = {
            let mut s = self.spoken();
            s.block.push_str(words);
            let delta = if std::mem::take(&mut s.gap) && !s.text.trim().is_empty() && !s.text.ends_with("\n\n") {
                format!("\n\n{}", words.trim_start())
            } else {
                words.to_string()
            };
            s.text.push_str(&delta);
            delta
        };
        self.observer.on_event(TurnEvent::Text { delta });
    }

    /// The finished copy of a block: only what wasn't said yet is said.
    pub fn whole(&self, block: &str) {
        let said = std::mem::take(&mut self.spoken().block);
        if said.trim().is_empty() {
            self.delta(block);
        } else if let Some(rest) = block.strip_prefix(said.as_str()) {
            self.delta(rest);
        }
        let mut s = self.spoken();
        s.block.clear();
        s.gap = true;
    }

    /// The next words start a new paragraph.
    pub fn paragraph(&self) {
        self.spoken().gap = true;
    }

    pub fn thinking(&self, words: &str) {
        if !words.is_empty() {
            self.spoken().gap = true;
            self.observer.on_event(TurnEvent::Thinking { delta: words.into() });
        }
    }

    /// Thinking in the middle of a sentence that is being carried on: no new paragraph after it.
    pub fn thinking_midway(&self, words: &str) {
        if !words.is_empty() {
            self.observer.on_event(TurnEvent::Thinking { delta: words.into() });
        }
    }

    pub fn tool_started(&self, id: &str, name: &str, args: Value) {
        self.spoken().gap = true;
        self.observer.on_event(TurnEvent::ToolStarted { call_id: id.into(), tool: name.into(), summary: summary(name, &args), args });
    }

    pub fn tool_finished(&self, id: &str, ok: bool, output: &str) {
        self.observer.on_event(TurnEvent::ToolFinished { call_id: id.into(), ok, preview: crate::truncate_output(output.trim(), 4000) });
    }

    pub fn notice(&self, text: impl Into<String>) {
        self.observer.on_event(TurnEvent::Notice { text: text.into() });
    }

    pub fn usage(&self, usage: EngineUsage) {
        self.observer.on_event(TurnEvent::Usage {
            prompt_tokens: usage.prompt_tokens,
            cached_prompt_tokens: usage.cached_prompt_tokens,
            completion_tokens: usage.completion_tokens,
        });
    }

    /// Everything said so far.
    pub fn text(&self) -> String {
        self.spoken().text.clone()
    }
}

/// One line that says what a step does.
pub fn summary(tool: &str, args: &Value) -> String {
    let word = |key: &str| args[key].as_str().map(str::trim).filter(|w| !w.is_empty());
    let line = |text: &str| -> String {
        let first = text.lines().next().unwrap_or_default();
        let cut: String = first.chars().take(160).collect();
        if cut.len() < text.len() { format!("{cut}…") } else { cut }
    };
    let file = word("file_path").or(word("path")).or(word("notebook_path"));
    match tool {
        "Bash" => format!("Run {}", line(word("command").unwrap_or("a command"))),
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => match file {
            Some(file) => format!("Change {file}"),
            None => line(word("description").unwrap_or("Change files")),
        },
        "Delete" => format!("Delete {}", file.unwrap_or("files")),
        "Read" => format!("Read {}", file.unwrap_or("a file")),
        _ => {
            let about = word("command").or(file).or(word("pattern")).or(word("query")).or(word("url")).or(word("description"));
            let tool = tool.strip_prefix("mcp__catbot__").unwrap_or(tool);
            match about {
                Some(about) if about != tool => format!("{tool}: {}", line(about)),
                _ => tool.to_string(),
            }
        }
    }
}
