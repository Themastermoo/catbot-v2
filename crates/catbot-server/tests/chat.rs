//! Chat through the home door, with a stand-in for Ollama on 127.0.0.1.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{Json, Router, extract::State, routing::post};
use catbot_foundation::HostConfig;
use catbot_server::{AssembledHost, build_router};
use serde_json::{Value, json};
use turn_port::ToolContext;

#[derive(Clone, Default)]
struct Ollama {
    says: Arc<Mutex<VecDeque<Value>>>,
    asked: Arc<Mutex<Vec<Value>>>,
}

async fn chat(State(ollama): State<Ollama>, Json(body): Json<Value>) -> Json<Value> {
    ollama.asked.lock().unwrap().push(body);
    let message = ollama.says.lock().unwrap().pop_front().unwrap_or_else(|| json!({ "content": "A fine name" }));
    Json(json!({ "message": message, "prompt_eval_count": 50, "eval_count": 5 }))
}

async fn listen(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    addr
}

struct Home {
    tmp: tempfile::TempDir,
    host: Arc<AssembledHost>,
    ollama: Ollama,
    base: String,
    http: reqwest::Client,
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

impl Home {
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("codex/Plan.md"), "# Plan\nbeans in the codex");
        write(&tmp.path().join("vault/Bots/Palette.md"), "beans, privately");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = HostConfig {
            home_dir: tmp.path().join("home"),
            listen_addr: addr,
            codex_vault: Some(tmp.path().join("codex")),
            memory_vault: Some(tmp.path().join("vault")),
        };
        let host = AssembledHost::boot(config, true, Some(vec![])).unwrap();
        let ollama = Ollama::default();
        let ai = listen(Router::new().route("/api/chat", post(chat)).with_state(ollama.clone())).await;
        host.engine_hub.set_url_override("ollama", format!("http://{ai}"));
        host.start_chat();
        let app = build_router(host.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { tmp, host, ollama, base: format!("http://{addr}"), http: reqwest::Client::builder().no_proxy().build().unwrap() }
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let answer = self.http.request(method.parse().unwrap(), format!("{}{path}", self.base)).json(&body).send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str) -> Value {
        self.http.get(format!("{}{path}", self.base)).send().await.unwrap().json().await.unwrap()
    }

