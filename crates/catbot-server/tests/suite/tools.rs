//! What bots reach outside the chat, through both doors.

use std::sync::Arc;

use catbot_foundation::HostConfig;
use catbot_server::assembly::AssembledHost;
use catbot_server::{build_remote_router, build_router};
use serde_json::{Value, json};
use turn_port::{ApprovalAsk, ApprovalAskPort, ToolProviderPort};

struct Doors {
    host: Arc<AssembledHost>,
    home: String,
    remote: String,
    key: String,
    servers: Vec<tokio::task::JoinHandle<()>>,
    tmp: tempfile::TempDir,
}

impl Drop for Doors {
    fn drop(&mut self) {
        for task in self.servers.drain(..) {
            task.abort();
        }
        let _ = self.host.shutdown();
    }
}

async fn serve(app: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let door = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", door.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let _ = axum::serve(door, app).await;
    });
    (base, task)
}

async fn doors() -> Doors {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::isolated_for_test(tmp.path());
    let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();
    let (home, home_task) = serve(build_router(Arc::clone(&host))).await;
    let (remote, remote_task) = serve(build_remote_router(Arc::clone(&host))).await;
    let code = host.remote_door.create_pairing_code().unwrap();
    let paired: Value = reqwest::Client::new().post(format!("{remote}/rpc/v1/devices/pair")).json(&json!({ "code": code.code, "name": "Phone" })).send().await.unwrap().json().await.unwrap();
    let key = paired["key"].as_str().unwrap().into();
    Doors { host, home, remote, key, servers: vec![home_task, remote_task], tmp }
}

impl Doors {
    async fn call(&self, method: &str, door: &str, path: &str, body: Value) -> (u16, Value) {
        let mut req = reqwest::Client::new().request(method.parse().unwrap(), format!("{door}{path}"));
        if door == self.remote {
            req = req.bearer_auth(&self.key);
        }
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        (resp.status().as_u16(), resp.json().await.unwrap_or_default())
    }
}

#[tokio::test]
async fn a_published_page_is_shut_in_at_both_doors_and_gone_when_taken_down() {
    let d = doors().await;
    let (status, made) = d.call("POST", &d.home, "/rpc/v1/pages", json!({ "slug": "garden", "title": "Garden", "body": "<script>1</script>" })).await;
    assert_eq!((status, made["url"].as_str()), (200, Some("/pages/garden")));
    for door in [&d.home, &d.remote] {
        let page = reqwest::get(format!("{door}/pages/garden")).await.unwrap();
        let header = |name: &str| page.headers()[name].to_str().unwrap().to_string();
        let policy = header("content-security-policy");
        // An origin of its own, so no key kept by Catbot's page; and nothing to load or call.
        assert!(policy.starts_with("sandbox allow-scripts;") && !policy.contains("allow-same-origin"));
        assert!(policy.contains("default-src 'none'") && policy.contains("connect-src 'none'"));
        assert!(!policy.replace("frame-ancestors 'self'", "").contains("'self'") && !policy.contains("http"));
        assert_eq!((header("referrer-policy").as_str(), header("cache-control").as_str()), ("no-referrer", "no-store"));
    }
    // What a sandboxed page's own request would look like at the home door.
    let from_page = reqwest::Client::new().get(format!("{}/rpc/v1/pages", d.home)).header("origin", "null").send().await.unwrap();
    assert_eq!(from_page.status(), 403);

    assert_eq!(d.call("POST", &d.remote, "/rpc/v1/pages", json!({ "slug": "x", "body": "x" })).await.0, 405);
    assert_eq!(d.call("DELETE", &d.remote, "/rpc/v1/pages/garden", Value::Null).await.0, 200);
    for door in [&d.home, &d.remote] {
        assert_eq!(reqwest::get(format!("{door}/pages/garden")).await.unwrap().status(), 404);
    }
    assert_eq!(d.call("DELETE", &d.home, "/rpc/v1/pages/garden", Value::Null).await.0, 404);
}

