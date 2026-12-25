use std::path::Path;
use std::sync::{Arc, Mutex};

use keys_port::MemoryKeys;
use secret_broker::{Broker, Connection};
use serde_json::json;
use sql_ledger::SqlLedger;
use turn_port::{ToolContext, ToolProviderPort};
use uuid::Uuid;

#[tokio::test]
async fn a_ticked_bot_sees_names_and_the_value_is_only_for_the_command() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-op.py").display().to_string();
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let broker = Broker::new(Arc::clone(&ledger), Arc::new(MemoryKeys::default()), Some(vec!["python3".into(), script])).unwrap();
    let connect = |t: &str| broker.connect(Connection { token: Some(t.into()) });
    assert!(connect("hello").await.unwrap_err().contains("ops_"));
    assert!(connect("ops_wrong").await.unwrap_err().contains("invalid service account token"));
    connect("ops_good1234").await.unwrap();
    broker.set_bots(&["ada".into()]).unwrap();
    let view = broker.view().unwrap();
    assert_eq!((&view["token"], &view["vaults"]), (&json!("••••1234"), &json!(["Bots"])));

    let ctx = |bot: &str| ToolContext { bot_id: bot.into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: std::env::temp_dir() };
    assert!(broker.tools(&ctx("bob")).await.is_empty());
    assert!(!broker.call(&ctx("bob"), "secrets_list", &json!({})).await.ok);
    let fields = broker.call(&ctx("ada"), "secrets_list", &json!({ "item": "github" })).await.text;
    assert!(fields.contains("op://Bots/GitHub/password") && !fields.contains("hunter2"), "{fields}");

    let wanted = [("GH".to_string(), "op://Bots/GitHub/password".to_string())];
    assert!(broker.read("bob", &wanted, "command").await.is_err());
    assert!(broker.read("ada", &[("LD_PRELOAD".into(), wanted[0].1.clone())], "command").await.is_err());
    assert_eq!(broker.read("ada", &wanted, "command").await.unwrap()[0].1, "hunter2-secret-value");
    let view = broker.view().unwrap();
    assert_eq!((&view["uses"][0]["reference"], view["uses"].as_array().unwrap().len()), (&json!("op://Bots/GitHub/password"), 1));
    assert!(!view.to_string().contains("hunter2"));

    broker.connect(Connection { token: None }).await.unwrap();
    assert!(!broker.allowed("ada"));
}
