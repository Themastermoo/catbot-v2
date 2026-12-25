//! Connected apps over MCP (`apps.mcp/v2`): programs that give bots tools, run on this computer (a
//! command) or reached at a link.
//!
//! - `link`: one server's connection. Commands speak over their input and output, links speak
//!   Streamable HTTP. Greets the server, keeps its session, answers its pings, cancels.
//! - `links`: the open connections, started when needed and again after a crash.
//! - `servers`: which apps there are, their keys, their tools, and the bots chosen for each.
//! - `provider`: the bots' side (`bot.tools/v1`). A tool its server marks as only reading runs at
//!   once; any other call asks the person first, showing exactly what would be sent.
//!
//! What an app answers is untrusted, so it goes to the bot fenced.

mod http;
mod link;
mod links;
mod provider;
mod servers;
mod stdio;

pub use link::{LinkError, Reach};
pub use links::Links;
pub use provider::{McpApps, tool_name};
pub use servers::{Pair, ServerChange, ServerRecord, Servers, ToolSpec, Transport, migrations};

pub const CONTRACT: &str = "apps.mcp/v2";