#[tokio::test]
async fn an_apps_key_is_saved_at_home_and_shown_nowhere() {
    let d = doors().await;
    let app = json!({ "server_id": "notes", "name": "Notes", "transport": "http", "target": "http://127.0.0.1:9/mcp", "headers": [{ "name": "Authorization", "value": "Bearer abcdef-9876" }] });
    let (status, made) = d.call("POST", &d.home, "/rpc/v1/mcp/servers", app.clone()).await;
    assert_eq!(status, 200);
    assert!(made["server"]["problem"].is_string(), "nothing answers there, and it says so");
    for door in [&d.home, &d.remote] {
        let shown = d.call("GET", door, "/rpc/v1/mcp/servers", Value::Null).await.1;
        assert_eq!(shown["servers"][0]["headers"][0]["value"], "••••9876");
        assert!(!shown.to_string().contains("abcdef"));
    }
    let (_, set) = d.call("PUT", &d.home, "/rpc/v1/mcp/servers/notes/bots", json!({ "bot_ids": ["ada"] })).await;
    assert_eq!(set["server"]["bot_ids"], json!(["ada"]));
    assert_eq!(d.call("POST", &d.remote, "/rpc/v1/mcp/servers", app).await.0, 405, "a phone can't add one");
    assert_eq!(d.call("DELETE", &d.remote, "/rpc/v1/mcp/servers/notes", Value::Null).await.0, 404);

    let file = d.host.home_dir.join("secrets/connections.json");
    assert!(std::fs::read_to_string(&file).unwrap().contains("abcdef-9876"));
    assert_eq!(d.call("DELETE", &d.home, "/rpc/v1/mcp/servers/notes", Value::Null).await.0, 200);
    assert!(!std::fs::read_to_string(&file).unwrap().contains("abcdef-9876"));
}

#[tokio::test]
async fn a_mailbox_that_does_not_let_catbot_in_is_not_kept() {
    let d = doors().await;
    let mailbox = json!({ "account_id": "me", "from_address": "sam@y.com", "password": "pw-123456", "smtp_host": "127.0.0.1", "smtp_port": 9, "smtp_security": "plain" });
    let (status, said) = d.call("POST", &d.home, "/rpc/v1/email/accounts", mailbox).await;
    assert!(status == 400 && said["error"].is_string() && !said.to_string().contains("pw-123456"));
    assert_eq!(d.call("GET", &d.home, "/rpc/v1/email/accounts", Value::Null).await.1["accounts"], json!([]));
    assert_eq!(d.call("GET", &d.remote, "/rpc/v1/email/accounts", Value::Null).await.0, 404);
}

#[tokio::test]
async fn a_question_of_a_tool_reaches_the_desk_and_a_closing_catbot_says_no() {
    let d = doors().await;
    let ask = ApprovalAsk { ask_id: uuid::Uuid::new_v4(), turn_id: uuid::Uuid::new_v4(), thread_id: None, bot_id: "ada".into(), action_kind: "page.publish".into(), summary: String::new(), detail: String::new(), choices: vec![] };
    let host = Arc::clone(&d.host);
    let waits = tokio::spawn(async move { host.tools.ask.ask(ask).await });
    while d.host.approval_desk.open().is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    d.host.close_chat().await;
    assert!(!waits.await.unwrap().allows());
}

#[tokio::test]
async fn skills_are_added_given_and_removed() {
    let d = doors().await;
    let text = "---\nname: bed-plan\ndescription: Lay out beds.\n---\nMeasure first.";
    assert_eq!(d.call("POST", &d.home, "/rpc/v1/skills", json!({ "text": text })).await.0, 200);
    let steps = json!({ "script": { "skill_id": "pack", "name": "Pack", "description": "Packs.", "steps": [{ "name": "list", "action": "ls" }] } });
    assert_eq!(d.call("POST", &d.home, "/rpc/v1/skills", steps).await.0, 200);
    for id in ["bed-plan", "pack"] {
        let (status, made) = d.call("PATCH", &d.home, &format!("/rpc/v1/skills/{id}"), json!({ "bot_ids": ["ada"], "enabled": true })).await;
        assert_eq!((status, &made["skill"]["bot_ids"]), (200, &json!(["ada"])));
    }
    let shown = d.call("GET", &d.remote, "/rpc/v1/skills", Value::Null).await.1;
    assert_eq!(shown["skills"].as_array().unwrap().iter().map(|s| s["kind"].as_str().unwrap()).collect::<Vec<_>>(), ["skill", "script"]);
    assert_eq!(d.call("PATCH", &d.remote, "/rpc/v1/skills/pack", json!({ "enabled": false })).await.0, 404);
    for id in ["bed-plan", "pack"] {
        assert_eq!(d.call("DELETE", &d.home, &format!("/rpc/v1/skills/{id}"), Value::Null).await.0, 200);
    }
    assert_eq!(d.call("GET", &d.home, "/rpc/v1/skills", Value::Null).await.1["skills"], json!([]));
}

