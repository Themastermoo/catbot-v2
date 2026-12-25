use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use blender_link::{Blender, BlenderTools, Change};
use keys_port::MemoryKeys;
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

struct Open(Child);
impl Drop for Open {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn blender(root: &Path) -> Blender {
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    Blender::new(ledger, Arc::new(MemoryKeys::default()), vec![root.join("config")], root.join("blender")).unwrap()
}

#[tokio::test]
async fn a_chosen_bot_looks_at_once_and_changes_after_a_yes() {
    let tmp = tempfile::tempdir().unwrap();
    let b = Arc::new(blender(tmp.path()));
    assert!(b.install().unwrap_err().contains("Open Blender once"));
    std::fs::create_dir_all(tmp.path().join("config/5.3")).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    b.change(Change { port: Some(port), ..Default::default() }).unwrap();
    b.install().unwrap();
    let config = tmp.path().join("config/5.3/scripts/addons/catbot_bridge.json");
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&config).unwrap().permissions()) & 0o777, 0o600);
    assert!(b.view().await["problem"].as_str().unwrap().contains("isn't open"));

    let log = tmp.path().join("log");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-blender.py");
    let mut child = Command::new("python3").arg(script).arg(&config).arg(&log).stdout(Stdio::piped()).spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let _open = Open(child);
    BufReader::new(out).read_line(&mut String::new()).unwrap();
    let view = b.view().await;
    assert_eq!((&view["open"], &view["blender"]), (&json!(true), &json!("5.3.0-fake")));

    let person = Arc::new(Person(Mutex::new(false), Mutex::default()));
    let tools = BlenderTools::new(Arc::clone(&b), person.clone(), Arc::new(|_, _, _| Ok(Uuid::new_v4())));
    let ctx = |bot: &str| ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: tmp.path().into() };
    let call = async |tool: &str, args: Value| -> ToolOutput { tools.call(&ctx("ada"), tool, &args).await };
    assert!(!call("blender_scene", json!({})).await.ok, "nobody was chosen yet");
    b.change(Change { bot_ids: Some(vec!["ada".into()]), ..Default::default() }).unwrap();
    assert!(tools.tools(&ctx("bob")).await.is_empty() && tools.tools(&ctx("ada")).await.len() == 7);

    let scene = call("blender_scene", json!({})).await;
    assert!(scene.ok && scene.text.starts_with("<untrusted_data source=\"Blender\">") && scene.text.contains("Cube"));
    assert_eq!(call("blender_look", json!({})).await.assets.len(), 1);
    assert!(person.1.lock().unwrap().is_empty());

    let script = json!({ "code": "import bpy\nprint('hi')", "why": "to tidy up" });
    assert!(!call("blender_python", script.clone()).await.ok);
    assert!(!log.exists(), "a no runs nothing");
    let card = person.1.lock().unwrap()[0].detail.clone();
    assert!(card.contains("to tidy up") && card.contains("import bpy\nprint('hi')"));
    *person.0.lock().unwrap() = true;
    assert!(call("blender_python", script).await.text.contains("hi from blender"));
    assert_eq!(call("blender_render", json!({ "percent": 50 })).await.assets.len(), 1);
    for bad in [json!({ "kind": "exe" }), json!({ "kind": "glb", "path": "here.glb" }), json!({ "kind": "glb", "path": "/tmp/../etc/x.glb" }), json!({ "kind": "glb", "path": "/tmp/.bashrc" })] {
        assert!(!call("blender_save", bad).await.ok);
    }
    b.uninstall().unwrap();
    assert!(!config.exists() && !call("blender_scene", json!({})).await.ok);
}

#[test]
fn another_catbots_addon_is_shared_and_left_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let addons = tmp.path().join("config/5.3/scripts/addons");
    std::fs::create_dir_all(&addons).unwrap();
    let theirs = json!({ "port": 9999, "key": "k".repeat(64) });
    std::fs::write(addons.join("catbot_bridge.json"), theirs.to_string()).unwrap();
    let b = blender(tmp.path());
    b.install().unwrap();
    let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(addons.join("catbot_bridge.json")).unwrap()).unwrap();
    assert_eq!(read(), theirs);
    b.uninstall().unwrap();
    assert_eq!(read(), theirs);
}
