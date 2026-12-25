//! Against a stand-in ComfyUI, in a folder Catbot starts it from.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use comfy_client::{Change, Comfy, ComfyTools, KeepFile};
use gpu_lease::{GpuDevice, GpuLeasePort, GpuVendor, InMemoryGpuBroker, LeaseRequest};
use serde_json::{Value, json};
use sql_ledger::SqlLedger;
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolOutput, ToolProviderPort};
use uuid::Uuid;

struct Person(Mutex<bool>, Mutex<Vec<ApprovalAsk>>);
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.1.lock().unwrap().push(ask);
        if *self.0.lock().unwrap() { ApprovalAnswer::AllowOnce } else { ApprovalAnswer::Deny { reason: None } }
    }
}

struct Set {
    comfy: Arc<Comfy>,
    tools: ComfyTools,
    person: Arc<Person>,
    gpus: Arc<InMemoryGpuBroker>,
    kept: Arc<Mutex<Vec<(String, String)>>>,
    tmp: tempfile::TempDir,
}

async fn set(idle: Duration) -> Set {
    let tmp = tempfile::tempdir().unwrap();
    let install = tmp.path().join("Toolbox/ComfyUI");
    std::fs::create_dir_all(install.join("comfy")).unwrap();
    std::fs::create_dir(tmp.path().join("work")).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/main.py"), install.join("main.py")).unwrap();
    let card = GpuDevice { id: "amd-0".into(), vendor: GpuVendor::Amd, name: "Big card".into(), total_vram_mb: 16_000, reserved_headroom_mb: 1000 };
    let gpus = Arc::new(InMemoryGpuBroker::new(vec![card]));
    let kept: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let shelf = Arc::clone(&kept);
    let keep: KeepFile = Arc::new(move |name, mime, _| {
        shelf.lock().unwrap().push((name.into(), mime.into()));
        Ok(Uuid::new_v4())
    });
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let comfy = Arc::new(Comfy::new(ledger, gpus.clone(), keep, vec![tmp.path().into()], idle, reqwest::Client::new()).unwrap());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    comfy.change(Change { url: Some(format!("http://127.0.0.1:{port}")), bot_ids: Some(vec!["ada".into()]), image_workflow: Some("portrait".into()), ..Default::default() }).await.unwrap();
    let person = Arc::new(Person(Mutex::new(true), Mutex::default()));
    Set { tools: ComfyTools::new(Arc::clone(&comfy), person.clone()), comfy, person, gpus, kept, tmp }
}

impl Set {
    fn work(&self) -> PathBuf {
        self.tmp.path().join("work")
    }
    fn log(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("Toolbox/ComfyUI/log")).unwrap_or_default()
    }
    async fn call(&self, bot: &str, tool: &str, args: Value) -> ToolOutput {
        let ctx = ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: self.work() };
        self.tools.call(&ctx, tool, &args).await
    }
}

#[tokio::test]
async fn a_saved_workflow_runs_after_a_yes_with_its_words_changed_and_its_picture_comes_back() {
    let s = set(Duration::from_secs(600)).await;
    assert!(!s.call("bob", "comfy_status", json!({})).await.ok);
    assert_eq!(s.comfy.view().await["open"], false, "looking at the settings starts nothing");
    let seen = s.call("ada", "comfy_workflows", json!({ "name": "portrait" })).await;
    assert!(seen.ok && seen.text.contains("6.text"), "{}", seen.text);
    assert_eq!(s.comfy.view().await["open"], true, "asking for something started it");

    let args = json!({ "workflow": "portrait", "set": { "6.text": "a red barn", "3.seed": 42 }, "why": "for the poster" });
    *s.person.0.lock().unwrap() = false;
    assert!(!s.call("ada", "comfy_run", args.clone()).await.ok);
    assert!(!s.log().contains("/prompt"));
    let card = s.person.1.lock().unwrap()[0].detail.clone();
    assert!(card.contains("for the poster") && card.contains("text=\"a red barn\"") && card.contains("seed=42"), "{card}");

    *s.person.0.lock().unwrap() = true;
    let made = s.call("ada", "comfy_run", args).await;
    assert!(made.ok && made.assets.len() == 1, "{}", made.text);
    assert_eq!(*s.kept.lock().unwrap(), [("_sly.png".to_string(), "image/png".to_string())], "its name can't lead elsewhere");
    assert!(s.work().join("attachments/_sly.png").is_file());
    assert!(s.gpus.active_leases().is_empty(), "the card is given back");
    s.comfy.stop().await;
}