#[tokio::test]
async fn pictures_and_comfyui_are_set_at_home_and_a_phone_looks() {
    let d = doors().await;
    let comfy = d.call("PUT", &d.home, "/rpc/v1/comfyui", json!({ "url": "http://127.0.0.1:9", "bot_ids": ["ada"], "image_workflow": "portrait" })).await;
    assert_eq!((comfy.0, &comfy.1["settings"]["bot_ids"], &comfy.1["open"]), (200, &json!(["ada"]), &json!(false)));
    assert_eq!(comfy.1["installs"], json!([]), "a test host looks in nobody's home");
    assert_eq!(d.call("PUT", &d.remote, "/rpc/v1/comfyui", json!({ "enabled": false })).await.0, 405);
    let shown = d.call("GET", &d.remote, "/rpc/v1/pictures/settings", Value::Null).await.1;
    assert!(shown["drawers"].as_array().unwrap().iter().any(|w| w["id"] == "comfyui"));

    assert_eq!(d.call("POST", &d.home, "/rpc/v1/pictures", json!({ "prompt": "a fox" })).await.1["error"], "who should draw it?");
    let mut events = d.host.foundation.lock().unwrap().registry.event_bus().subscribe();
    let (status, made) = d.call("POST", &d.remote, "/rpc/v1/pictures", json!({ "prompt": "a fox", "drawer": "comfyui", "bot_id": "ada" })).await;
    assert_eq!((status, made["picture"]["state"].as_str()), (200, Some("drawing")));
    for want in ["drawing", "failed"] {
        let event = tokio::time::timeout(std::time::Duration::from_secs(20), events.recv()).await.unwrap().unwrap();
        assert_eq!((event.topic.as_str(), event.payload["picture"]["state"].as_str()), ("picture.changed", Some(want)));
    }
}

#[tokio::test]
async fn every_provider_is_offered_and_a_bot_nobody_chose_gets_only_what_asks() {
    let d = doors().await;
    let ctx = turn_port::ToolContext { bot_id: "ada".into(), thread_id: None, turn_id: uuid::Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: d.tmp.path().into() };
    let (mut ids, mut names) = (vec![], vec![]);
    for p in d.host.tools.providers() {
        ids.push(p.provider_id().to_string());
        names.extend(p.tools(&ctx).await.into_iter().map(|t| t.name));
    }
    ids.sort();
    // The shelf keeps the first of two tools with one name, so the other would be lost unseen.
    let mut every = names.clone();
    for p in d.host.team.tool_providers() {
        every.extend(p.tools(&ctx).await.into_iter().map(|t| t.name));
    }
    let shelf = d.host.tool_shelf.tools(&ctx).await;
    for name in &every {
        assert_eq!(every.iter().filter(|n| *n == name).count(), 1, "{name} is there twice");
        assert!(shelf.iter().any(|t| t.name == *name), "{name} is not on the shelf");
    }
    // Offered or not by the keys on the computer that runs this.
    names.retain(|n| n != "picture_make");
    assert_eq!(ids, ["app-connectors", "blender-link", "bot-computers", "comfy-client", "composio-client", "email-box", "mcp-client", "picture-maker", "secret-broker", "skills-runner"]);
    assert_eq!(names, ["page_publish", "page_list", "page_take_down", "skill_offer"]);
    assert_eq!(d.call("PUT", &d.remote, "/rpc/v1/blender", json!({ "enabled": true })).await.0, 405);
    assert_eq!(d.call("PUT", &d.home, "/rpc/v1/blender", json!({ "bot_ids": ["ada"] })).await.1["bot_ids"], json!(["ada"]));
}
