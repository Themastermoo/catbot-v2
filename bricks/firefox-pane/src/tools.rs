//! Bot tool provider for Catbot's embedded Firefox (`firefox-pane`).
//!
//! Whenever a bot calls `browser_open`, Catbot's managed Firefox boots automatically,
//! navigates to the page, opens the `🦊 Firefox` Fences card in the UI via SSE, and
//! returns a compact text + links summary so the bot can read and drive the page.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};

use crate::{FirefoxPane, InputEvent, KeepScreenshot};

pub struct FirefoxTools {
    pane: Arc<FirefoxPane>,
    keep_screenshot: Option<KeepScreenshot>,
}

impl FirefoxTools {
    pub fn new(pane: Arc<FirefoxPane>, keep_screenshot: Option<KeepScreenshot>) -> Self {
        Self {
            pane,
            keep_screenshot,
        }
    }
}

fn def(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolDef {
    ToolDef {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": properties,
            "required": required,
        }),
    }
}

#[async_trait]
impl ToolProviderPort for FirefoxTools {
    fn provider_id(&self) -> &str {
        "firefox-pane"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        let s = json!({ "type": "string" });
        let n = json!({ "type": "integer" });
        let b = json!({ "type": "boolean" });
        vec![
            def(
                "browser_open",
                "Open a webpage or web search in Catbot's built-in Firefox card so the user sees it right inside the app, and return the page title, text, and clickable links.",
                json!({
                    "url": { "type": "string", "description": "Full URL (https://...), domain, or search query" },
                    "new_tab": { "type": "boolean", "description": "Open in a new tab instead of replacing the current tab" }
                }),
                &["url"],
            ),
            def(
                "browser_read_page",
                "Read the current page's title, URL, readable text, and top clickable links/buttons with coordinates in Catbot's built-in Firefox.",
                json!({
                    "max_chars": { "type": "integer", "description": "Maximum text characters to return (default 5000)" }
                }),
                &[],
            ),
            def(
                "browser_click",
                "Click a button, link, or coordinate on the active webpage in Catbot's built-in Firefox.",
                json!({
                    "target": { "type": "string", "description": "CSS selector or visible button/link text to click" },
                    "x": n,
                    "y": n
                }),
                &[],
            ),
            def(
                "browser_type",
                "Type text into the focused input (or a matching selector/placeholder) in Catbot's built-in Firefox, optionally pressing Enter.",
                json!({
                    "text": s,
                    "selector": { "type": "string", "description": "Optional CSS selector or input placeholder to focus first" },
                    "submit": b
                }),
                &["text"],
            ),
            def(
                "browser_scroll",
                "Scroll the active webpage in Catbot's built-in Firefox.",
                json!({
                    "direction": { "type": "string", "enum": ["down", "up", "top", "bottom"] },
                    "amount": { "type": "integer", "description": "Pixels to scroll (default 500)" }
                }),
                &["direction"],
            ),
            def(
                "browser_back",
                "Navigate back one page in Catbot's built-in Firefox.",
                json!({}),
                &[],
            ),
            def(
                "browser_screenshot",
                "Capture a PNG screenshot of Catbot's built-in Firefox and save it to Artifacts.",
                json!({
                    "name": { "type": "string", "description": "Optional filename label" }
                }),
                &[],
            ),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let actor = format!("@{}", ctx.bot_id);
        match tool {
            "browser_open" => {
                let url = args["url"].as_str().unwrap_or_default().trim();
                let new_tab = args["new_tab"].as_bool().unwrap_or(false);
                if url.is_empty() {
                    return ToolOutput::failed("Provide a URL or search query.");
                }
                match self.pane.navigate(url, new_tab, Some(&actor), true).await {
                    Ok(_) => match self.pane.read_page(5000).await {
                        Ok(snap) => ToolOutput::ok(format_snapshot(&snap)),
                        Err(_) => ToolOutput::ok(format!("Opened {url} in Catbot Firefox.")),
                    },
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            "browser_read_page" => {
                let max = args["max_chars"].as_u64().unwrap_or(5000) as usize;
                match self.pane.read_page(max).await {
                    Ok(snap) => ToolOutput::ok(format_snapshot(&snap)),
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            "browser_click" => {
                if let Some(target) = args["target"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    match self.pane.click_element(target, Some(&actor)).await {
                        Ok(label) => {
                            let snap = self.pane.read_page(3500).await.ok();
                            let tail = snap.map(|s| format!("\n\n{}", format_snapshot(&s))).unwrap_or_default();
                            ToolOutput::ok(format!("Clicked \"{label}\".{tail}"))
                        }
                        Err(e) => ToolOutput::failed(e.to_string()),
                    }
                } else if let (Some(x), Some(y)) = (args["x"].as_i64(), args["y"].as_i64()) {
                    let ev = InputEvent::Click {
                        x: x as i32,
                        y: y as i32,
                        button: 0,
                        double: false,
                    };
                    match self.pane.send_input(ev, Some(&actor)).await {
                        Ok(st) => ToolOutput::ok(format!("Clicked ({x}, {y}). Now at: {} ({})", st.title, st.url)),
                        Err(e) => ToolOutput::failed(e.to_string()),
                    }
                } else {
                    ToolOutput::failed("Provide either `target` (text/CSS selector) or `x` and `y` coordinates.")
                }
            }
            "browser_type" => {
                let text = args["text"].as_str().unwrap_or_default();
                let selector = args["selector"].as_str();
                let submit = args["submit"].as_bool().unwrap_or(false);
                match self.pane.type_into(text, selector, submit, Some(&actor)).await {
                    Ok(()) => {
                        let snap = self.pane.read_page(3500).await.ok();
                        let tail = snap.map(|s| format!("\n\n{}", format_snapshot(&s))).unwrap_or_default();
                        ToolOutput::ok(format!("Typed into Firefox.{tail}"))
                    }
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            "browser_scroll" => {
                let dir = args["direction"].as_str().unwrap_or("down");
                let amount = args["amount"].as_i64().unwrap_or(500).clamp(50, 4000) as i32;
                let dy = match dir {
                    "up" => -amount,
                    "top" => -12_000,
                    "bottom" => 12_000,
                    _ => amount,
                };
                let ev = InputEvent::Scroll {
                    x: 400,
                    y: 300,
                    delta_x: 0,
                    delta_y: dy,
                };
                match self.pane.send_input(ev, Some(&actor)).await {
                    Ok(_) => ToolOutput::ok(format!("Scrolled {dir}.")),
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            "browser_back" => match self.pane.back(Some(&actor)).await {
                Ok(st) => ToolOutput::ok(format!("Went back to {} ({}).", st.title, st.url)),
                Err(e) => ToolOutput::failed(e.to_string()),
            },
            "browser_screenshot" => {
                let label = args["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("firefox-capture");
                let safe: String = label
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
                    .collect();
                let filename = format!("{safe}.png");
                match self.pane.frame_png(true).await {
                    Ok((png, _, url, title)) => {
                        if let Some(keep) = &self.keep_screenshot {
                            match keep(&filename, png) {
                                Ok(id) => ToolOutput::ok(format!(
                                    "Saved screenshot `{filename}` (asset {id}) of {title} ({url})."
                                )),
                                Err(e) => ToolOutput::failed(e),
                            }
                        } else {
                            ToolOutput::ok(format!("Captured screenshot of {title} ({url})."))
                        }
                    }
                    Err(e) => ToolOutput::failed(e.to_string()),
                }
            }
            other => ToolOutput::failed(format!("Unknown browser tool: {other}")),
        }
    }
}

fn format_snapshot(snap: &crate::PageSnapshot) -> String {
    let mut out = format!("Title: {}\nURL: {}\n", snap.title, snap.url);
    if !snap.text.is_empty() {
        out.push_str("\n--- Page Text ---\n");
        out.push_str(&snap.text);
        out.push('\n');
    }
    if !snap.links.is_empty() {
        out.push_str("\n--- Interactive Links/Buttons (top 20) ---\n");
        for link in snap.links.iter().take(20) {
            if link.href.is_empty() {
                out.push_str(&format!("- [{}] ({}, {})\n", link.text, link.x, link.y));
            } else {
                out.push_str(&format!(
                    "- [{}] -> {} ({}, {})\n",
                    link.text, link.href, link.x, link.y
                ));
            }
        }
    }
    out
}
