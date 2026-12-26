//! Deleting, ordering and filling teams through the real doors, with the real bricks.

use std::sync::Arc;

use catbot_foundation::HostConfig;
use catbot_server::{AssembledHost, build_remote_router, build_router};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};

struct Bench {
    host: Arc<AssembledHost>,
    home: String,
    remote: String,
    _tmp: tempfile::TempDir,
}

async fn serve(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    format!("http://{addr}")
}

async fn bench() -> Bench {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::load_or_default(tmp.path().to_path_buf()).unwrap();
    let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();
    let home = serve(build_router(host.clone())).await;
    let remote = serve(build_remote_router(host.clone())).await;
    Bench { host, home, remote, _tmp: tmp }
}

impl Bench {
    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let r = Client::new().request(method.parse().unwrap(), format!("{}{path}", self.home)).json(&body).send().await.unwrap();
        (r.status(), r.json().await.unwrap_or_default())
    }
    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, answer) = self.send(method, path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {answer}");
        answer
    }
    fn write(&self, sql: &str) {
        self.host.ledger.lock().unwrap().connection().execute_batch(sql).unwrap();
    }
}

#[tokio::test]
async fn a_deleted_team_leaves_its_bots_its_words_and_its_projects() {
    let b = bench().await;
    let team = b.ok("POST", "/rpc/v1/teams", json!({ "name": "Art", "chief_bot_id": "palette" })).await["team"]["team_id"].as_str().unwrap().to_string();
    b.ok("POST", &format!("/rpc/v1/teams/{team}/members"), json!({ "bot_id": "moxie" })).await;
    // Its chat is there at once, with both bots.
    let chat = b.ok("GET", "/rpc/v1/channels", json!({})).await["channels"][0].clone();
    assert_eq!((chat["team_id"].as_str(), chat["members"].as_array().unwrap().len()), (Some("art"), 2));
    let id = chat["id"].as_str().unwrap();
    b.write(&format!("INSERT INTO channel_messages (id, channel_id, sender_id, sender_is_bot, body, kind, created_at) VALUES ('00000000-0000-0000-0000-000000000001', '{id}', 'person', 0, 'Keep this', 'message', '2026-12-24T00:00:00Z')"));
    let project = b.ok("POST", "/rpc/v1/projects", json!({ "name": "Cover", "root_path": "/tmp/none", "doc_standard": { "standard_name": "s", "spec_rel_path": "a", "index_rel_path": "b", "enforce_ste": false } })).await["project"]["project_id"].as_str().unwrap().to_string();
    for (kind, owner) in [("team", "art"), ("bot", "moxie")] {
        b.ok("POST", &format!("/rpc/v1/projects/{project}/owners"), json!({ "owner": { "kind": kind, "id": owner }, "assigned": true })).await;
    }

    assert_eq!(b.ok("DELETE", "/rpc/v1/teams/art", json!({})).await["projects"], json!(["Cover"]));

    assert_eq!(b.ok("GET", "/rpc/v1/teams", json!({})).await["teams"], json!([]));
    let bots = b.ok("GET", "/rpc/v1/bots", json!({})).await;
    assert!(bots["bots"].as_array().unwrap().iter().filter(|x| ["palette", "moxie"].contains(&x["bot_id"].as_str().unwrap())).all(|x| x["team_id"].is_null()));
    let left = b.ok("GET", "/rpc/v1/channels", json!({})).await;
    assert_eq!((left["channels"][0]["id"].as_str(), left["channels"][0]["team_id"].is_null()), (Some(id), true));
    assert_eq!(b.ok("GET", &format!("/rpc/v1/channels/{id}/messages"), json!({})).await["messages"][0]["body"], "Keep this");
    assert_eq!(b.ok("GET", "/rpc/v1/projects", json!({})).await["projects"][0]["owners"], json!([{ "kind": "bot", "id": "moxie" }]));
    assert_eq!(b.send("DELETE", "/rpc/v1/teams/art", json!({})).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn refusals_say_why_and_change_nothing() {
    let b = bench().await;
    for name in ["One", "Two"] {
        b.ok("POST", "/rpc/v1/teams", json!({ "name": name })).await;
    }
    let (status, why) = b.send("POST", "/rpc/v1/teams", json!({ "name": "one" })).await;
    assert_eq!((status, why["error"].as_str()), (StatusCode::BAD_REQUEST, Some("There is a team called one already.")));
    assert_eq!(b.send("POST", "/rpc/v1/teams/gone/members", json!({ "bot_id": "moxie" })).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.send("POST", "/rpc/v1/teams/one/members", json!({ "bot_id": "nobody" })).await.0, StatusCode::NOT_FOUND);
    let ordered = b.ok("PUT", "/rpc/v1/team-order", json!({ "team_ids": ["two", "one"] })).await;
    assert_eq!(ordered["teams"][0]["team_id"], "two");
    assert_eq!(b.send("PUT", "/rpc/v1/team-order", json!({ "team_ids": ["three"] })).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_the_home_computer_changes_teams() {
    let b = bench().await;
    b.ok("POST", "/rpc/v1/teams", json!({ "name": "One" })).await;
    let (client, away) = (Client::new(), &b.remote);
    for (method, path) in [("DELETE", "/rpc/v1/teams/one"), ("PUT", "/rpc/v1/team-order"), ("POST", "/rpc/v1/teams"), ("POST", "/rpc/v1/teams/one/members")] {
        let r = client.request(method.parse().unwrap(), format!("{away}{path}")).json(&json!({ "team_ids": [], "name": "x", "bot_id": "moxie" })).send().await.unwrap();
        assert!(r.status().is_client_error(), "{method} {path}: {}", r.status());
    }
    assert_eq!(b.host.chat_hub.list_teams().unwrap().len(), 1);
}
