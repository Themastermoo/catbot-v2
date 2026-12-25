//! `memory_search` and `memory_read` for bots (`bot.tools/v1`).

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};

use crate::{MemoryAccess, SqliteMemoryIndex};

const MOST_HITS: usize = 10;
/// The most of a note shown at once, in characters.
const MOST_TEXT: usize = 24_000;

/// Says what a bot may find. The host knows; None: nothing.
pub trait MemoryReaders: Send + Sync {
    fn access(&self, bot_id: &str) -> Option<MemoryAccess>;
}

pub struct MemoryToolProvider {
    index: Arc<SqliteMemoryIndex>,
    readers: Arc<dyn MemoryReaders>,
}

impl MemoryToolProvider {
    pub fn new(index: Arc<SqliteMemoryIndex>, readers: Arc<dyn MemoryReaders>) -> Self {
        Self { index, readers }
    }
}

#[async_trait]
impl ToolProviderPort for MemoryToolProvider {
    fn provider_id(&self) -> &str {
        "memory-index"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        if self.readers.access(&ctx.bot_id).is_none() {
            return Vec::new();
        }
        vec![
            ToolDef {
                name: "memory_search".into(),
                description: "Search the notes you may read (your memory vault, the Codex, project documents) for words. Answers each note's bank, path and a piece of it.".into(),
                parameters: json!({ "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] }),
            },
            ToolDef {
                name: "memory_read".into(),
                description: "Read one note that memory_search found. A long note is shown in parts: give offset, in characters, to read on.".into(),
                parameters: json!({ "type": "object", "properties": {
                    "bank": { "type": "string" }, "path": { "type": "string" }, "offset": { "type": "integer" }
                }, "required": ["bank", "path"] }),
            },
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let Some(access) = self.readers.access(&ctx.bot_id) else { return ToolOutput::failed("This bot has no notes.") };
        let word = |key: &str| args[key].as_str().unwrap_or_default().to_string();
        let index = Arc::clone(&self.index);
        let job: Box<dyn FnOnce() -> ToolOutput + Send> = match tool {
            "memory_search" => {
                let query = word("query");
                Box::new(move || match index.search(&access, &query, MOST_HITS) {
                    Ok(hits) if hits.is_empty() => ToolOutput::ok("No matching notes."),
                    Ok(hits) => ToolOutput::ok(
                        hits.iter()
                            .map(|h| {
                                let summary = if h.summary.is_empty() { String::new() } else { format!(" — {}", h.summary) };
                                format!("- [{}] {}{summary}\n  {}", h.bank_id, h.rel_path, h.snippet.split_whitespace().collect::<Vec<_>>().join(" "))
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    ),
                    Err(e) => ToolOutput::failed(e.to_string()),
                })
            }
            "memory_read" => {
                let (bank, path, offset) = (word("bank"), word("path"), args["offset"].as_u64().unwrap_or(0) as usize);
                Box::new(move || match index.read_note(Some(&access), &bank, &path) {
                    Ok(text) => {
                        let part: String = text.chars().skip(offset).take(MOST_TEXT).collect();
                        let end = offset + part.chars().count();
                        let more = if text.chars().count() > end { format!("\n… (read on with offset {end})") } else { String::new() };
                        ToolOutput::ok(part + &more)
                    }
                    Err(e) => ToolOutput::failed(e.to_string()),
                })
            }
            other => return ToolOutput::failed(format!("There's no tool called {other}.")),
        };
        tokio::task::spawn_blocking(job).await.unwrap_or_else(|e| ToolOutput::failed(e.to_string()))
    }
}
