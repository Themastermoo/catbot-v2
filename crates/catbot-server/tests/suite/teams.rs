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
    servers: Vec<tokio::task::JoinHandle<()>>,
    _tmp: tempfile::TempDir,
}

impl Drop for Bench {
    fn drop(&mut self) {
        for task in self.servers.drain(..) {
            task.abort();
        }
        let _ = self.host.shutdown();
    }
}

async fn serve(app: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), task)
}

async fn bench() -> Bench {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::isolated_for_test(tmp.path());
    let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();
    let (home, home_task) = serve(build_router(host.clone())).await;
    let (remote, remote_task) = serve(build_remote_router(host.clone())).await;
    Bench { host, home, remote, servers: vec![home_task, remote_task], _tmp: tmp }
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
    for (method, path) in [("DELETE", "/rpc/v1/teams/one"), ("PUT", "/rpc/v1/team-order"), ("POST", "/rpc/v1/teams"), ("POST", "/rpc/v1/teams/one/members"), ("POST", "/rpc/v1/teams/one/note")] {
        let r = client.request(method.parse().unwrap(), format!("{away}{path}")).json(&json!({ "team_ids": [], "name": "x", "bot_id": "moxie" })).send().await.unwrap();
        assert!(r.status().is_client_error(), "{method} {path}: {}", r.status());
    }
    assert_eq!(b.host.chat_hub.list_teams().unwrap().len(), 1);
}

