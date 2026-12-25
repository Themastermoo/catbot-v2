use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use tool_shelf::{DoorAnswer, OnDemand, TOOL, TOOL_DETAILS, ToolDoor, ToolShelf};
use turn_port::{ToolContext, ToolDef, ToolOutput, ToolProviderPort};
use uuid::Uuid;

struct Brick(&'static str, &'static [&'static str]);
#[async_trait]
impl ToolProviderPort for Brick {
    fn provider_id(&self) -> &str {
        self.0
    }
    async fn tools(&self, ctx: &ToolContext) -> Vec<ToolDef> {
        let allowed = self.0 != "mail" || ctx.bot_id == "mia";
        let def = |n: &&str| ToolDef { name: n.to_string(), description: format!("Does {n}. And more."), parameters: json!({ "type": "object", "properties": { "secret_arg": {} } }) };
        if allowed { self.1.iter().map(def).collect() } else { Vec::new() }
    }
    async fn call(&self, ctx: &ToolContext, tool: &str, args: &Value) -> ToolOutput {
        if tool == "slow" {
            std::future::pending::<()>().await;
        }
        let mut out = ToolOutput::ok(format!("{}:{tool}:{}:{args}", self.0, ctx.bot_id));
        out.assets.push(Uuid::nil());
        out
    }
}

fn shelf() -> Arc<ToolShelf> {
    let shelf = ToolShelf::new();
    shelf.add(Arc::new(Brick("files", &["read_file"])));
    shelf.add(Arc::new(Brick("mail", &["mail_search", "read_file", "slow"])));
    Arc::new(shelf)
}

fn who(bot: &str) -> ToolContext {
    ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: PathBuf::new() }
}

#[tokio::test]
async fn a_bot_reaches_only_its_own_tools_and_the_first_name_wins() {
    let shelf = shelf();
    let names = |tools: Vec<ToolDef>| tools.into_iter().map(|t| t.name).collect::<Vec<_>>();
    assert_eq!(names(shelf.tools(&who("mia")).await), ["read_file", "mail_search", "slow"]);
    assert_eq!(names(shelf.tools(&who("bob")).await), ["read_file"]);
    assert!(shelf.call(&who("mia"), "read_file", &json!({})).await.text.starts_with("files:"));
    assert!(!shelf.call(&who("bob"), "mail_search", &json!({})).await.ok);
    shelf.add(Arc::new(Brick("mail", &["mail_new"])));
    assert_eq!(names(shelf.tools(&who("mia")).await), ["read_file", "mail_new"], "a provider with the same id takes its place");
}

#[tokio::test]
async fn a_short_memory_gets_the_rest_on_demand() {
    let on_demand = OnDemand::new(shelf(), &["files"]);
    let mia = who("mia");
    let tools = on_demand.tools(&mia).await;
    assert_eq!(tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["read_file", TOOL, TOOL_DETAILS]);
    assert!(tools[1].description.ends_with("- mail_search: Does mail_search.\n- slow: Does slow."), "{}", tools[1].description);
    assert!(on_demand.call(&mia, TOOL_DETAILS, &json!({ "name": "mail_search" })).await.text.contains("secret_arg"));
    let used = on_demand.call(&mia, TOOL, &json!({ "name": "mail_search", "arguments": "{\"q\":1}" })).await;
    assert_eq!(used.text, "mail:mail_search:mia:{\"q\":1}");
    assert!(on_demand.call(&mia, TOOL, &json!({ "name": "nope" })).await.text.contains("Its tools: mail_search, slow."));
    assert_eq!(on_demand.tools(&who("bob")).await.len(), 1);
}

#[tokio::test]
async fn the_door_speaks_mcp_and_its_key_dies_with_the_turn() {
    let door = Arc::new(ToolDoor::new(shelf()));
    let pass = door.open(who("mia"));
    let key = pass.key().to_string();
    let ask = |method: &str, params: Value| json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
    let DoorAnswer::Json(hello) = door.answer(&key, &ask("initialize", json!({ "protocolVersion": "2025-03-26" }))).await else { panic!() };
    assert_eq!((hello["id"].as_i64(), hello["result"]["protocolVersion"].as_str()), (Some(7), Some("2025-03-26")));
    assert_eq!(door.answer(&key, &json!({ "method": "notifications/initialized" })).await, DoorAnswer::Accepted);
    let DoorAnswer::Json(list) = door.answer(&key, &ask("tools/list", json!({}))).await else { panic!() };
    assert_eq!(list["result"]["tools"][1]["name"], "mail_search");
    let DoorAnswer::Json(done) = door.answer(&key, &ask("tools/call", json!({ "name": "mail_search", "arguments": { "q": 1 } }))).await else { panic!() };
    assert_eq!(done["result"]["content"][0]["text"], "mail:mail_search:mia:{\"q\":1}");
    assert_eq!(pass.take_assets().len(), 1);
    assert_eq!(door.answer("guess", &ask("tools/list", json!({}))).await, DoorAnswer::NoKey);
    assert_ne!(door.open(who("mia")).key(), key);

    // A call still running when the turn ends goes with it.
    let (d, k) = (door.clone(), key.clone());
    let slow = tokio::spawn(async move { d.answer(&k, &json!({ "id": 1, "method": "tools/call", "params": { "name": "slow" } })).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    drop(pass);
    assert_eq!(slow.await.unwrap(), DoorAnswer::NoKey);
    assert_eq!(door.answer(&key, &ask("tools/list", json!({}))).await, DoorAnswer::NoKey);
}

#[tokio::test]
async fn a_picture_that_a_tool_made_comes_as_a_picture() {
    for (found, parts) in [(Some(("image/png".to_string(), vec![1, 2, 3])), 2), (None, 1)] {
        let door = ToolDoor::new(shelf()).with_pictures(Arc::new(move |_| found.clone()));
        let pass = door.open(who("mia"));
        let call = json!({ "id": 1, "method": "tools/call", "params": { "name": "mail_search" } });
        let DoorAnswer::Json(done) = door.answer(pass.key(), &call).await else { panic!() };
        let content = done["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), parts);
        if parts == 2 {
            assert_eq!(content[1], json!({ "type": "image", "data": "AQID", "mimeType": "image/png" }));
        }
    }
}
