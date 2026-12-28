//! A file-backed home, using the real HTTP snapshot route and no live accounts.
use crate::stand_in;

use serde_json::json;
use stand_in::Home;
use std::sync::Arc;

#[tokio::test]
async fn snapshot_uses_the_active_ledger_and_refuses_live_database_replacement() {
    let tmp = Arc::new(tempfile::tempdir().unwrap());
    let home = Home::at(tmp, false).await;
    home.host
        .ledger
        .lock()
        .unwrap()
        .connection()
        .execute_batch(
            "CREATE TABLE qa_marker(value TEXT); INSERT INTO qa_marker VALUES ('committed');",
        )
        .unwrap();
    let (status, body) = home
        .send("POST", "/rpc/v1/updates/snapshot", json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    let snap = &body["snapshot"];
    assert_eq!(snap["has_db"], true);
    let path = home
        .host
        .update_manager
        .snapshots_dir()
        .join(snap["id"].as_str().unwrap())
        .join("catbot.db");
    let copy =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let marker: String = copy
        .query_row("SELECT value FROM qa_marker", [], |r| r.get(0))
        .unwrap();
    assert_eq!(marker, "committed");

    // Do not use a valid binary snapshot ID for a negative HTTP test.
    let (status, _) = home
        .send(
            "POST",
            "/rpc/v1/updates/rollback",
            json!({"snapshot_id":"snap-no-such-snapshot","restore_db":true}),
        )
        .await;
    assert_eq!(status, 409);
    home.host.close_chat().await;
    home.host.shutdown().unwrap();
}
