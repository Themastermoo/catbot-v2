//! The helper itself: an MCP server on stdin and stdout. Each request runs on its own, so a
//! question that waits for the person doesn't hold up another tool.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::tools::DoorClient;
use crate::{NO_SOCKET, broker};

pub async fn serve(socket: &Path) -> std::io::Result<()> {
    let tools = Arc::new(DoorClient::from_env());
    let socket: Option<Arc<Path>> = (socket != Path::new(NO_SOCKET)).then(|| socket.into());
    let (out, mut lines_out) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(message) = lines_out.recv().await {
            if stdout.write_all(format!("{message}\n").as_bytes()).await.is_err() || stdout.flush().await.is_err() {
                return;
            }
        }
    });
    let mut running = tokio::task::JoinSet::new();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        // A notification wants no answer.
        if message["id"].is_null() {
            continue;
        }
        let (out, tools, socket) = (out.clone(), tools.clone(), socket.clone());
        running.spawn(async move {
            let mut reply = json!({ "jsonrpc": "2.0", "id": message["id"] });
            match answer(&message, tools.as_ref().as_ref(), socket.as_deref()).await {
                Ok(result) => reply["result"] = result,
                Err((code, why)) => reply["error"] = json!({ "code": code, "message": why }),
            }
            let _ = out.send(reply);
        });
    }
    // The program is gone: nobody waits for what is still running.
    running.abort_all();
    while running.join_next().await.is_some() {}
    drop(out);
    let _ = writer.await;
    Ok(())
}

async fn answer(message: &Value, tools: Option<&DoorClient>, socket: Option<&Path>) -> Result<Value, (i64, String)> {
    let params = &message["params"];
    match message["method"].as_str().unwrap_or_default() {
        "initialize" => Ok(json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2024-11-05"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "catbot", "version": env!("CARGO_PKG_VERSION") },
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let mut list = Vec::new();
            if socket.is_some() {
                list.push(json!({
                    "name": "approve",
                    "description": "Ask the person who owns this bot whether a tool use is allowed",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "tool_name": { "type": "string" }, "input": { "type": "object" }, "tool_use_id": { "type": "string" } },
                        "required": ["tool_name", "input"],
                    },
                }));
            }
            if let Some(tools) = tools {
                match tools.call("tools/list", json!({})).await {
                    Ok(listed) => list.extend(listed["tools"].as_array().cloned().unwrap_or_default()),
                    // Approvals still work without the tools.
                    Err(why) => eprintln!("Catbot's tools aren't there: {why}"),
                }
            }
            Ok(json!({ "tools": list }))
        }
        "tools/call" if params["name"] == "approve" && socket.is_some() => {
            let args = &params["arguments"];
            let input = if args["input"].is_object() { args["input"].clone() } else { json!({}) };
            let decision = broker::ask(socket.expect("checked"), args["tool_name"].as_str().unwrap_or("tool"), input).await;
            Ok(json!({ "content": [{ "type": "text", "text": decision.to_string() }] }))
        }
        "tools/call" => match tools {
            Some(tools) => Ok(tools.call("tools/call", params.clone()).await.unwrap_or_else(|why| json!({ "content": [{ "type": "text", "text": why }], "isError": true }))),
            None => Err((-32602, "no such tool".into())),
        },
        other => Err((-32601, format!("method not found: {other}"))),
    }
}
