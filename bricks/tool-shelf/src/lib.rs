//! Every brick's tools for bots, as one list.

mod door;
mod on_demand;

use std::collections::HashSet;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde_json::Value;
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};

pub use door::{DoorAnswer, DoorPass, ReadPicture, ToolDoor};
pub use on_demand::{OnDemand, TOOL, TOOL_DETAILS};

#[derive(Default)]
pub struct ToolShelf {
    providers: RwLock<Vec<Arc<dyn ToolProviderPort>>>,
}

impl ToolShelf {
    pub fn new() -> Self {
        Self::default()
    }

    /// Puts a brick's tools on the shelf, in place of an older provider with the same id.
    pub fn add(&self, provider: Arc<dyn ToolProviderPort>) {
        let mut all = self.providers.write().unwrap_or_else(|e| e.into_inner());
        match all.iter().position(|p| p.provider_id() == provider.provider_id()) {
            Some(at) => all[at] = provider,
            None => all.push(provider),
        }
    }

    pub fn remove(&self, provider_id: &str) {
        self.providers.write().unwrap_or_else(|e| e.into_inner()).retain(|p| p.provider_id() != provider_id);
    }

    fn all(&self) -> Vec<Arc<dyn ToolProviderPort>> {
        self.providers.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Each provider with the tools that are its own.
    async fn listed(&self, ctx: &ToolContext) -> Vec<(Arc<dyn ToolProviderPort>, Vec<ToolDef>)> {
        let mut names = HashSet::new();
        let mut out = Vec::new();
        for provider in self.all() {
            let mut tools = provider.tools(ctx).await;
            tools.retain(|t| names.insert(t.name.clone()));
            out.push((provider, tools));
        }
        out
    }
}

#[async_trait]
impl ToolProviderPort for ToolShelf {
    fn provider_id(&self) -> &str {
        "tool-shelf"
    }

    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        self.listed(ctx).await.into_iter().flat_map(|(_, tools)| tools).collect()
    }

    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        for provider in self.all() {
            if provider.tools(ctx).await.iter().any(|t| t.name == tool) {
                return provider.call(ctx, tool, args).await;
            }
        }
        ToolOutput::failed(format!("There's no tool called {tool}."))
    }
}