    async fn until(&self, path: &str, done: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..600 {
            let answer = self.get(path).await;
            if done(&answer) {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{path} never got there: {}", self.get(path).await);
    }
}

fn call(tool: &str, arguments: Value) -> Value {
    json!({ "content": "", "tool_calls": [{ "function": { "name": tool, "arguments": arguments } }] })
}

#[tokio::test]
async fn a_message_a_question_an_answer_and_an_undo_over_http() {
    let home = Home::new().await;
    home.ollama.says.lock().unwrap().extend([call("write_file", json!({ "path": "hi.txt", "content": "hello" })), json!({ "content": "Written." })]);
    let (status, sent) = home.send("POST", "/rpc/v1/turns", json!({ "bot_id": "moxie", "text": "write a file" })).await;
    assert_eq!((status, sent["queued"].as_bool()), (200, Some(false)), "{sent}");
    let chat = sent["thread_id"].as_str().unwrap().to_string();

    let asks = home.until("/rpc/v1/asks", |a| !a["asks"].as_array().unwrap().is_empty()).await;
    let ask = &asks["asks"][0];
    assert_eq!((ask["action_kind"].as_str(), ask["detail"].as_str()), (Some("fs.write"), Some("hello")));
    let turns = home.get("/rpc/v1/turns").await;
    assert_eq!((turns["turns"][0]["state"].as_str(), turns["turns"][0]["tools"][0]["tool"].as_str()), (Some("running"), Some("write_file")));
    let undo = format!("/rpc/v1/threads/{chat}/undo");
    assert_eq!(home.send("POST", &undo, json!({})).await.0, 409, "not while the bot works");
    let file = home.tmp.path().join("home/bots/moxie/hi.txt");
    assert!(!file.exists());
    let answer = format!("/rpc/v1/asks/{}/answer", ask["ask_id"].as_str().unwrap());
    assert_eq!(home.send("POST", &answer, json!({ "answer": "choice", "text": "x" })).await.0, 400);
    assert_eq!(home.send("POST", &answer, json!({ "answer": "allow_once" })).await.0, 200);
    assert_eq!(home.send("POST", &answer, json!({ "answer": "allow_once" })).await.0, 404);

    let path = format!("/rpc/v1/threads/{chat}/messages");
    let messages = home.until(&path, |m| m["messages"].as_array().unwrap().len() == 2).await;
    assert_eq!(messages["messages"][1]["content"], "Written.");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
    // The bot was told about its memory and got other bricks' tools on demand.
    let asked = home.ollama.asked.lock().unwrap()[0].clone();
    assert!(asked["messages"][0]["content"].as_str().unwrap().contains("Bots/Moxie.md"));
    let names: Vec<&str> = asked["tools"].as_array().unwrap().iter().filter_map(|t| t["function"]["name"].as_str()).collect();
    assert_eq!(names, ["read_file", "list_files", "search_files", "write_file", "edit_file", "run_command", "catbot_tool", "catbot_tool_details"]);
    let audit = home.get("/rpc/v1/audit").await;
    assert_eq!(audit["entries"][0]["decision"], "allow:once");

    home.until("/rpc/v1/turns", |t| t["turns"].as_array().unwrap().is_empty()).await;
    let (status, undone) = home.send("POST", &undo, json!({})).await;
    assert_eq!((status, &undone["files"]), (200, &json!(["hi.txt"])), "{undone}");
    assert!(!file.exists() && !home.tmp.path().join("home/bots/moxie/.git").exists());
    // The chat got a name from a one-off question, which had no tools.
    home.until("/rpc/v1/bots/moxie/threads", |t| t["threads"][0]["title"] == "A fine name").await;
    assert!(home.ollama.asked.lock().unwrap().last().unwrap()["tools"].is_null());
    home.host.close_chat().await;
}

#[tokio::test]
async fn files_chats_and_the_older_route_over_http() {
    let home = Home::new().await;
    let upload = |name: &str, body: Vec<u8>| {
        home.http.post(format!("{}/rpc/v1/assets/upload", home.base)).header("x-file-name", name).body(body).send()
    };
    let asset: Value = upload("..%2Fnotes%201.txt", b"plant beans".to_vec()).await.unwrap().json().await.unwrap();
    assert_eq!((asset["asset"]["filename"].as_str(), asset["asset"]["mime_type"].as_str()), (Some("notes 1.txt"), Some("text/plain")), "{asset}");
    assert_eq!(upload("x", vec![0; 26 * 1024 * 1024]).await.map(|r| r.status().as_u16()).unwrap_or(413), 413);
    assert_eq!(upload("x", vec![]).await.unwrap().status(), 400);

    let attached = home.tmp.path().join("home/assets").join(asset["asset"]["asset_id"].as_str().unwrap()).join("notes 1.txt");
    home.ollama.says.lock().unwrap().extend([
        call("read_file", json!({ "path": attached })),
        call("write_file", json!({ "path": attached, "content": "x" })),
        call("read_file", json!({ "path": home.tmp.path().join("home/secrets.json") })),
        json!({ "content": "Beans." }),
    ]);
    let (status, done) =
        home.send("POST", "/rpc/v1/chat/send", json!({ "bot_id": "moxie", "text": "read it", "attachments": [asset["asset"]["asset_id"]] })).await;
    assert_eq!((status, done["outcome"]["reply"]["content"].as_str()), (200, Some("Beans.")), "{done}");
    let oks: Vec<bool> = done["outcome"]["tool_trace"].as_array().unwrap().iter().map(|t| t["ok"].as_bool().unwrap()).collect();
    assert_eq!(oks, [true, false, false], "an attached file is read, never changed");
    let chat = done["outcome"]["thread_id"].as_str().unwrap();
    let thread = format!("/rpc/v1/threads/{chat}");
    let (_, patched) = home.send("PATCH", &thread, json!({ "title": "Garden", "folder": "Home" })).await;
    assert_eq!((patched["thread"]["title"].as_str(), patched["thread"]["folder"].as_str()), (Some("Garden"), Some("Home")));
    let id = done["outcome"]["reply"]["id"].as_i64().unwrap();
    assert_eq!(home.send("POST", &format!("/rpc/v1/messages/{id}/react"), json!({ "emoji": "👍" })).await.1["message"]["reactions"], json!(["👍"]));
    assert_eq!(home.send("PUT", &format!("{thread}/draft"), json!({ "text": "and then" })).await.0, 200);
    let (_, branch) = home.send("POST", &format!("{thread}/branch"), json!({ "message_id": id })).await;
    assert_ne!(branch["thread"]["thread_id"], chat);
    assert_eq!(home.get("/rpc/v1/chats/search?q=beans").await["hits"].as_array().unwrap().len(), 2);
    assert!(home.get(&format!("{thread}/context")).await["percent"].is_number());
    assert_eq!(home.send("DELETE", &thread, json!({})).await.0, 200);
    let (status, gone) = home.send("POST", "/rpc/v1/turns", json!({ "bot_id": "moxie", "thread_id": chat, "text": "?" })).await;
    assert_eq!((status, gone["error"].as_str()), (404, Some("There is no such chat.")));
    home.host.close_chat().await;
}

#[tokio::test]
async fn notes_are_indexed_at_the_start_and_kept_from_bots_that_may_not_read_them() {
    let home = Home::new().await;
    let page = &home;
    let find = |bot: &str| {
        let path = format!("/rpc/v1/memory/search?bot_id={bot}&q=beans");
        async move { page.get(&path).await["hits"].as_array().unwrap().iter().map(|h| h["rel_path"].as_str().unwrap().to_string()).collect::<Vec<_>>() }
    };
    for _ in 0..200 {
        if find("moxie").await.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(find("moxie").await, ["Plan.md"], "the Codex, but not Palette's own note");
    let mut own = find("palette").await;
    own.sort();
    assert_eq!(own, ["Bots/Palette.md", "Plan.md"]);

    let mut moxie = home.host.chat_hub.get_bot("moxie").unwrap();
    moxie.codex_access = false;
    home.host.chat_hub.upsert_bot(moxie).unwrap();
    assert!(find("moxie").await.is_empty());
    let ctx = ToolContext {
        bot_id: "moxie".into(), thread_id: None, turn_id: uuid::Uuid::new_v4(), approval_mode: "default".into(),
        workspace_dir: home.tmp.path().join("home/bots/moxie"),
    };
    std::fs::create_dir_all(&ctx.workspace_dir).unwrap();
    let pass = home.host.tool_door.open(ctx);
    let door = |key: String, message: Value| home.http.post(format!("{}/mcp/v1/tools", home.base)).bearer_auth(key).json(&message).send();
    let use_tool = |name: &str, args: Value| json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
    for path in ["codex/Plan.md", "vault/Codex/Plan.md", "vault/Bots/Palette.md"] {
        let answer: Value = door(pass.key().into(), use_tool("read_file", json!({ "path": home.tmp.path().join(path) }))).await.unwrap().json().await.unwrap();
        assert_eq!(answer["result"]["isError"], true, "{path}: {answer}");
    }
    let answer: Value = door(pass.key().into(), use_tool("list_files", json!({ "path": home.tmp.path().join("vault") }))).await.unwrap().json().await.unwrap();
    let listed = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert!(listed.contains("Home.md") && !listed.contains("Codex"), "{listed}");
    let told = home.host.bot_access.told(&home.host.chat_hub.get_bot("moxie").unwrap(), true);
    assert!(!told.contains(&home.tmp.path().join("codex").display().to_string()) && !told.contains("Palette"), "{told}");
    let key = pass.key().to_string();
    drop(pass);
    assert_eq!(door(key, use_tool("list_files", json!({}))).await.unwrap().status(), 401);

    write(&home.tmp.path().join("codex/New.md"), "beans again");
    home.send("POST", "/rpc/v1/memory/reindex", json!({})).await;
    assert_eq!(find("palette").await.len(), 3);
    assert!(home.get("/rpc/v1/memory/note?bank=codex&path=New.md").await["text"].as_str().unwrap().contains("again"));
    assert_eq!(home.http.get(format!("{}/rpc/v1/memory/note?bank=codex&path=../vault/Home.md", home.base)).send().await.unwrap().status(), 404);
    home.host.close_chat().await;
}
