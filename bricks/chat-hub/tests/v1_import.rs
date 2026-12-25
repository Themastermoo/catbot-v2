//! Bots, chats and files come over from Catbot V1, once, and V2's own changes stay.

use std::sync::{Arc, Mutex};

use chat_hub::{FolderAccess, SqliteChatHub};
use rusqlite::{Connection, params};
use sql_ledger::SqlLedger;
use uuid::Uuid;

#[test]
fn bots_chats_and_files_are_imported_once() {
    let hub = SqliteChatHub::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))).unwrap();
    // Verify read-only V1 DB importer.
    let tmp = tempfile::tempdir().unwrap();
    let v1_path = tmp.path().join("v1.db");
    {
        let c = Connection::open(&v1_path).unwrap();
        c.execute_batch(
            "CREATE TABLE bots (id TEXT, name TEXT, instructions TEXT, color TEXT, mark TEXT);
             CREATE TABLE bot_profiles (bot_id TEXT, title TEXT, archived_at TEXT);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
             INSERT INTO bots VALUES ('b1', 'Kiwi', 'Write haiku poems.', 'coral', 'robot-head');
             INSERT INTO bot_profiles VALUES ('b1', 'Poet Bot', NULL);
             INSERT INTO bots VALUES ('b2', 'OldBot', 'Archived', '#999999', 'cat-head');
             INSERT INTO bot_profiles VALUES ('b2', 'Archived', '2026-12-01');
             INSERT INTO settings VALUES ('departments', '{\"list\":[{\"name\":\"Poetry Guild\",\"chief\":\"b1\",\"instructions\":\"\"}],\"members\":{\"b1\":\"Poetry Guild\"}}');",
        )
        .unwrap();
    }
    let summary = hub.import_v1_bots(&v1_path).unwrap();
    assert_eq!(summary.bots_imported, 1);
    assert_eq!(summary.teams_imported, 1);
    assert_eq!(summary.bot_ids, vec!["kiwi"]);
    let kiwi = hub.get_bot("kiwi").unwrap();
    assert_eq!(kiwi.source, "v1-import");
    assert_eq!(kiwi.color, "coral");
    assert_eq!(kiwi.mark, "robot-head");
    assert_eq!(kiwi.team_id.as_deref(), Some("poetry-guild"));
    assert_eq!(hub.list_teams().unwrap().len(), 1);
    
    // Verify idempotent V1 chat history & attachment import.
    let att_file = tmp.path().join("attachments/note.txt");
    std::fs::create_dir_all(att_file.parent().unwrap()).unwrap();
    std::fs::write(&att_file, b"hello v1 attachment").unwrap();
    {
        let c = Connection::open(&v1_path).unwrap();
        c.execute_batch(
            "CREATE TABLE conversations (id TEXT, bot_id TEXT, title TEXT, created_at TEXT, updated_at TEXT, archived_at TEXT);
             CREATE TABLE messages (id INTEGER, conversation_id TEXT, role TEXT, body TEXT, detail TEXT, at TEXT);
             CREATE TABLE attachments (id TEXT, bot_id TEXT, name TEXT, path TEXT, mime TEXT, size INTEGER, created_at TEXT);
             INSERT INTO conversations VALUES ('c1', 'b1', 'Haiku Session', '2026-12-20T00:00:00Z', '2026-12-20T00:05:00Z', NULL);
             INSERT INTO messages VALUES (1, 'c1', 'person', 'Write a poem', '', '2026-12-20T00:00:01Z');
             INSERT INTO messages VALUES (2, 'c1', 'bot', 'Silent rust compiles', '', '2026-12-20T00:00:02Z');
             INSERT INTO attachments VALUES ('a1', 'b1', 'note.txt', 'attachments/note.txt', 'text/plain', 19, '2026-12-20T00:01:00Z');",
        )
        .unwrap();
    }
    let h1 = hub
        .import_v1_history(&v1_path, tmp.path(), None, |_info, bytes| {
            assert_eq!(bytes, b"hello v1 attachment");
            Some(Uuid::new_v4().to_string())
        })
        .unwrap();
    assert_eq!(h1.threads_imported, 1);
    assert_eq!(h1.messages_imported, 2);
    assert_eq!(h1.attachments_imported, 1);
    
    // Running a second time must import 0 duplicates!
    let h2 = hub
        .import_v1_history(&v1_path, tmp.path(), None, |_info, _bytes| {
            panic!("duplicate attachment should be skipped");
        })
        .unwrap();
    assert_eq!(h2.threads_imported, 0);
    assert_eq!(h2.threads_skipped_existing, 1);
    assert_eq!(h2.messages_imported, 0);
    assert_eq!(h2.messages_skipped_existing, 2);
    assert_eq!(h2.attachments_imported, 0);
    }

    #[test]
    fn v1_import_keeps_bot_engine_backups_and_respects_v2_customizations_and_readonly_folders() {
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let hub = SqliteChatHub::new(Arc::clone(&ledger)).unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let ro_dir = tmp.path().join("readonly_docs");
    let rw_dir = tmp.path().join("bot_ws");
    std::fs::create_dir_all(&ro_dir).unwrap();
    std::fs::create_dir_all(&rw_dir).unwrap();
    std::fs::write(ro_dir.join("note.txt"), "secret read only").unwrap();

    let v1_path = tmp.path().join("v1_full.db");
    {
        let c = Connection::open(&v1_path).unwrap();
        let extra = serde_json::to_string(&vec![FolderAccess {
            path: ro_dir.clone(),
            mode: "read".into(),
        }])
        .unwrap();
        c.execute_batch(
            "CREATE TABLE bots (id TEXT, name TEXT, instructions TEXT, color TEXT, mark TEXT, engine TEXT, model TEXT, effort TEXT, mode TEXT, codex INTEGER, folder TEXT, read_folders TEXT);
             CREATE TABLE bot_profiles (bot_id TEXT, title TEXT, archived_at TEXT);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);",
        )
        .unwrap();
        c.execute(
            "INSERT INTO bots VALUES ('u1', 'Consultant', 'Advise clearly', 'silver', 'cat-head', 'antigravity', 'gemini-4-neon', 'xhigh', 'bypassPermissions', 1, ?1, ?2)",
            params![rw_dir.display().to_string(), extra],
        )
        .unwrap();
        c.execute("INSERT INTO bot_profiles VALUES ('u1', 'Software Consultant', NULL)", [])
            .unwrap();
        c.execute(
            "INSERT INTO settings VALUES ('backups:u1', '[{\"engine\":\"claude\",\"model\":\"opus\"}]')",
            [],
        )
        .unwrap();
    }

    let summary = hub.import_v1_bots(&v1_path).unwrap();
    assert_eq!(summary.bots_imported, 1);
    let mut bot = hub.get_bot("consultant").unwrap();
    assert_eq!(bot.engine_id, "antigravity");
    assert_eq!(bot.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(bot.effort.as_deref(), Some("xhigh"));
    assert_eq!(bot.approval_mode, "bypassPermissions");
    assert_eq!(bot.backups.len(), 1);
    assert_eq!(bot.backups[0].engine, "claude");

    assert_eq!(bot.extra_folders, [FolderAccess { path: ro_dir.clone(), mode: "read".into() }]);

    // Customize in V2, then re-import from V1: V2 choice must NOT be overwritten!
    bot.engine_id = "openai".into();
    bot.model = Some("gpt-5".into());
    bot.v2_customized = true;
    hub.upsert_bot(bot).unwrap();

    let _ = hub.import_v1_bots(&v1_path).unwrap();
    let after = hub.get_bot("consultant").unwrap();
    assert_eq!(after.engine_id, "openai");
    assert_eq!(after.model.as_deref(), Some("gpt-5"));
}
