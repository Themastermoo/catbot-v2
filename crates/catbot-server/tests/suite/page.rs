//! The page over HTTP: both doors serve it whole, with its policy, and never an older version's files.

use crate::stand_in;

use catbot_foundation::HostConfig;
use catbot_server::{AssembledHost, build_remote_router, build_router};
use serde_json::{Value, json};

#[tokio::test]
async fn both_doors_serve_the_page_and_all_its_files() {
    let tmp = tempfile::tempdir().unwrap();
    let host = AssembledHost::boot(HostConfig::isolated_for_test(tmp.path()), true, Some(vec![])).unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    for router in [build_router(host.clone()), build_remote_router(host.clone())] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });

        let page = http.get(&base).send().await.unwrap();
        assert_eq!(page.headers()["content-security-policy"], catbot_ui::PAGE_CSP);
        assert_eq!(page.headers()["cache-control"], "no-store");
        let text = page.text().await.unwrap();
        let files: Vec<&str> = text.split('"').filter(|s| s.starts_with("/assets/")).collect();
        assert_eq!(files.len(), 5, "{files:?}");
        for path in files.into_iter().chain(["/assets/marks/dog/marklife_head_base_64.png"]) {
            let file = http.get(format!("{base}{path}")).send().await.unwrap();
            assert_eq!(file.status(), 200, "{path}");
            assert_eq!(file.headers()["x-content-type-options"], "nosniff");
        }
        assert_eq!(http.get(format!("{base}/assets/v-0000000000000000/js/main.js")).send().await.unwrap().status(), 404);
    }
    host.shutdown().unwrap();
}

/// What the page reads when it opens (`store.js`, `asks.js`, `turns.js`, `board.js`): the route,
/// and where in its answer something of this kind must stand.
const FIRST_LOOKS: &[(&str, &[(&str, &str)])] = &[
    ("/api/health", &[("/version", "string"), ("/bricks", "number"), ("/sqlRevisions", "number")]),
    ("/rpc/v1/gpus", &[("/devices", "array"), ("/leases", "array")]),
    ("/rpc/v1/infer/slots", &[("/slots", "array")]),
    ("/rpc/v1/bots", &[("/bots/0/bot_id", "string"), ("/bots/0/mark", "string"), ("/bots/0/approval_mode", "string"), ("/bots/0/backups", "array"), ("/bots/0/extra_folders", "array")]),
    ("/rpc/v1/chief", &[("/chief_bot_id", "string")]),
    ("/rpc/v1/teams", &[("/teams", "array")]),
    ("/rpc/v1/engines", &[("/engines/0/id", "string"), ("/engines/0/group", "string"), ("/engines/0/group_heading", "string"), ("/engines/0/models", "array"), ("/engines/0/ready", "boolean"), ("/engines/0/status_note", "string")]),
    ("/rpc/v1/os/capabilities", &[("/capabilities/platform", "string"), ("/capabilities/direct_connectors", "array"), ("/capabilities/script_shells", "array")]),
    ("/rpc/v1/tools", &[("/tools/0/name", "string")]),
    ("/rpc/v1/projects/folder", &[("/projects_dir", "string"), ("/entries", "array")]),
    ("/rpc/v1/audit", &[("/entries", "array")]),
    ("/rpc/v1/drive/status", &[("/hud/active", "boolean"), ("/blocked_apps", "array")]),
    ("/rpc/v1/drive/targets", &[("", "object")]),
    ("/rpc/v1/assets", &[("/assets", "array")]),
    ("/rpc/v1/pdfs", &[("/pdfs", "array")]),
    ("/rpc/v1/firefox/status", &[("/firefox/running", "boolean")]),
    ("/rpc/v1/cloud-drives", &[("/drives", "array")]),
    ("/rpc/v1/studio/health", &[("/online", "boolean")]),
    ("/rpc/v1/devices", &[("/devices", "array")]),
    ("/rpc/v1/pages", &[("/pages", "array")]),
    ("/rpc/v1/mcp/servers", &[("/servers", "array")]),
    ("/rpc/v1/channels", &[("/channels", "array")]),
    ("/rpc/v1/handoffs", &[("/handoffs", "array")]),
    ("/rpc/v1/inbox", &[("/items", "array")]),
    ("/rpc/v1/local-models/settings", &[("/prefs", "object")]),
    ("/rpc/v1/modules", &[("/installed", "array")]),
    ("/rpc/v1/expansions/workspaces", &[("/workspaces", "array")]),
    ("/rpc/v1/board/views", &[("/views", "array")]),
    ("/rpc/v1/asks", &[("/asks", "array")]),
    ("/rpc/v1/turns", &[("/turns", "array")]),
    ("/rpc/v1/board", &[]),
    ("/rpc/v1/bots/moxie/threads", &[("/threads/0/thread_id", "string"), ("/threads/0/main", "boolean"), ("/threads/0/archived", "boolean"), ("/threads/0/draft", "string")]),
];

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[tokio::test]
async fn the_first_looks_of_the_page_are_answered_as_it_reads_them() {
    let tmp = tempfile::tempdir().unwrap();
    let host = AssembledHost::boot(HostConfig::isolated_for_test(tmp.path()), true, Some(vec![])).unwrap();
    let chat = host.chat_hub.ensure_default_thread("moxie").unwrap().thread_id;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let home = build_router(host.clone());
    tokio::spawn(async move { axum::serve(listener, home).await });
    let look = async |path: &str, wants: &[(&str, &str)]| {
        let answer = http.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(answer.status(), 200, "{path}");
        let answer: Value = answer.json().await.unwrap();
        for (at, wanted) in wants {
            let found = answer.pointer(at).map(kind);
            assert_eq!(found, Some(*wanted), "{path} at {at}: {answer}");
        }
    };
    for (path, wants) in FIRST_LOOKS {
        look(path, wants).await;
    }
    look(&format!("/rpc/v1/threads/{chat}/messages"), &[("/messages", "array")]).await;
    look(&format!("/rpc/v1/threads/{chat}/context"), &[("/used_tokens", "number"), ("/limit_tokens", "number"), ("/percent", "number"), ("/parts", "object")]).await;

    // Nothing that the page's own list names is left out above.
    let list = include_str!("../../../catbot-ui/assets/js/store.js");
    let named: Vec<&str> = list.split('"').filter(|w| w.starts_with("/api/") || w.starts_with("/rpc/v1/")).collect();
    assert!(named.len() > 15, "{named:?}");
    for path in named {
        assert!(FIRST_LOOKS.iter().any(|(p, _)| *p == path), "{path} is not checked");
    }
    host.shutdown().unwrap();
}

