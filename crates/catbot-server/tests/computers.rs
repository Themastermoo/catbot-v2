//! A bot's computer and secrets through the home door, with stand-ins for Podman and 1Password.
//! One test in a file of its own: the stand-ins are named in the process's environment.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use catbot_foundation::HostConfig;
use catbot_server::assembly::AssembledHost;
use catbot_server::build_router;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn a_screen_is_watched_through_the_home_door_and_secrets_show_no_value() {
    let tmp = tempfile::tempdir().unwrap();
    let bricks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bricks");
    let engine = format!("env FAKE_ENGINE_STATE={} python3 {}", tmp.path().join("state").display(), bricks.join("bot-computers/tests/fake-engine.py").display());
    // SAFETY: the only test in this process, before anything reads these.
    unsafe {
        std::env::set_var("CATBOT_CONTAINER", &engine);
        std::env::set_var("CATBOT_OP", format!("python3 {}", bricks.join("secret-broker/tests/fake-op.py").display()));
    }
    let cfg = HostConfig::isolated_for_test(tmp.path());
    let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();
    let door = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = door.local_addr().unwrap();
    let app = build_router(Arc::clone(&host));
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(door, app).await;
    });
    let http = reqwest::Client::new();
    let call = async |method: &str, path: &str, body: Value| -> (u16, Value) {
        let resp = http.request(method.parse().unwrap(), format!("http://{addr}{path}")).json(&body).send().await.unwrap();
        (resp.status().as_u16(), resp.json().await.unwrap_or_default())
    };

    assert_eq!(call("POST", "/rpc/v1/computers/ada/start", json!({})).await.0, 400, "none was given");
    assert_eq!(call("PUT", "/rpc/v1/computers/ada", json!({ "on": true })).await.0, 200);
    call("POST", "/rpc/v1/computers/ada/start", json!({})).await;
    let mut state = Value::Null;
    for _ in 0..100 {
        state = call("GET", "/rpc/v1/computers", json!({})).await.1;
        if state["computers"][0]["state"] == "on" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!((&state["computers"][0]["state"], &state["image"]), (&json!("on"), &json!("ready")), "{state}");

    let page = call("GET", "/rpc/v1/computers/ada/view", json!({})).await.1["watch"].as_str().unwrap().to_string();
    assert!(page.contains("view_only=1"));
    assert!(http.get(format!("http://{addr}{page}")).send().await.unwrap().text().await.unwrap().contains("fake view"));
    assert_eq!(http.get(format!("http://{addr}/computer/view/%2e%2e/state")).send().await.unwrap().status(), 404);

    let knock = async |origin: String| {
        let mut wire = tokio::net::TcpStream::connect(addr).await.unwrap();
        let ask = format!("GET /computer/ada/websockify HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n");
        wire.write_all(ask.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(wire.read_u8().await.unwrap());
        }
        (wire, String::from_utf8(head).unwrap())
    };
    assert!(knock("https://evil.example".into()).await.1.starts_with("HTTP/1.1 403"));
    let (mut wire, head) = knock(format!("http://{addr}")).await;
    assert!(head.starts_with("HTTP/1.1 101") && head.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{head}");
    wire.write_all(b"moved the mouse").await.unwrap();
    let mut echo = [0; 15];
    wire.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"moved the mouse");
    assert_eq!(call("GET", "/rpc/v1/computers", json!({})).await.1["computers"][0]["watching"], 1);

    let (status, shown) = call("PUT", "/rpc/v1/secrets/connection", json!({ "token": "ops_good1234" })).await;
    assert_eq!((status, &shown["token"], &shown["vaults"]), (200, &json!("••••1234"), &json!(["Bots"])));
    assert!(call("PUT", "/rpc/v1/secrets/connection", json!({ "token": "ops_wrong" })).await.0 == 400);

    // Taken away: the stand-in's screen ends with it.
    assert_eq!(call("PUT", "/rpc/v1/computers/ada", json!({ "on": false })).await.1["computers"], json!([]));
    server_task.abort();
    host.shutdown().unwrap();
}
