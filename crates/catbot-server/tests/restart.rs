//! A restart, with a real file. In a file of its own: it sets the home folder for the whole process.

mod stand_in;

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use stand_in::{Home, say};

#[test]
fn a_waiting_message_is_answered_after_a_restart_and_the_cut_one_is_shown() {
    let tmp = Arc::new(tempfile::tempdir().unwrap());
    // SAFETY: before any other thread is started. Nobody's real home is looked at.
    unsafe { std::env::set_var("HOME", tmp.path().join("person")) };
    let runtime = || tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();

    let first = runtime();
    let chat = first.block_on(async {
        let home = Home::at(tmp.clone(), false).await;
        home.ollama.will("Moxie", vec![json!({ "hang": true })]);
        let chat = home.tell("moxie", "one").await;
        home.until("/rpc/v1/turns", |t| t["turns"][0]["state"] == "running").await;
        let (_, waits) = home.send("POST", "/rpc/v1/turns", json!({ "bot_id": "moxie", "thread_id": chat, "text": "two" })).await;
        assert_eq!(waits["queued"], true);
        chat
    });
    // As if the power went: nothing is told to stop.
    first.shutdown_timeout(Duration::from_secs(2));

    runtime().block_on(async {
        let home = Home::at(tmp.clone(), false).await;
        home.ollama.will("Moxie", vec![say("Two it is.")]);
        // Its AI may be asked before it was told what to say; then it says so.
        let messages = home.until(&format!("/rpc/v1/threads/{chat}/messages"), |m| m["messages"].as_array().unwrap().len() == 4).await;
        let cut = messages["messages"].as_array().unwrap().iter().find(|m| m["stopped_early"] == true).unwrap();
        assert_eq!(cut["notices"][0], "Catbot was closed while this turn ran.");
        assert!(home.get("/rpc/v1/turns").await["turns"].as_array().unwrap().is_empty());
        let read = home.ollama.read_by("Moxie");
        assert_eq!(read.len(), 1, "the cut turn is not run again by itself");
        assert!(read[0]["messages"].to_string().contains("two"));
        home.host.close_chat().await;
        home.host.shutdown().unwrap();
    });
}
