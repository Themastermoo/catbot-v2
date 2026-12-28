//! `bot.tools/v1` provider exposing `pdf_create` and `pdf_read` to every Catbot V2 bot.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;
use workspace_tools::BotFolders;

const WRITE_KIND: &str = "fs.write";

use crate::creator::{PageSize, PdfOptions, PdfTheme, create_pdf_from_markdown, create_pdf_from_office, is_office_extension};
use crate::reader::read_pdf_file;

/// Stores a generated PDF on the Catbot Asset Bus (`filename`, `pdf_bytes`) -> `asset_id`.
pub type KeepPdf = Arc<dyn Fn(&str, &[u8]) -> Result<Uuid, String> + Send + Sync>;

pub struct PdfToolProvider {
    folders: Arc<dyn BotFolders>,
    asks: Arc<dyn ApprovalAskPort>,
    keep: KeepPdf,
}

impl PdfToolProvider {
    pub fn new(folders: Arc<dyn BotFolders>, asks: Arc<dyn ApprovalAskPort>, keep: KeepPdf) -> Self {
        Self { folders, asks, keep }
    }

    async fn ask(&self, ctx: &ToolContext, summary: String, detail: String) -> Result<(), String> {
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(),
            turn_id: ctx.turn_id,
            thread_id: ctx.thread_id,
            bot_id: ctx.bot_id.clone(),
            action_kind: WRITE_KIND.into(),
            summary,
            detail,
            choices: Vec::new(),
        };
        match self.asks.ask(ask).await {
            answer if answer.allows() => Ok(()),
            ApprovalAnswer::Deny { reason: Some(why) } => Err(format!("The person said no: {why}")),
            _ => Err("The person said no.".into()),
        }
    }

    async fn run_create(&self, ctx: &ToolContext, args: &Value) -> Result<ToolOutput, String> {
        let ws = self.folders.folders(ctx).ok_or("Catbot does not know this bot's folders.")?;
        let title = args["title"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let source_path = args["source_path"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let markdown = args["markdown"].as_str().filter(|s| !s.trim().is_empty());
        let output_path = args["output_path"].as_str().map(str::trim).filter(|s| !s.is_empty());

        if source_path.is_none() && markdown.is_none() {
            return Err("pdf_create needs either `markdown` text or a `source_path` to a Markdown/text/Office file.".into());
        }

        let resolved_title = if let Some(t) = title {
            t.to_string()
        } else if let Some(sp) = source_path {
            Path::new(sp)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Document")
                .to_string()
        } else {
            "Document".into()
        };

        let opts = PdfOptions {
            title: resolved_title.clone(),
            subtitle: args["subtitle"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            author: args["author"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| Some(ctx.bot_id.clone())),
            date: args["date"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| Some(chrono::Local::now().format("%Y-%m-%d").to_string())),
            page_size: args["page_size"].as_str().map(PageSize::parse).unwrap_or_default(),
            landscape: args["landscape"].as_bool().unwrap_or(false),
            theme: args["theme"].as_str().map(PdfTheme::parse).unwrap_or_default(),
        };

        // Render PDF on a blocking thread (or import an already-built .pdf directly into Catbot's PDFs box).
        let rendered = if let Some(sp) = source_path {
            let file = ws.resolve_read(sp)?;
            let is_existing_pdf = file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
            if is_existing_pdf {
                let bytes = tokio::fs::read(&file)
                    .await
                    .map_err(|e| format!("couldn't read {}: {e}", file.display()))?;
                if !bytes.starts_with(b"%PDF-") {
                    return Err(format!("{} is not a valid PDF file.", file.display()));
                }
                let page_count = crate::reader::quick_page_count(&bytes).max(1);
                crate::creator::RenderedPdf { bytes, page_count, engine: "imported-pdf" }
            } else if is_office_extension(&file) {
                tokio::task::spawn_blocking(move || create_pdf_from_office(&file))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?
            } else {
                let text = tokio::fs::read_to_string(&file)
                    .await
                    .map_err(|e| format!("couldn't read {}: {e}", file.display()))?;
                tokio::task::spawn_blocking(move || create_pdf_from_markdown(&text, &opts))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?
            }
        } else {
            let md = markdown.unwrap_or_default().to_string();
            tokio::task::spawn_blocking(move || create_pdf_from_markdown(&md, &opts))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?
        };

        let safe_name = sanitize_pdf_filename(output_path, &resolved_title);
        let asset_id = (self.keep)(&safe_name, &rendered.bytes)?;

        let mut saved_note = String::new();
        if let Some(out_given) = output_path {
            if ws.mode == "plan" {
                saved_note = " (Not written to disk because this bot is in plan mode; attached in chat instead.)".into();
            } else {
                let target = ws.resolve(out_given)?;
                let free_edits = matches!(ws.mode.as_str(), "acceptEdits" | "auto" | "bypassPermissions");
                if !free_edits {
                    self.ask(
                        ctx,
                        format!("Save PDF to {}", target.display()),
                        format!("{} ({} pages, {} bytes)", safe_name, rendered.page_count, rendered.bytes.len()),
                    )
                    .await?;
                }
                let target = ws.resolve(out_given)?;
                if let Some(parent) = target.parent() {
                    tokio::fs::create_dir_all(parent)
                        .await
                        .map_err(|e| format!("couldn't make {}: {e}", parent.display()))?;
                }
                tokio::fs::write(&target, &rendered.bytes)
                    .await
                    .map_err(|e| format!("couldn't write {}: {e}", target.display()))?;
                saved_note = format!(" Saved to {}.", target.display());
            }
        }

        let summary = format!(
            "Published PDF \"{}\" ({} page{}, {:.1} KB, engine: {}) to Catbot's PDFs box and attached it in chat.{}",
            safe_name,
            rendered.page_count,
            if rendered.page_count == 1 { "" } else { "s" },
            rendered.bytes.len() as f64 / 1024.0,
            rendered.engine,
            saved_note
        );
        Ok(ToolOutput {
            ok: true,
            text: summary,
            assets: vec![asset_id],
        })
    }

    async fn run_read(&self, ctx: &ToolContext, args: &Value) -> Result<ToolOutput, String> {
        let ws = self.folders.folders(ctx).ok_or("Catbot does not know this bot's folders.")?;
        let path_str = args["path"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("pdf_read needs `path`")?;
        let file = ws.resolve_read(path_str)?;
        let start_page = args["start_page"].as_u64().unwrap_or(1).max(1) as usize;
        let end_page = args["end_page"].as_u64().map(|n| n as usize).unwrap_or(start_page + 9);

        let res = tokio::task::spawn_blocking(move || read_pdf_file(&file, start_page, end_page))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;

        let mut header = vec![format!(
            "PDF: {} pages ({:.1} KB, reader: {})",
            res.info.page_count,
            res.info.size_bytes as f64 / 1024.0,
            res.info.engine
        )];
        if let Some(t) = &res.info.title {
            header.push(format!("Title: {t}"));
        }
        if let Some(a) = &res.info.author {
            header.push(format!("Author: {a}"));
        }
        header.push(format!("Showing pages {}–{} of {}", res.start_page, res.end_page, res.info.page_count));
        let body = if res.text.trim().is_empty() {
            "(No selectable text extracted on these pages — this PDF may be scanned images.)".to_string()
        } else {
            res.text
        };
        Ok(ToolOutput::ok(format!("{}\n\n{}", header.join(" | "), body)))
    }
}

fn sanitize_pdf_filename(output_path: Option<&str>, title: &str) -> String {
    let raw = output_path
        .and_then(|p| Path::new(p).file_name().and_then(|s| s.to_str()))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(title);
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    cleaned = cleaned.trim().trim_start_matches('.').to_string();
    if cleaned.is_empty() {
        cleaned = "document".into();
    }
    if !cleaned.to_ascii_lowercase().ends_with(".pdf") {
        cleaned.push_str(".pdf");
    }
    if cleaned.len() > 120 {
        cleaned.truncate(116);
        cleaned.push_str(".pdf");
    }
    cleaned
}

#[async_trait]
impl ToolProviderPort for PdfToolProvider {
    fn provider_id(&self) -> &str {
        "pdf-craft"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        vec![
            ToolDef {
                name: "pdf_create".into(),
                description: "Create or publish a PDF into Catbot's PDFs box and attach it in chat. Pass Markdown text (`markdown`), OR pass `source_path` to convert an existing `.md`, `.txt`, `.html`, `.docx`, `.odt`, `.xlsx`, `.pptx` file—or pass an already-built `.pdf` file in `source_path` to publish it straight into Catbot's PDFs box. Supports headings, bold/italic/code, lists, shaded tables, code blocks, blockquotes, themes (`clean`, `classic`, `minimal`), and page sizes (`letter`, `a4`, `legal`).".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "title": { "type": "string", "description": "Document title (shown in header, metadata, and default filename)." },
                        "markdown": { "type": "string", "description": "Markdown content to render into a styled PDF." },
                        "source_path": { "type": "string", "description": "Path to an existing Markdown, text, HTML, or Office file to convert directly into PDF." },
                        "output_path": { "type": "string", "description": "Optional path to also save the .pdf on disk (e.g. 'study.pdf')." },
                        "subtitle": { "type": "string", "description": "Optional subtitle on page 1." },
                        "author": { "type": "string", "description": "Optional author shown in PDF metadata and footer." },
                        "page_size": { "type": "string", "enum": ["letter", "a4", "legal"] },
                        "landscape": { "type": "boolean" },
                        "theme": { "type": "string", "enum": ["clean", "classic", "minimal"] }
                    }
                }),
            },
            ToolDef {
                name: "pdf_read".into(),
                description: "Read metadata and extract text from a PDF file by page range (`start_page` to `end_page`, default up to 10 pages per call).".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to the .pdf file to read." },
                        "start_page": { "type": "integer", "description": "1-based first page to read (default 1)." },
                        "end_page": { "type": "integer", "description": "1-based last page to read (default start_page + 9)." }
                    },
                    "required": ["path"]
                }),
            },
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let res = match tool {
            "pdf_create" => self.run_create(ctx, args).await,
            "pdf_read" => self.run_read(ctx, args).await,
            other => Err(format!("There's no tool called {other}.")),
        };
        res.unwrap_or_else(ToolOutput::failed)
    }
}
