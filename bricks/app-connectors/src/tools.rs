//! The bots' side: publish a page, change it, take it down.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

use crate::{SqliteAppConnectors, validate_page_slug};

pub struct PageTools {
    pages: Arc<SqliteAppConnectors>,
    ask: Arc<dyn ApprovalAskPort>,
}

impl PageTools {
    pub fn new(pages: Arc<SqliteAppConnectors>, ask: Arc<dyn ApprovalAskPort>) -> Self {
        Self { pages, ask }
    }

    async fn allowed(&self, ctx: &ToolContext, kind: &str, summary: String, detail: String) -> Result<(), String> {
        let ask = ApprovalAsk {
            ask_id: Uuid::new_v4(),
            turn_id: ctx.turn_id,
            thread_id: ctx.thread_id,
            bot_id: ctx.bot_id.clone(),
            action_kind: kind.into(),
            summary,
            detail,
            choices: vec![],
        };
        match self.ask.ask(ask).await {
            answer if answer.allows() => Ok(()),
            ApprovalAnswer::Deny { reason: Some(why) } => Err(format!("The person said no: {why}")),
            _ => Err("The person said no. Don't ask again unless they bring it up.".into()),
        }
    }

    /// A bot changes only its own pages.
    fn owner_of(&self, slug: &str) -> Result<Option<String>, String> {
        validate_page_slug(slug).map_err(|e| e.to_string())?;
        Ok(self.pages.get_published_page(slug).ok().map(|p| p.bot_id))
    }

    async fn publish(&self, ctx: &ToolContext, args: &Value) -> Result<String, String> {
        let slug = args["slug"].as_str().unwrap_or_default().trim();
        let title = args["title"].as_str().unwrap_or_default().trim();
        let html = args["html"].as_str().filter(|h| !h.trim().is_empty()).ok_or("the page needs its html")?;
        let owner = self.owner_of(slug)?;
        if owner.as_ref().is_some_and(|o| *o != ctx.bot_id) {
            return Err(format!("/pages/{slug} is another bot's page; choose another slug"));
        }
        let summary = if owner.is_some() { format!("Change the page /pages/{slug}") } else { format!("Publish a page at /pages/{slug}") };
        self.allowed(ctx, "page.publish", summary, format!("Title: {title}\nAddress: /pages/{slug} (anyone who can reach Catbot's door can open it)\n\n{html}")).await?;
        // Someone else may have taken the address while the person decided.
        if self.owner_of(slug)? != owner {
            return Err(format!("/pages/{slug} changed meanwhile; look at page_list and try again"));
        }
        let page = self.pages.publish_page(slug.into(), title.into(), ctx.bot_id.clone(), html.into()).map_err(|e| e.to_string())?;
        Ok(format!("Published: /pages/{}", page.slug))
    }

    async fn take_down(&self, ctx: &ToolContext, args: &Value) -> Result<String, String> {
        let slug = args["slug"].as_str().unwrap_or_default().trim();
        match self.owner_of(slug)? {
            Some(owner) if owner == ctx.bot_id => {}
            _ => return Err(format!("you have no page at /pages/{slug}")),
        }
        self.allowed(ctx, "page.take_down", format!("Take down /pages/{slug}"), format!("/pages/{slug} stops answering.")).await?;
        self.pages.take_down_page(slug).map_err(|e| e.to_string())?;
        Ok(format!("/pages/{slug} is down."))
    }
}

#[async_trait]
impl ToolProviderPort for PageTools {
    fn provider_id(&self) -> &str {
        "app-connectors"
    }

    async fn tools(&self, _ctx: &ToolContext) -> Vec<ToolDef> {
        let slug = json!({ "type": "string", "description": "Lowercase letters, digits and hyphens." });
        let def = |name: &str, description: &str, properties: Value, required: &[&str]| ToolDef { name: name.into(), description: description.into(), parameters: json!({ "type": "object", "properties": properties, "required": required }) };
        vec![
            def(
                "page_publish",
                "Publish a web page at /pages/<slug>, or change one of yours by publishing at its slug again. The person approves it first. Put everything in the one HTML file: styles, scripts and pictures (as data: links). The page can't load or call any address.",
                json!({ "slug": slug, "title": { "type": "string" }, "html": { "type": "string" } }),
                &["slug", "title", "html"],
            ),
            def("page_list", "List the pages you published.", json!({}), &[]),
            def("page_take_down", "Take down one of your pages. The person approves it first.", json!({ "slug": slug }), &["slug"]),
        ]
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        let done = match tool {
            "page_publish" => self.publish(ctx, args).await,
            "page_take_down" => self.take_down(ctx, args).await,
            "page_list" => self.pages.list_published_pages().map_err(|e| e.to_string()).map(|all| {
                let mine: Vec<String> = all.iter().filter(|p| p.bot_id == ctx.bot_id).map(|p| format!("/pages/{}: {}", p.slug, p.title)).collect();
                if mine.is_empty() { "You have no published pages.".into() } else { mine.join("\n") }
            }),
            other => Err(format!("unknown page tool {other}")),
        };
        match done {
            Ok(text) => ToolOutput::ok(text),
            Err(why) => ToolOutput::failed(why),
        }
    }
}
