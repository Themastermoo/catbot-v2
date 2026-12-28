//! Teamwork and automation through the real doors, with stand-in turns.

use std::sync::Arc;
use std::time::Duration;

use catbot_foundation::{FoundationEvent, HostConfig};
use catbot_server::{AssembledHost, build_remote_router, build_router};
use crew_port::stand_in::{FakeCrew, say};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use turn_port::DenyAll;
use uuid::Uuid;

struct Bench {
    host: Arc<AssembledHost>,
    crew: Arc<FakeCrew>,
    home: String,
    remote: String,
    client: Client,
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

async fn bench(connected: bool) -> Bench {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::isolated_for_test(tmp.path());
    let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();
    let crew = FakeCrew::new(&["Codemonkey", "Palette", "Gamewright", "Moxie"]);
    if connected {
        host.team.connect(crew.clone(), Arc::new(DenyAll), None);
    }
    host.team.start();
    let (home, home_task) = serve(build_router(host.clone())).await;
    let (remote, remote_task) = serve(build_remote_router(host.clone())).await;
    Bench { host, crew, home, remote, client: Client::new(), servers: vec![home_task, remote_task], _tmp: tmp }
}

impl Bench {
    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("{}{path}", self.home);
        let r = self.client.request(method.parse().unwrap(), url).json(&body).send().await.unwrap();
        (r.status(), r.json().await.unwrap_or_default())
    }
    async fn get(&self, path: &str) -> Value {
        self.client.get(format!("{}{path}", self.home)).send().await.unwrap().json().await.unwrap()
    }
    fn publish(&self, topic: &str, payload: Value) {
        let bus = self.host.foundation.lock().unwrap().registry.event_bus().clone();
        bus.publish(FoundationEvent { topic: topic.into(), source_brick: "test".into(), payload });
    }
    /// Asks until the answer fits, for at most five seconds.
    async fn until(&self, path: &str, fits: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..500 {
            let got = self.get(path).await;
            if fits(&got) {
                return got;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{path} never fitted: {}", self.get(path).await);
    }
}

#[tokio::test]
async fn a_handoff_from_the_older_route_runs_and_its_report_reaches_the_inbox() {
    let b = bench(true).await;
    b.crew.will("palette", vec![say("A green one.")]);
    let task = Uuid::new_v4();
    let envelope = json!({ "kind": "delegate", "task_id": task, "from_bot": "you", "to_bot": "palette", "goal": "Pick a colour", "context_slice": {}, "max_steps": null });
    assert_eq!(b.send("POST", "/rpc/v1/team/dispatch", envelope).await.0, StatusCode::OK);
    let list = b.until("/rpc/v1/handoffs", |v| v["handoffs"][0]["state"] == "done").await;
    let h = &list["handoffs"][0];
    assert_eq!((h["id"].as_str(), h["report"].as_str()), (Some(task.to_string().as_str()), Some("A green one.")));
    let thread: Uuid = serde_json::from_value(h["thread_id"].clone()).unwrap();
    assert!(b.host.chat_hub.list_threads("palette").unwrap().iter().any(|t| t.thread_id == thread));
    b.until("/rpc/v1/inbox", |v| v["items"][0]["body"] == "A green one.").await;
    let (status, why) = b.send("POST", &format!("/rpc/v1/handoffs/{task}/steer"), json!({ "text": "Blue" })).await;
    assert_eq!((status, why["error"].as_str()), (StatusCode::CONFLICT, Some("It has ended already.")));
    assert_eq!(b.send("POST", &format!("/rpc/v1/handoffs/{}/stop", Uuid::new_v4()), json!({})).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn before_chat_is_connected_work_waits_and_nothing_pretends_to_run() {
    let b = bench(false).await;
    let envelope = json!({ "kind": "delegate", "task_id": Uuid::new_v4(), "from_bot": "you", "to_bot": "palette", "goal": "Wait", "context_slice": {}, "max_steps": null });
    b.send("POST", "/rpc/v1/team/dispatch", envelope).await;
    assert_eq!(b.get("/rpc/v1/handoffs").await["handoffs"][0]["state"], "queued");
    let (_, made) = b.send("POST", "/rpc/v1/channels", json!({ "name": "art", "members": ["palette"] })).await;
    let id = made["channel"]["id"].as_str().unwrap();
    let (status, why) = b.send("POST", &format!("/rpc/v1/channels/{id}/messages"), json!({ "text": "Hi" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(why["error"].as_str().unwrap().contains("not ready"));
    b.host.team.connect(b.crew.clone(), Arc::new(DenyAll), None);
    b.host.team.runner.pump();
    b.until("/rpc/v1/handoffs", |v| v["handoffs"][0]["state"] == "done").await;
}

#[tokio::test]
async fn a_channel_answers_over_http() {
    let b = bench(true).await;
    let (_, made) = b.send("POST", "/rpc/v1/channels", json!({ "name": "art", "members": ["palette", "codemonkey"], "lead": "codemonkey" })).await;
    let path = format!("/rpc/v1/channels/{}", made["channel"]["id"].as_str().unwrap());
    b.crew.will("codemonkey", vec![say("The lead is here.")]);
    b.send("POST", &format!("{path}/messages"), json!({ "body": "Hello", "sender_id": "you", "sender_is_bot": false })).await;
    let got = b.until(&path, |v| v["messages"].as_array().unwrap().len() == 2).await;
    assert_eq!(got["messages"][1]["body"], "The lead is here.");
    let forged = b.send("POST", &format!("{path}/messages"), json!({ "body": "I am a bot", "sender_is_bot": true })).await;
    assert_eq!(forged.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.send("PATCH", &path, json!({ "lead": "palette" })).await.1["channel"]["lead"], "palette");
    assert_eq!(b.send("DELETE", &path, json!({})).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_webhook_works_at_both_doors_and_nothing_else_opens() {
    let b = bench(true).await;
    let (_, made) = b.send("POST", "/rpc/v1/triggers", json!({ "kind": "webhook", "name": "Builds", "bot_id": "codemonkey", "prompt": "Read it" })).await;
    let address = made["address"].as_str().unwrap().to_string();
    assert!(!b.get("/rpc/v1/triggers").await.to_string().contains(address.trim_start_matches("/hooks/")));
    let call = |base: &str, path: &str, body: String| b.client.post(format!("{base}{path}")).body(body).send();
    for door in [&b.home, &b.remote] {
        assert_eq!(call(door, &address, "{}".into()).await.unwrap().status(), StatusCode::OK);
        assert_eq!(call(door, "/hooks/guess", "{}".into()).await.unwrap().status(), StatusCode::NOT_FOUND);
        assert_eq!(call(door, &address, "a".repeat(256 * 1024 + 1)).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
    }
    // The home door's guard covers it: a website cannot call it there.
    let web = b.client.post(format!("{}{address}", b.home)).header("origin", "https://evil.example").body("{}").send().await.unwrap();
    assert_eq!(web.status(), StatusCode::FORBIDDEN);
    // Without a device's key the remote door shows nothing.
    for path in ["/rpc/v1/triggers", "/rpc/v1/inbox", "/rpc/v1/handoffs", "/rpc/v1/chief/settings"] {
        assert_eq!(b.client.get(format!("{}{path}", b.remote)).send().await.unwrap().status(), StatusCode::UNAUTHORIZED, "{path}");
    }
    // With one, a trigger can be read but not made: its address is a key.
    let code = b.host.remote_door.create_pairing_code().unwrap();
    let paired: Value = b.client.post(format!("{}/rpc/v1/devices/pair", b.remote)).json(&json!({ "code": code.code, "name": "Phone" })).send().await.unwrap().json().await.unwrap();
    let key = paired["key"].as_str().unwrap();
    let url = format!("{}/rpc/v1/triggers", b.remote);
    assert_eq!(b.client.get(&url).bearer_auth(key).send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(b.client.post(&url).bearer_auth(key).json(&json!({})).send().await.unwrap().status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn the_hosts_events_reach_the_inbox_the_busy_list_and_the_triggers() {
    let b = bench(true).await;
    let (ask, turn, thread) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    b.publish("turn.started", json!({ "turn_id": turn, "thread_id": thread, "bot_id": "palette", "origin": { "from": "person" } }));
    b.publish(
        "ask.opened",
        json!({ "ask": { "ask_id": ask, "turn_id": turn, "thread_id": thread, "bot_id": "palette", "action_kind": "shell.run", "summary": "Run ls", "detail": "ls", "choices": [] } }),
    );
    let got = b.until("/rpc/v1/inbox", |v| v["count"] == 1).await;
    assert_eq!((got["items"][0]["kind"].as_str(), got["items"][0]["ask_id"].as_str()), (Some("question"), Some(ask.to_string().as_str())));
    // Palette works elsewhere: its task waits.
    let (_, made) = b.send("POST", "/rpc/v1/tasks", json!({ "title": "Paint", "bot_id": "palette" })).await;
    assert_eq!(made["task"]["status"], "todo");
    b.publish("ask.closed", json!({ "ask_id": ask, "answer": { "answer": "allow_once" } }));
    b.until("/rpc/v1/inbox", |v| v["count"] == 0).await;

    b.send("PUT", "/rpc/v1/reviews/bots/palette", json!({ "on": true })).await;
    b.send("POST", "/rpc/v1/triggers", json!({ "name": "After", "bot_id": "gamewright", "prompt": "Look", "on_event_topic": "turn.finished" })).await;
    b.publish("turn.finished", json!({ "turn_id": turn, "thread_id": thread, "bot_id": "palette", "ok": true, "stopped_early": false, "message": { "content": "Done here" } }));
    let reviews = b.until("/rpc/v1/reviews", |v| v["reviews"].as_array().unwrap().len() == 1).await;
    assert_eq!(reviews["reviews"][0]["excerpt"], "Done here");
    b.until("/rpc/v1/triggers", |v| v["triggers"][0]["last_run"]["state"] == "done").await;
    b.until("/rpc/v1/tasks", |v| v["tasks"][0]["status"] == "done").await;
}

#[tokio::test]
async fn schedules_tasks_and_the_chief_answer_over_http() {
    let b = bench(true).await;
    let body = json!({ "name": "Morning", "bot_id": "palette", "prompt": "Say hello", "when": { "kind": "daily", "time": "09:00" }, "time_zone": "America/Chicago" });
    let (_, made) = b.send("POST", "/rpc/v1/schedules", body).await;
    assert_eq!(made["schedule"]["when_text"], "Every day at 9:00 AM");
    let path = format!("/rpc/v1/schedules/{}", made["schedule"]["id"].as_str().unwrap());
    b.send("POST", &format!("{path}/run"), json!({})).await;
    b.until("/rpc/v1/schedules", |v| v["schedules"][0]["last_run"]["state"] == "done").await;
    let (status, why) = b.send("PATCH", &path, json!({ "when": { "kind": "cron", "expr": "nonsense" } })).await;
    assert!(status == StatusCode::BAD_REQUEST && why["error"].is_string());
    assert_eq!(b.send("DELETE", &path, json!({})).await.0, StatusCode::OK);
    assert_eq!(b.send("DELETE", &path, json!({})).await.0, StatusCode::NOT_FOUND);

    let (_, set) = b.send("PUT", "/rpc/v1/chief/settings", json!({ "brief": { "time": "07:30" } })).await;
    assert_eq!((set["settings"]["brief"]["time"].as_str(), set["settings"]["watch"].as_bool()), (Some("07:30"), Some(true)));
    let (status, _) = b.send("POST", "/rpc/v1/chief/brief", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    for _ in 0..500 {
        if !b.crew.turns_of("moxie").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let brief = &b.crew.turns_of("moxie")[0];
    assert!(brief.text.starts_with("Daily brief"));
    assert_eq!(brief.thread_id, b.host.chat_hub.list_threads("moxie").unwrap().iter().min_by_key(|t| t.created_at).map(|t| t.thread_id));
    // An archived bot takes no work.
    b.send("PUT", "/rpc/v1/team/archived/palette", json!({ "archived": true })).await;
    assert_eq!(b.send("POST", "/rpc/v1/tasks", json!({ "title": "Paint", "bot_id": "palette" })).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_older_database_keeps_its_jobs_and_closes_what_never_ran() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::isolated_for_test(tmp.path());
    std::fs::create_dir_all(cfg.db_path().parent().unwrap()).unwrap();
    {
        // As the version before this one left it.
        let mut ledger = sql_ledger::SqlLedger::open(&cfg.db_path()).unwrap();
        ledger.apply_migrations(&agent_team::migrations()[..1]).unwrap();
        ledger.apply_migrations(&automation_hub::migrations()[..1]).unwrap();
        let conn = ledger.connection();
        conn.execute_batch(
            "INSERT INTO team_branches VALUES ('6f9619ff-8b86-4011-b42d-00c04fc964ff', 'scheduler', 'palette', 'Old', 'running', NULL, 't', 't');
             INSERT INTO scheduled_jobs VALUES ('7f9619ff-8b86-4011-b42d-00c04fc964ff', 'Standup', 'palette', 'Sum up', '2099-01-01T09:00:00.000000000Z', 86400, 1, NULL, 0, 't');
             INSERT INTO team_channels VALUES ('room', 'art', 'Ideas', 0, 4, 1, 't');
             INSERT INTO channel_members VALUES ('room', 'palette', 'lead', 't');
             INSERT INTO automation_triggers VALUES ('8f9619ff-8b86-4011-b42d-00c04fc964ff', 'Watch', 'ci.*', NULL, 'palette', 'Look', 1, 60, NULL, 3, 't');",
        )
        .unwrap();
    }
    // Twice: a second start finds the same.
    for _ in 0..2 {
        let ledger = Arc::new(std::sync::Mutex::new(sql_ledger::SqlLedger::open(&cfg.db_path()).unwrap()));
        let team = agent_team::SqliteAgentTeam::new(ledger.clone(), 2).unwrap();
        assert_eq!(team.list_branches()[0].status, "stopped");
        let crew = FakeCrew::new(&["Palette"]);
        let jobs = Arc::new(job_runs::JobRuns::new(ledger.clone(), crew.links()).unwrap());
        let channels = automation_hub::Channels::new(ledger.clone(), crew.links(), Arc::new(team)).unwrap();
        let schedules = schedules::Schedules::new(ledger.clone(), crew.links(), jobs.clone(), None).unwrap();
        channels.take_old_jobs(|j| schedules.import(j.id, &j.name, &j.bot_id, &j.prompt, j.next_run_at, j.interval_seconds, j.enabled));
        assert_eq!(schedules.list().iter().map(|s| (s.name.as_str(), s.enabled)).collect::<Vec<_>>(), [("Standup", true)]);
        let room = channels.get("room").unwrap();
        assert_eq!((room.lead.as_deref(), room.topic.as_str()), (Some("palette"), "Ideas"));
        let triggers = automation_hub::Triggers::new(ledger, crew.links(), jobs).unwrap();
        assert_eq!((triggers.list()[0].fire_count, triggers.list()[0].kind), (3, automation_hub::TriggerKind::Event));
    }
}