#[tokio::test]
async fn a_bots_own_picture_is_kept_and_a_paired_device_can_hush_the_voice() {
    let tmp = tempfile::tempdir().unwrap();
    let host = AssembledHost::boot(HostConfig::isolated_for_test(tmp.path()), true, Some(vec![])).unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut bases = Vec::new();
    for router in [build_router(host.clone()), build_remote_router(host.clone())] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        bases.push(format!("http://{}", listener.local_addr().unwrap()));
        tokio::spawn(async move { axum::serve(listener, router).await });
    }
    let bots = format!("{}/rpc/v1/bots", bases[0]);
    let mut bot = json!(host.chat_hub.get_bot("moxie").unwrap());
    for picture in [json!("6f9619ff-8b86-4011-b42d-00c04fc964ff"), Value::Null] {
        bot["picture"] = picture.clone();
        let saved: Value = http.post(&bots).json(&bot).send().await.unwrap().json().await.unwrap();
        assert_eq!(saved["bot"]["picture"], picture);
        assert_eq!(json!(host.chat_hub.get_bot("moxie").unwrap().picture), picture);
    }

    let code = host.remote_door.create_pairing_code().unwrap();
    let pair = json!({ "code": code.code, "name": "Phone" });
    let paired: Value = http.post(format!("{}/rpc/v1/devices/pair", bases[1])).json(&pair).send().await.unwrap().json().await.unwrap();
    let hush = || http.post(format!("{}/rpc/v1/voice/interrupt", bases[1])).header("origin", "https://pc.example.ts.net");
    assert_eq!(hush().bearer_auth(paired["key"].as_str().unwrap()).send().await.unwrap().status(), 200);
    assert_eq!(hush().send().await.unwrap().status(), 401);
    host.shutdown().unwrap();
}

/// The page doesn't ask for a look itself: a bot on Ollama must not read as "not installed".
#[tokio::test]
async fn ollamas_models_are_found_without_being_asked_for() {
    let home = stand_in::Home::new().await;
    let tags = axum::Router::new().route("/api/tags", axum::routing::get(|| async { axum::Json(serde_json::json!({ "models": [{ "name": "seedling:4b", "size": 3_000_000_000u64 }] })) }));
    let at = stand_in::listen(tags).await;
    home.host.engine_hub.set_url_override("ollama", format!("http://{at}"));
    let engines = home.get("/rpc/v1/engines").await;
    let ollama = engines["engines"].as_array().unwrap().iter().find(|e| e["id"] == "ollama").unwrap();
    assert_eq!((ollama["ready"].as_bool(), ollama["models"][0]["id"].as_str()), (Some(true), Some("seedling:4b")));
    assert_eq!(home.get("/rpc/v1/infer/slots").await["slots"][0]["slot"]["model_name"], "seedling:4b");
    home.host.close_chat().await;
    home.host.shutdown().unwrap();
}