#[tokio::test]
async fn a_picture_goes_in_only_from_the_bots_folder() {
    let s = set(Duration::from_secs(600)).await;
    std::fs::write(s.work().join("in.png"), "png").unwrap();
    std::fs::write(s.tmp.path().join("private.png"), "png").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(s.tmp.path().join("private.png"), s.work().join("sly.png")).unwrap();
    let graph = json!({ "1": { "class_type": "LoadImage", "inputs": { "image": "" } }, "9": { "class_type": "SaveImage", "inputs": { "images": ["1", 0] } } });
    for bad in ["../private.png", "sly.png"] {
        assert!(s.call("ada", "comfy_run", json!({ "graph": graph, "pictures": { "1.image": bad } })).await.text.contains("own folder"));
    }
    assert!(s.person.1.lock().unwrap().is_empty());
    assert!(s.call("ada", "comfy_run", json!({ "graph": graph, "pictures": { "1.image": "in.png" } })).await.ok);
    assert!(s.log().contains("in.png"));
    let unknown = json!({ "1": { "class_type": "Fancy", "inputs": {} } });
    assert!(s.call("ada", "comfy_run", json!({ "graph": unknown })).await.text.contains("no node"));
    s.comfy.stop().await;
}

#[tokio::test]
async fn a_picture_is_drawn_with_the_chosen_workflow_and_a_new_seed() {
    let s = set(Duration::from_secs(600)).await;
    assert_eq!(s.comfy.draw("ada", "a fox").await.unwrap().mime, "image/png");
    let log = s.log();
    assert!(log.contains("a fox") && !log.contains("\"seed\": 1,"), "{log}");
    assert!(s.comfy.draw("ada", "a bad fox").await.unwrap_err().contains("out of memory"));
    s.comfy.stop().await;
}

#[tokio::test]
async fn a_run_waits_for_room_on_the_graphics_card() {
    let s = set(Duration::from_secs(600)).await;
    let busy = s.gpus.acquire(LeaseRequest { holder: "local-infer".into(), purpose: "chat".into(), preferred_gpu_id: None, vram_mb: 12_000, exclusive: false }).unwrap();
    let comfy = Arc::clone(&s.comfy);
    let run = tokio::spawn(async move { comfy.draw("ada", "a fox").await });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!s.log().contains("/prompt"), "nothing is queued while the card is full");
    s.gpus.release(busy.lease_id).unwrap();
    run.await.unwrap().unwrap();
    s.comfy.stop().await;
}

#[tokio::test]
async fn it_stops_when_idle_but_not_with_a_job_going() {
    let s = set(Duration::from_millis(600)).await;
    let ctx = "ada";
    let slow = tokio::time::timeout(Duration::from_secs(4), s.call(ctx, "comfy_run", json!({ "workflow": "portrait", "set": { "6.text": "slow" } }))).await;
    assert!(slow.is_err(), "still going");
    assert_eq!(s.comfy.view().await["open"], true, "a job counts as use");
    let status = s.call(ctx, "comfy_status", json!({})).await.text;
    let job = status.split("\"job\": \"").nth(1).unwrap().split('"').next().unwrap().to_string();
    assert!(s.call(ctx, "comfy_cancel", json!({ "job": job })).await.ok);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(s.comfy.view().await["open"], false);
}

#[tokio::test]
async fn a_folder_that_is_not_comfyui_is_refused() {
    let s = set(Duration::from_secs(600)).await;
    let change = |c: Change| s.comfy.change(c);
    assert!(change(Change { add_install: Some(s.work().display().to_string()), ..Default::default() }).await.is_err());
    assert!(change(Change { install: Some("/usr".into()), ..Default::default() }).await.is_err());
    assert!(change(Change { url: Some("file:///etc".into()), ..Default::default() }).await.is_err());
    change(Change { enabled: Some(false), ..Default::default() }).await.unwrap();
    assert!(s.comfy.start().await.is_err());
}

#[tokio::test]
async fn every_bot_may_ask_for_it_once_there_is_a_comfyui_and_a_no_runs_nothing() {
    let s = set(Duration::from_secs(600)).await;
    let ctx = ToolContext { bot_id: "bob".into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: s.work() };
    let new = |roots: Vec<PathBuf>| {
        let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
        let keep: KeepFile = Arc::new(|_, _, _| Ok(Uuid::new_v4()));
        ComfyTools::new(Arc::new(Comfy::new(ledger, s.gpus.clone(), keep, roots, Duration::from_secs(600), reqwest::Client::new()).unwrap()), s.person.clone())
    };
    assert!(new(vec![]).tools(&ctx).await.is_empty(), "nothing to use");
    assert!(!new(vec![s.tmp.path().into()]).tools(&ctx).await.is_empty(), "nobody chose the bots, so each may ask");
    assert!(s.tools.tools(&ctx).await.is_empty(), "the person named the bots");
}
