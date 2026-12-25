//! Installs and sign-ins, with stand-ins on this computer.
#![cfg(unix)]

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{Json, Router, routing::{get, post}};
use engine_kit::Homes;
use engine_setup::{OpenRouterLogIn, Pack, Registry, Source, download, install, newer, runnable, sign_in};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

fn script(dir: &tempfile::TempDir, text: &str) -> PathBuf {
    let path = dir.path().join("program");
    std::fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path
}
async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}
async fn ended(rx: oneshot::Receiver<Result<(), String>>) -> Result<(), String> {
    tokio::time::timeout(Duration::from_secs(20), rx).await.unwrap().unwrap()
}

#[tokio::test]
async fn a_sign_in_shows_its_page_takes_a_code_and_never_blocks_on_its_own_words() {
    let dir = tempfile::tempdir().unwrap();
    // After its page it writes far more than a pipe holds, then waits for the code.
    let program = script(&dir, "echo 'See https://example.com/terms'\necho 'Paste the code from https://sign.in/go?x=1 here'\nhead -c 300000 /dev/zero | tr '\\0' 'x' >&2\nread code\n[ \"$code\" = good ] || { echo 'wrong code'; exit 1; }");
    let homes = Homes::at(dir.path(), dir.path());
    for (code, want) in [("good", Ok(())), ("bad", Err("wrong code".to_string()))] {
        let (tx, rx) = oneshot::channel();
        let (shown, input, _task) = sign_in(&program, &[], vec![], &homes, "https://sign.in/", true, |done| { let _ = tx.send(done); }).await.unwrap();
        assert_eq!((shown.url.as_deref(), shown.asks_code), (Some("https://sign.in/go?x=1"), true));
        input.unwrap().write_all(format!("{code}\n").as_bytes()).await.unwrap();
        let done = ended(rx).await;
        assert!(done == want || done.as_ref().is_err_and(|e| e.contains("wrong code")), "{done:?}");
    }
}

#[tokio::test]
async fn an_install_line_runs_and_tells_its_trouble() {
    let homes = Homes::at("/nowhere", "/nowhere");
    let said = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = oneshot::channel();
    let hears = said.clone();
    let _task = install("echo getting it; echo disk full >&2; exit 3", &homes, move |l| hears.lock().unwrap().push(l.to_string()), |done| { let _ = tx.send(done); }).unwrap();
    assert!(ended(rx).await.unwrap_err().contains("disk full"));
    assert!(said.lock().unwrap().contains(&"getting it".to_string()));
    assert_eq!(runnable("npm install -g x (then sign in)").as_deref(), Some("npm install -g x"));
    assert_eq!(runnable("Install Muse Code CLI"), None);
}

#[tokio::test]
async fn a_download_is_used_only_when_its_checksum_is_right() {
    let mut zipped = Vec::new();
    {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut zipped));
        zip.start_file("bin/agent", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"#!/bin/sh\n").unwrap();
        zip.finish().unwrap();
    }
    let sha256 = { use sha2::Digest; format!("{:x}", sha2::Sha256::digest(&zipped)) };
    let url = serve(Router::new().route("/a.zip", get(move || async move { zipped })).route("/muse-code/agent.json", get(|| async { Json(json!({ "version": "2.0.0" })) }))).await;
    let dir = tempfile::tempdir().unwrap();
    let homes = Homes::at(dir.path(), dir.path());
    let mut source = Source { url: format!("{url}/a.zip"), sha256: "00".into(), program: "bin/agent".into(), pack: Pack::Zip };
    assert!(download(&homes, "muse-code", "1.0", &source, |_, _| {}).await.unwrap_err().contains("checksum"));
    assert_eq!(std::fs::read_dir(homes.agent("muse-code")).unwrap().count(), 0, "nothing of it stays");
    source.sha256 = sha256;
    let program = download(&homes, "muse-code", "1.0", &source, |_, _| {}).await.unwrap();
    assert_eq!(program, homes.agent("muse-code").join("1.0/bin/agent"));
    assert_eq!(Registry::at(&url).latest("muse-code").await.unwrap(), "2.0.0");
    assert!(newer("1.10.0", "1.9.9") && !newer("1.6.2", "1.6.2"));
}

#[tokio::test]
async fn openrouter_gives_a_key_to_the_log_in_that_asked() {
    let keys = |Json(ask): Json<Value>| async move {
        assert!(ask["code"] == "the-code" && ask["code_verifier"].as_str().unwrap().len() >= 43);
        Json(json!({ "key": "sk-or-new" }))
    };
    let log_in = OpenRouterLogIn::at(&serve(Router::new().route("/api/v1/auth/keys", post(keys))).await);
    assert!(log_in.finish("the-code", "x").await.unwrap_err().contains("No OpenRouter log-in"));
    let page = log_in.start("http://localhost:8798/back").unwrap();
    let state = page.split("state=").nth(1).unwrap().split('&').next().unwrap();
    assert!(log_in.finish("the-code", "someone-else").await.is_err());
    assert_eq!(log_in.finish("the-code", state).await.unwrap(), "sk-or-new");
    assert!(log_in.finish("the-code", state).await.is_err(), "once");
}