/// An Ollama that takes the call and then says nothing never holds up the page.
#[tokio::test]
async fn a_silent_ollama_does_not_hold_up_the_list_of_ais() {
    let home = stand_in::Home::new().await;
    let slow = axum::Router::new().route("/api/tags", axum::routing::get(|| async {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        axum::Json(serde_json::json!({ "models": [{ "name": "late:4b", "size": 3_000_000_000u64 }] }))
    }));
    let at = stand_in::listen(slow).await;
    home.host.engine_hub.set_url_override("ollama", format!("http://{at}"));
    let mut heard = home.host.foundation.lock().unwrap().registry.event_bus().subscribe();
    let began = std::time::Instant::now();
    home.get("/rpc/v1/engines").await;
    assert!(began.elapsed() < std::time::Duration::from_millis(1400), "{:?}", began.elapsed());
    // Its models come later, and the page hears of it.
    let news = async { while heard.recv().await.unwrap().topic != "models.changed" {} };
    tokio::time::timeout(std::time::Duration::from_secs(5), news).await.unwrap();
    assert_eq!(home.get("/rpc/v1/infer/slots").await["slots"][0]["slot"]["model_name"], "late:4b");
    home.host.close_chat().await;
    home.host.shutdown().unwrap();
}

#[tokio::test]
async fn desktop_prefs_round_trip_on_home_door_and_are_absent_on_remote() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::isolated_for_test(tmp.path());
    let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut bases = Vec::new();
    for router in [build_router(host.clone()), build_remote_router(host.clone())] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        bases.push(format!("http://{}", listener.local_addr().unwrap()));
        tokio::spawn(async move { axum::serve(listener, router).await });
    }

    let got: Value = http.get(format!("{}/rpc/v1/desktop/prefs", bases[0])).send().await.unwrap().json().await.unwrap();
    assert_eq!(got["prefs"]["keep_in_tray"], true);
    assert_eq!(got["prefs"]["notify_asking"], true);

    let saved: Value = http
        .put(format!("{}/rpc/v1/desktop/prefs", bases[0]))
        .json(&json!({ "keep_in_tray": false, "notify_finished": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["prefs"]["keep_in_tray"], false);
    assert_eq!(saved["prefs"]["notify_finished"], false);
    assert_eq!(saved["prefs"]["notify_asking"], true);

    // Remote door must not expose desktop prefs mutation.
    let remote_status = http
        .put(format!("{}/rpc/v1/desktop/prefs", bases[1]))
        .json(&json!({ "keep_in_tray": true }))
        .send()
        .await
        .unwrap()
        .status();
    assert!(remote_status.is_client_error(), "remote status: {remote_status}");
    host.shutdown().unwrap();
}

#[tokio::test]
async fn expansion_proxy_forwards_with_server_side_key_and_rejects_traversal() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::isolated_for_test(tmp.path());
    let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();

    // Stand-in out-of-process Studio V2 engine requiring x-catbot-expansion-key.
    let expected_key = "secret-studio-key-123";
    let studio_app = axum::Router::new().route(
        "/desk",
        axum::routing::get(|headers: axum::http::HeaderMap| async move {
            let got = headers.get("x-catbot-expansion-key").and_then(|v| v.to_str().ok());
            if got == Some("secret-studio-key-123") {
                (axum::http::StatusCode::OK, axum::response::Html("<h1>Studio V2 Desk</h1>"))
            } else {
                (axum::http::StatusCode::UNAUTHORIZED, axum::response::Html("denied"))
            }
        }),
    );
    let studio_addr = stand_in::listen(studio_app).await;
    *host.studio_endpoint.lock().unwrap() = format!("http://{studio_addr}");
    *host.studio_key.lock().unwrap() = Some(expected_key.into());

    let home_addr = stand_in::listen(build_router(host.clone())).await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();

    // Proxied /x/studio/desk injects the expansion key server-side and returns the Desk HTML.
    let resp = http.get(format!("http://{home_addr}/x/studio/desk")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().contains("Studio V2 Desk"));

    // Unknown expansion and path traversal are rejected.
    assert_eq!(http.get(format!("http://{home_addr}/x/unknown/desk")).send().await.unwrap().status(), 404);
    assert_eq!(http.get(format!("http://{home_addr}/x/studio/..%5Csecret")).send().await.unwrap().status(), 400);
    host.shutdown().unwrap();
}