#[tokio::test]
async fn shared_team_note_is_isolated_follows_renames_and_survives_delete() {
    let b = bench().await;
    let vault = b.host.bot_access.vault.clone().expect("boot creates memory vault");

    b.ok("POST", "/rpc/v1/teams", json!({ "name": "Art", "chief_bot_id": "palette", "instructions": "Bold ink and color." })).await;
    b.ok("POST", "/rpc/v1/teams/art/members", json!({ "bot_id": "moxie" })).await;
    b.ok("POST", "/rpc/v1/teams", json!({ "name": "Ops", "chief_bot_id": "codemonkey", "instructions": "Keep uptime high." })).await;

    // POST /rpc/v1/teams/{id}/note returns bank + Departments/<team>.md and GET reads it.
    let note = b.ok("POST", "/rpc/v1/teams/art/note", json!({})).await;
    assert_eq!(note["bank"], "catbot-memory");
    assert_eq!(note["path"], "Departments/Art.md");
    assert!(vault.join("Departments/Art.md").is_file());
    assert_eq!(b.send("POST", "/rpc/v1/teams/missing/note", json!({})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.send("GET", "/rpc/v1/teams/missing/note", json!({})).await.0, StatusCode::NOT_FOUND);

    // Put a distinctive keyword in each team's note and refresh the vault index.
    let art_path = vault.join("Departments/Art.md");
    let ops_path = vault.join("Departments/Ops.md");
    std::fs::write(&art_path, "---\ntype: department\ndepartment: \"Art\"\n---\n\n# Art\n\nShared indigo-cobalt palette.\n").unwrap();
    std::fs::write(&ops_path, "---\ntype: department\ndepartment: \"Ops\"\n---\n\n# Ops\n\nShared indigo-cobalt deploy runbook.\n").unwrap();
    b.ok("POST", "/rpc/v1/memory/reindex", json!({})).await;

    // Memory search isolates Departments/ per team.
    let art_hits = b.ok("GET", "/rpc/v1/memory/search?bot_id=palette&q=indigo-cobalt", json!({})).await["hits"].as_array().unwrap().clone();
    assert_eq!(art_hits.len(), 1);
    assert_eq!(art_hits[0]["rel_path"], "Departments/Art.md");

    let ops_hits = b.ok("GET", "/rpc/v1/memory/search?bot_id=codemonkey&q=indigo-cobalt", json!({})).await["hits"].as_array().unwrap().clone();
    assert_eq!(ops_hits.len(), 1);
    assert_eq!(ops_hits[0]["rel_path"], "Departments/Ops.md");

    // An unassigned bot sees neither team note in search or file tools.
    let loner_hits = b.ok("GET", "/rpc/v1/memory/search?bot_id=gamewright&q=indigo-cobalt", json!({})).await["hits"].as_array().unwrap().clone();
    assert!(loner_hits.is_empty());

    let palette_bot = b.host.chat_hub.get_bot("palette").unwrap();
    let loner_bot = b.host.chat_hub.get_bot("gamewright").unwrap();
    let ctx = turn_port::ToolContext {
        bot_id: "palette".into(),
        thread_id: None,
        turn_id: uuid::Uuid::nil(),
        approval_mode: "default".into(),
        workspace_dir: b._tmp.path().to_path_buf(),
    };
    let palette_hidden = b.host.bot_access.folders_of(&palette_bot, &ctx).hidden;
    assert!(palette_hidden.contains(&ops_path) && !palette_hidden.contains(&art_path));
    let loner_hidden = b.host.bot_access.folders_of(&loner_bot, &ctx).hidden;
    assert!(loner_hidden.contains(&art_path) && loner_hidden.contains(&ops_path));

    // The person can read the note through /rpc/v1/memory/note.
    let read_back = b.ok("GET", "/rpc/v1/memory/note?bank=catbot-memory&path=Departments/Art.md", json!({})).await;
    assert!(read_back["text"].as_str().unwrap().contains("Shared indigo-cobalt palette."));

    // Rename follows the note and preserves custom edits.
    b.ok("POST", "/rpc/v1/teams", json!({ "team_id": "art", "name": "Design", "chief_bot_id": "palette", "instructions": "Bold ink and color." })).await;
    assert!(!art_path.exists());
    let design_path = vault.join("Departments/Design.md");
    let design_text = std::fs::read_to_string(&design_path).unwrap();
    assert!(design_text.contains("# Design") && design_text.contains("Shared indigo-cobalt palette."));
    assert_eq!(b.ok("GET", "/rpc/v1/teams/art/note", json!({})).await["path"], "Departments/Design.md");

    // Deleting the team leaves the note on disk.
    b.ok("DELETE", "/rpc/v1/teams/art", json!({})).await;
    assert!(design_path.is_file(), "team note must stay on disk after team deletion");
}

#[tokio::test]
async fn bots_know_their_team_lead_teammates_and_shared_note() {
    let b = bench().await;
    b.ok("POST", "/rpc/v1/teams", json!({ "name": "Art", "chief_bot_id": "palette", "instructions": "Sketch before painting." })).await;
    b.ok("POST", "/rpc/v1/teams/art/members", json!({ "bot_id": "moxie" })).await;
    b.ok("POST", "/rpc/v1/teams", json!({ "name": "Ops", "chief_bot_id": "codemonkey" })).await;

    let palette = b.host.chat_hub.get_bot("palette").unwrap();
    let moxie = b.host.chat_hub.get_bot("moxie").unwrap();
    let solo = b.host.chat_hub.get_bot("gamewright").unwrap();

    // Lead sees: team name, "You lead this team.", teammate, shared note, instructions, and NOT Ops.md.
    let lead_prompt = b.host.bot_access.told(&palette, true);
    assert!(lead_prompt.contains("Your team: Art."), "{lead_prompt}");
    assert!(lead_prompt.contains("You lead this team."), "{lead_prompt}");
    assert!(lead_prompt.contains("Teammates: Moxie (@moxie)."), "{lead_prompt}");
    assert!(lead_prompt.contains("Shared note: Departments/Art.md."), "{lead_prompt}");
    assert!(lead_prompt.contains("Instructions: Sketch before painting."), "{lead_prompt}");
    assert!(!lead_prompt.contains("Ops.md"), "other team's note must not leak into map: {lead_prompt}");

    // Member sees: team name, Lead, teammate, shared note, instructions (even in compact local-model mode).
    let member_prompt = b.host.bot_access.told(&moxie, false);
    assert!(member_prompt.contains("Your team: Art."), "{member_prompt}");
    assert!(member_prompt.contains("Lead: Palette (@palette)."), "{member_prompt}");
    assert!(member_prompt.contains("Teammates: Palette (@palette)."), "{member_prompt}");
    assert!(member_prompt.contains("Shared note: Departments/Art.md."), "{member_prompt}");

    // Unassigned bot gets no team block and sees neither team note.
    let solo_prompt = b.host.bot_access.told(&solo, true);
    assert!(!solo_prompt.contains("Your team:"), "{solo_prompt}");
    assert!(!solo_prompt.contains("Art.md") && !solo_prompt.contains("Ops.md"), "{solo_prompt}");
}
