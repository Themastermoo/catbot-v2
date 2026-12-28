//! Integration tests covering Catbot V2 Starter Codex & Markdown Browser spec section 7.
//!
//! Every test uses isolated temporary directories and injected `HostConfig` inputs — never the
//! real `$HOME`, never `~/VaultCodex`, and never `~/.local/share/catbot-v2`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use catbot_foundation::HostConfig;
use catbot_server::assembly::validate_codex_root;
use catbot_server::{AssembledHost, build_remote_router, build_router};
use codex_starter::{
    CodexChoice, CodexSource, CodexStarterPort, Report, ResolveInputs, STARTER_FILES,
    STARTER_FOLDERS,
};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use turn_port::{ToolContext, ToolProviderPort};
use uuid::Uuid;

fn isolated_config(home_dir: PathBuf, memory_vault: PathBuf) -> HostConfig {
    HostConfig {
        home_dir,
        listen_addr: "127.0.0.1:0".parse().unwrap(),
        codex_vault: None,
        memory_vault: Some(memory_vault),
        codex_env: None,
    }
}

async fn serve(host: Arc<AssembledHost>) -> (String, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_router(host);
    tokio::spawn(async move { axum::serve(listener, app).await });
    (format!("http://{addr}"), addr.to_string())
}

fn http() -> Client {
    Client::builder().no_proxy().build().unwrap()
}

fn collect_mtimes(root: &Path) -> BTreeMap<PathBuf, SystemTime> {
    let mut map = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let ft = entry.file_type().unwrap();
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                let rel = path.strip_prefix(root).unwrap().to_path_buf();
                map.insert(rel, entry.metadata().unwrap().modified().unwrap());
            }
        }
    }
    map
}

/// Section 7 row 1 (`REQ-CXS-005`, `020`–`025`): empty home, no env -> `<home>/VaultCodex` has all contents.
#[tokio::test]
async fn empty_home_creates_starter_codex_with_all_contents() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let cfg = isolated_config(home.clone(), tmp.path().join("memory"));

    let host = AssembledHost::boot(cfg, false, Some(vec![])).unwrap();
    let st = host.codex_status();
    let codex = home.join("VaultCodex");
    assert_eq!(st.path.as_deref(), Some(codex.as_path()));
    assert_eq!(st.source, CodexSource::Own);

    for folder in STARTER_FOLDERS {
        assert!(codex.join(folder).is_dir(), "missing starter folder {folder}");
    }
    for &(rel, _) in STARTER_FILES {
        let p = codex.join(rel);
        assert!(p.is_file(), "missing starter file {rel}");
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("---\n"), "{rel} missing frontmatter");
        assert!(text.contains("type:") && text.contains("summary:") && text.contains("created:"));
    }
    host.shutdown().unwrap();
}

/// Section 7 row 2 (`REQ-CXS-010`): second start changes no starter files (compare modification times).
#[tokio::test]
async fn second_start_changes_no_starter_files() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let mem = tmp.path().join("memory");
    let codex = home.join("VaultCodex");

    let host1 = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    host1.shutdown().unwrap();

    let before = collect_mtimes(&codex);
    // STARTER_FILES + OWNER_MARKER (`.catbot-codex-starter`)
    assert_eq!(before.len(), STARTER_FILES.len() + 1);
    std::thread::sleep(Duration::from_millis(25));

    let host2 = AssembledHost::boot(isolated_config(home, mem), false, Some(vec![])).unwrap();
    let after = collect_mtimes(&codex);
    assert_eq!(before, after, "second start must not touch any starter file");
    host2.shutdown().unwrap();
}

/// Section 7 row 3 (`REQ-CXS-010`): user edits `00 Home.md`, then restart -> the edit stays.
#[tokio::test]
async fn user_edit_to_home_survives_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let mem = tmp.path().join("memory");
    let home_md = home.join("VaultCodex/00 Home.md");

    let host1 = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    host1.shutdown().unwrap();

    let custom = "---\ntype: home\nsummary: My edited home\ncreated: 2026-12-28\n---\n\n# Edited\n";
    std::fs::write(&home_md, custom).unwrap();

    let host2 = AssembledHost::boot(isolated_config(home, mem), false, Some(vec![])).unwrap();
    assert_eq!(std::fs::read_to_string(&home_md).unwrap(), custom);
    host2.shutdown().unwrap();
}

/// Section 7 row 4 (`REQ-CXS-004`, `011`): `~/VaultCodex` exists -> Catbot uses it and writes nothing in it.
#[tokio::test]
async fn existing_user_codex_is_used_without_writing_to_it() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let user_codex = tmp.path().join("user_home/VaultCodex");
    std::fs::create_dir_all(&user_codex).unwrap();
    std::fs::write(user_codex.join("OnlyMine.md"), "# Mine\n").unwrap();

    let mut cfg = isolated_config(home.clone(), tmp.path().join("memory"));
    cfg.codex_vault = Some(user_codex.clone());

    let host = AssembledHost::boot(cfg, false, Some(vec![])).unwrap();
    let st = host.codex_status();
    assert_eq!(st.path.as_deref(), Some(user_codex.as_path()));
    assert_eq!(st.source, CodexSource::Found);
    assert!(!home.join("VaultCodex").exists(), "must not create starter when user Codex exists");

    let entries: Vec<String> = std::fs::read_dir(&user_codex)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["OnlyMine.md"], "must write nothing into user's Codex");
    host.shutdown().unwrap();
}

/// Section 7 row 5 (`REQ-CXS-007`): Catbot's own Codex saved, then `~/VaultCodex` made -> Catbot keeps its own.
#[tokio::test]
async fn saved_own_codex_wins_over_later_user_vault_codex() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let mem = tmp.path().join("memory");

    let host1 = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    assert_eq!(host1.codex_status().source, CodexSource::Own);
    host1.shutdown().unwrap();

    let later_user_codex = tmp.path().join("user_home/VaultCodex");
    std::fs::create_dir_all(&later_user_codex).unwrap();
    std::fs::write(later_user_codex.join("Later.md"), "# Later\n").unwrap();

    let mut cfg2 = isolated_config(home.clone(), mem);
    cfg2.codex_vault = Some(later_user_codex.clone());
    let host2 = AssembledHost::boot(cfg2, false, Some(vec![])).unwrap();
    assert_eq!(host2.codex_status().path, Some(home.join("VaultCodex")));
    assert_eq!(host2.codex_status().source, CodexSource::Own);
    host2.shutdown().unwrap();
}

/// Section 7 row 6 (`REQ-CXS-001`, `002`): `CATBOT_CODEX=/x` uses `/x`; `CATBOT_CODEX=off` uses no Codex and makes none.
#[tokio::test]
async fn env_var_overrides_or_disables_codex() {
    let tmp = tempfile::tempdir().unwrap();

    // Case A: CATBOT_CODEX=/x
    let custom = tmp.path().join("custom_x");
    std::fs::create_dir_all(&custom).unwrap();
    std::fs::write(custom.join("Custom.md"), "# Custom\n").unwrap();
    let home_a = tmp.path().join("data_a");
    let mut cfg_a = isolated_config(home_a.clone(), tmp.path().join("mem_a"));
    cfg_a.codex_env = Some(custom.to_string_lossy().into_owned());
    let host_a = AssembledHost::boot(cfg_a, false, Some(vec![])).unwrap();
    assert_eq!(host_a.codex_status().path, Some(custom.clone()));
    assert_eq!(host_a.codex_status().source, CodexSource::Env);
    assert!(!home_a.join("VaultCodex").exists());
    assert!(!custom.join("00 Home.md").exists(), "must not write starter files into CATBOT_CODEX");
    host_a.shutdown().unwrap();

    // Case B: CATBOT_CODEX=off
    let home_b = tmp.path().join("data_b");
    let mut cfg_b = isolated_config(home_b.clone(), tmp.path().join("mem_b"));
    cfg_b.codex_env = Some("off".into());
    let host_b = AssembledHost::boot(cfg_b, false, Some(vec![])).unwrap();
    assert_eq!(host_b.codex_status().path, None);
    assert_eq!(host_b.codex_status().source, CodexSource::Off);
    assert!(!home_b.join("VaultCodex").exists());
    assert_eq!(host_b.memory_index.bank_root("codex").unwrap(), None);
    host_b.shutdown().unwrap();
}

/// Section 7 row 7 (`REQ-CXS-012`, `013`): own Codex deleted -> recreated; user Codex gone -> no Codex, one notice.
#[tokio::test]
async fn deleted_own_codex_recreated_and_missing_user_codex_notifies_once() {
    let tmp = tempfile::tempdir().unwrap();

    // Own Codex deleted -> recreated on next start.
    let home_own = tmp.path().join("data_own");
    let mem_own = tmp.path().join("mem_own");
    let host1 = AssembledHost::boot(isolated_config(home_own.clone(), mem_own.clone()), false, Some(vec![])).unwrap();
    host1.shutdown().unwrap();

    std::fs::remove_dir_all(home_own.join("VaultCodex")).unwrap();
    assert!(!home_own.join("VaultCodex").exists());

    let host2 = AssembledHost::boot(isolated_config(home_own.clone(), mem_own), false, Some(vec![])).unwrap();
    assert!(home_own.join("VaultCodex/00 Home.md").is_file());
    assert_eq!(host2.codex_status().source, CodexSource::Own);
    assert!(host2.team.inbox.as_ref().unwrap().list(50).is_empty());
    host2.shutdown().unwrap();

    // User Codex gone -> starts with no Codex, creates no new one, posts ONE notice across restarts.
    let home_usr = tmp.path().join("data_usr");
    let mem_usr = tmp.path().join("mem_usr");
    let user_codex = tmp.path().join("user_codex");
    std::fs::create_dir_all(&user_codex).unwrap();

    let mut cfg_u = isolated_config(home_usr.clone(), mem_usr.clone());
    cfg_u.codex_vault = Some(user_codex.clone());
    let h1 = AssembledHost::boot(cfg_u.clone(), false, Some(vec![])).unwrap();
    assert_eq!(h1.codex_status().source, CodexSource::Found);
    h1.shutdown().unwrap();

    std::fs::remove_dir_all(&user_codex).unwrap();

    let h2 = AssembledHost::boot(cfg_u.clone(), false, Some(vec![])).unwrap();
    assert_eq!(h2.codex_status().path, None);
    assert_eq!(h2.codex_status().source, CodexSource::None);
    assert!(!home_usr.join("VaultCodex").exists(), "must not create a new Codex when user Codex is missing");
    let notices = h2.team.inbox.as_ref().unwrap().list(50);
    assert_eq!(notices.len(), 1, "expected one notice, got {notices:?}");
    assert_eq!(notices[0].key.as_deref(), Some("codex:problem"));
    h2.shutdown().unwrap();

    // Another restart while still missing: still only one notice.
    let h3 = AssembledHost::boot(cfg_u, false, Some(vec![])).unwrap();
    assert_eq!(h3.team.inbox.as_ref().unwrap().list(50).len(), 1);
    h3.shutdown().unwrap();
}

/// Section 7 row 8 (`REQ-CXS-015`): data folder read-only -> Catbot starts, no Codex, one notice, reason in log.
#[cfg(unix)]
#[tokio::test]
async fn readonly_data_folder_starts_without_codex_and_logs_notice() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("ro_data");
    std::fs::create_dir_all(home.join("backups")).unwrap();
    let mem = tmp.path().join("mem_writable");

    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o555)).unwrap();
    let _restore = std::mem::DropGuard::new(home.clone(), |p| {
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
    });

    let cfg = isolated_config(home.clone(), mem);
    let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();
    let st = host.codex_status();
    assert_eq!(st.path, None);
    assert_eq!(st.source, CodexSource::None);
    assert!(
        st.startup_log.as_deref().is_some_and(|l| l.contains(&home.join("VaultCodex").display().to_string())),
        "startup log should include full path and error reason: {:?}",
        st.startup_log
    );
    let notices = host.team.inbox.as_ref().unwrap().list(50);
    assert_eq!(notices.len(), 1, "expected one Inbox notice for read-only data folder");
    host.shutdown().unwrap();
}

/// Section 7 row 10 (`REQ-CXS-031`–`033`): bot with Codex access reads/writes `<home>/VaultCodex/01 Inbox/x.md`;
/// bot without access is refused; no bot can read `catbot_v2.db`.
#[tokio::test]
async fn bot_access_allows_starter_codex_only_when_granted_and_hides_db() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let cfg = isolated_config(home.clone(), tmp.path().join("memory"));
    let host = AssembledHost::boot(cfg, false, Some(vec![])).unwrap();

    // Ensure a bot with codex_access=true and a bot with codex_access=false exist.
    let mut allowed = host.chat_hub.get_bot("moxie").unwrap();
    allowed.codex_access = true;
    allowed.approval_mode = "bypassPermissions".into();
    host.chat_hub.upsert_bot(allowed).unwrap();

    let mut denied = host.chat_hub.get_bot("palette").unwrap();
    denied.codex_access = false;
    denied.approval_mode = "bypassPermissions".into();
    host.chat_hub.upsert_bot(denied).unwrap();

    let ws_allowed = home.join("bots/moxie");
    let ws_denied = home.join("bots/palette");
    std::fs::create_dir_all(&ws_allowed).unwrap();
    std::fs::create_dir_all(&ws_denied).unwrap();

    let ctx_allowed = ToolContext {
        bot_id: "moxie".into(),
        thread_id: None,
        turn_id: Uuid::new_v4(),
        approval_mode: "bypassPermissions".into(),
        workspace_dir: ws_allowed,
    };
    let ctx_denied = ToolContext {
        bot_id: "palette".into(),
        thread_id: None,
        turn_id: Uuid::new_v4(),
        approval_mode: "bypassPermissions".into(),
        workspace_dir: ws_denied,
    };

    let target = home.join("VaultCodex/01 Inbox/x.md");
    let write_res = host
        .tool_shelf
        .call(
            &ctx_allowed,
            "write_file",
            &json!({ "path": target, "content": "# X\nhello starter codex" }),
        )
        .await;
    assert!(write_res.ok, "bot with codex_access must write starter Codex: {write_res:?}");

    let read_res = host
        .tool_shelf
        .call(&ctx_allowed, "read_file", &json!({ "path": target }))
        .await;
    assert!(read_res.ok && read_res.text.contains("hello starter codex"), "{read_res:?}");

    let denied_read = host
        .tool_shelf
        .call(&ctx_denied, "read_file", &json!({ "path": target }))
        .await;
    assert!(!denied_read.ok, "bot without codex_access must be refused: {denied_read:?}");

    let db_path = home.join("catbot_v2.db");
    assert!(db_path.is_file());
    let db_read = host
        .tool_shelf
        .call(&ctx_allowed, "read_file", &json!({ "path": db_path }))
        .await;
    assert!(!db_read.ok, "no bot may read catbot_v2.db: {db_read:?}");

    host.shutdown().unwrap();
}

/// Section 7 row 11 (`REQ-CXS-030`): memory vault has a `Codex` link to starter Codex and bot prompt names it.
#[cfg(unix)]
#[tokio::test]
async fn memory_vault_links_starter_codex_and_prompt_names_it() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let mem = tmp.path().join("memory");
    let host = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();

    let starter_dir = home.join("VaultCodex");
    assert_eq!(std::fs::read_link(mem.join("Codex")).unwrap(), starter_dir);
    assert_eq!(host.memory_index.bank_root("codex").unwrap(), Some(starter_dir.clone()));

    let mut bot = host.chat_hub.get_bot("moxie").unwrap();
    bot.codex_access = true;
    let prompt = host.bot_access.told(&bot, true);
    assert!(prompt.contains(&starter_dir.display().to_string()), "{prompt}");
    assert!(prompt.contains("00 Home.md"), "{prompt}");
    host.shutdown().unwrap();
}

/// Section 7 row 12 (`REQ-CXS-040`–`042`): Settings route returns path + source, change takes effect
/// on the next turn without restart, and Home Door refuses website requests with 403.
#[tokio::test]
async fn settings_codex_route_updates_next_turn_and_enforces_home_door() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let mem = tmp.path().join("memory");
    let host = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    let (base, host_hdr) = serve(host.clone()).await;
    let client = http();

    // GET returns starter path & source label.
    let got: Value = client.get(format!("{base}/rpc/v1/settings/codex")).send().await.unwrap().json().await.unwrap();
    assert_eq!(got["path"].as_str(), Some(home.join("VaultCodex").to_string_lossy().as_ref()));
    assert_eq!(got["source"].as_str(), Some("own"));
    assert_eq!(got["source_label"].as_str(), Some("Catbot made this"));

    // Website Origin gets 403 on both GET and POST (Home Door).
    let evil_get = client
        .get(format!("{base}/rpc/v1/settings/codex"))
        .header("Host", &host_hdr)
        .header("Origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(evil_get.status(), StatusCode::FORBIDDEN);

    let evil_post = client
        .post(format!("{base}/rpc/v1/settings/codex"))
        .header("Host", &host_hdr)
        .header("Origin", "https://evil.example")
        .json(&json!({ "path": tmp.path().to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(evil_post.status(), StatusCode::FORBIDDEN);

    // Switch to a different Codex folder; verify next turn uses it immediately without restart.
    let alt = tmp.path().join("alt_codex");
    std::fs::create_dir_all(&alt).unwrap();
    std::fs::write(alt.join("UniqueAlt.md"), "---\ntype: note\nsummary: Switched vault\ncreated: 2026-12-28\n---\n# Alt\n").unwrap();

    let post_resp = client
        .post(format!("{base}/rpc/v1/settings/codex"))
        .json(&json!({ "path": alt.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(post_resp.status(), StatusCode::OK);
    let saved: Value = post_resp.json().await.unwrap();
    assert_eq!(saved["source"].as_str(), Some("saved"));

    let mut bot = host.chat_hub.get_bot("moxie").unwrap();
    bot.codex_access = true;
    let prompt = host.bot_access.told(&bot, true);
    assert!(prompt.contains("UniqueAlt.md"), "next turn prompt must reflect new Codex: {prompt}");
    assert!(home.join("VaultCodex/00 Home.md").is_file(), "old Codex must not be moved or deleted");
    assert!(!alt.join("00 Home.md").exists(), "must not write starter files into user-chosen Codex");

    // Change persists across restart.
    host.shutdown().unwrap();
    let rebooted = AssembledHost::boot(isolated_config(home, mem), false, Some(vec![])).unwrap();
    assert_eq!(rebooted.codex_status().path, Some(alt.canonicalize().unwrap()));
    assert_eq!(rebooted.codex_status().source, CodexSource::Saved);
    rebooted.shutdown().unwrap();
}

/// Section 7 row 13 (`REQ-CXS-016`): starter Codex made -> no message, no Inbox item.
#[tokio::test]
async fn making_starter_codex_posts_no_inbox_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let host = AssembledHost::boot(
        isolated_config(tmp.path().join("data"), tmp.path().join("memory")),
        false,
        Some(vec![]),
    )
    .unwrap();
    assert_eq!(host.codex_status().source, CodexSource::Own);
    assert!(host.team.inbox.as_ref().unwrap().list(50).is_empty());
    host.shutdown().unwrap();
}

/// Section 7 row 14 (§5.1 brick substitution): stub `codex-starter` returning `None` -> Catbot boots without Codex.
#[tokio::test]
async fn stub_codex_starter_brick_boots_without_codex() {
    struct NoneStarter;
    impl CodexStarterPort for NoneStarter {
        fn resolve(&self, _inputs: &ResolveInputs) -> CodexChoice {
            CodexChoice {
                path: None,
                source: CodexSource::None,
                missing_saved: None,
            }
        }
        fn prepare(&self, _dir: &Path) -> std::io::Result<Report> {
            Ok(Report::default())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let cfg = isolated_config(home.clone(), tmp.path().join("memory"));
    let host = AssembledHost::boot_with_codex_starter(
        cfg,
        true,
        Some(vec![]),
        Some(Arc::new(NoneStarter)),
    )
    .unwrap();

    assert_eq!(host.codex_status().path, None);
    assert!(!home.join("VaultCodex").exists());
    let (base, _) = serve(host.clone()).await;
    let vaults: Value = http().get(format!("{base}/rpc/v1/notes/vaults")).send().await.unwrap().json().await.unwrap();
    let banks: Vec<&str> = vaults["vaults"].as_array().unwrap().iter().filter_map(|v| v["bank"].as_str()).collect();
    assert_eq!(banks, vec!["catbot-memory"]);
    host.shutdown().unwrap();
}

/// Section 7 row 18 (`REQ-MDB-010`): `[[Codex/00 Home]]` in the memory vault opens the Codex note over HTTP.
#[cfg(unix)]
#[tokio::test]
async fn memory_vault_codex_link_opens_codex_note() {
    let tmp = tempfile::tempdir().unwrap();
    let host = AssembledHost::boot(
        isolated_config(tmp.path().join("data"), tmp.path().join("memory")),
        false,
        Some(vec![]),
    )
    .unwrap();
    let (base, _) = serve(host.clone()).await;

    let resp = http()
        .get(format!("{base}/rpc/v1/notes/note?bank=catbot-memory&path=Codex/00%20Home.md"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["bank"].as_str(), Some("codex"));
    assert_eq!(body["path"].as_str(), Some("00 Home.md"));
    assert!(body["text"].as_str().unwrap().contains("# Codex Home"));
    host.shutdown().unwrap();
}

/// Section 7 row 20 (`REQ-MDB-011`, `019`): `../`, absolute path, and escaping link refused; `.png` served; `.db` refused.
#[tokio::test]
async fn notes_routes_refuse_escapes_and_non_images_and_serve_png() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let host = AssembledHost::boot(isolated_config(home.clone(), tmp.path().join("memory")), false, Some(vec![])).unwrap();
    let codex = home.join("VaultCodex");

    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-data";
    std::fs::write(codex.join("diagram.png"), png_bytes).unwrap();
    std::fs::write(codex.join("secret.db"), b"SQLite format 3\0").unwrap();
    let outside = tmp.path().join("outside.md");
    std::fs::write(&outside, "# Outside\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, codex.join("escape.md")).unwrap();

    let (base, _) = serve(host.clone()).await;
    let client = http();

    for bad in [
        format!("{base}/rpc/v1/notes/note?bank=codex&path=../outside.md"),
        format!("{base}/rpc/v1/notes/note?bank=codex&path=/etc/passwd"),
        format!("{base}/rpc/v1/notes/file?bank=codex&path=secret.db"),
        format!("{base}/rpc/v1/notes/file?bank=codex&path=../catbot_v2.db"),
    ] {
        let status = client.get(&bad).send().await.unwrap().status();
        assert_eq!(status, StatusCode::FORBIDDEN, "expected 403 for {bad}");
    }
    #[cfg(unix)]
    {
        let status = client
            .get(format!("{base}/rpc/v1/notes/note?bank=codex&path=escape.md"))
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    let ok_png = client
        .get(format!("{base}/rpc/v1/notes/file?bank=codex&path=diagram.png"))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_png.status(), StatusCode::OK);
    assert_eq!(ok_png.headers().get("content-type").unwrap(), "image/png");
    assert_eq!(ok_png.bytes().await.unwrap().as_ref(), png_bytes);

    host.shutdown().unwrap();
}

/// Section 7 row 21 (`REQ-MDB-020`): a request from a website to each `/rpc/v1/notes/*` route gets 403.
#[tokio::test]
async fn notes_routes_refuse_website_origin_with_403() {
    let tmp = tempfile::tempdir().unwrap();
    let host = AssembledHost::boot(
        isolated_config(tmp.path().join("data"), tmp.path().join("memory")),
        true,
        Some(vec![]),
    )
    .unwrap();
    let (base, host_hdr) = serve(host.clone()).await;
    let client = http();

    for (method, path) in [
        ("GET", "/rpc/v1/notes/vaults"),
        ("GET", "/rpc/v1/notes/tree?bank=codex"),
        ("GET", "/rpc/v1/notes/note?bank=codex&path=00%20Home.md"),
        ("GET", "/rpc/v1/notes/file?bank=codex&path=pic.png"),
        ("POST", "/rpc/v1/notes/open-folder"),
    ] {
        let req = client
            .request(method.parse().unwrap(), format!("{base}{path}"))
            .header("Host", &host_hdr)
            .header("Origin", "https://evil.example");
        let resp = if method == "POST" {
            req.json(&json!({ "bank": "codex" })).send().await.unwrap()
        } else {
            req.send().await.unwrap()
        };
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for website request to {method} {path}"
        );
    }

    host.shutdown().unwrap();
}

/// M1 regression at server boot: linked root, linked subfolder, pre-existing unowned folder, and
/// saved Own with mismatched path are never seeded.
#[cfg(unix)]
#[tokio::test]
async fn m1_boot_never_seeds_symlinked_or_unowned_starter_folder() {
    let tmp = tempfile::tempdir().unwrap();

    // 1. Linked root <data>/VaultCodex -> victim vault: 0 files written to victim, 1 Inbox notice.
    let victim = tmp.path().join("victim_vault");
    std::fs::create_dir_all(&victim).unwrap();
    let home1 = tmp.path().join("home1");
    std::fs::create_dir_all(&home1).unwrap();
    std::os::unix::fs::symlink(&victim, home1.join("VaultCodex")).unwrap();
    let h1 = AssembledHost::boot(isolated_config(home1, tmp.path().join("mem1")), false, Some(vec![])).unwrap();
    assert_eq!(h1.codex_status().path, None);
    assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 0, "must write nothing into symlinked victim");
    assert_eq!(h1.team.inbox.as_ref().unwrap().list(50).len(), 1);
    h1.shutdown().unwrap();

    // 2. Ordinary pre-existing <data>/VaultCodex without ownership marker is never seeded.
    let home2 = tmp.path().join("home2");
    let unowned = home2.join("VaultCodex");
    std::fs::create_dir_all(&unowned).unwrap();
    std::fs::write(unowned.join("Existing.md"), "# User file\n").unwrap();
    let h2 = AssembledHost::boot(isolated_config(home2, tmp.path().join("mem2")), false, Some(vec![])).unwrap();
    assert!(!unowned.join("00 Home.md").exists(), "pre-existing unowned folder must not be seeded");
    h2.shutdown().unwrap();

    // 3. Saved `Own` in DB pointing to another folder does not seed that folder.
    let home3 = tmp.path().join("home3");
    let other = tmp.path().join("other_vault");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("Keep.md"), "# Keep\n").unwrap();
    let h3_init = AssembledHost::boot(isolated_config(home3.clone(), tmp.path().join("mem3")), false, Some(vec![])).unwrap();
    {
        let mut ledger = h3_init.ledger.lock().unwrap();
        ledger.set_setting("codex.path", &other.to_string_lossy()).unwrap();
        ledger.set_setting("codex.source", "own").unwrap();
    }
    h3_init.shutdown().unwrap();
    let h3 = AssembledHost::boot(isolated_config(home3, tmp.path().join("mem3")), false, Some(vec![])).unwrap();
    assert_eq!(h3.codex_status().source, CodexSource::Saved);
    assert!(!other.join("00 Home.md").exists(), "mismatched saved Own must never seed target");
    h3.shutdown().unwrap();
}

/// M2 regression over HTTP: rogue `Codex` symlink inside starter vault and `.png` symlink to `.db` both get 403.
#[cfg(unix)]
#[tokio::test]
async fn m2_rogue_codex_symlink_and_disguised_png_refused_over_http() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let host = AssembledHost::boot(isolated_config(home.clone(), tmp.path().join("memory")), false, Some(vec![])).unwrap();
    let codex = home.join("VaultCodex");

    let outside = tmp.path().join("outside_dir");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("Secret.md"), "# Secret\n").unwrap();
    std::os::unix::fs::symlink(&outside, codex.join("Codex")).unwrap();

    std::fs::write(codex.join("private.db"), b"SQLite format 3\0").unwrap();
    std::os::unix::fs::symlink(codex.join("private.db"), codex.join("fake.png")).unwrap();

    let (base, _) = serve(host.clone()).await;
    let client = http();

    assert_eq!(
        client.get(format!("{base}/rpc/v1/notes/note?bank=codex&path=Codex/Secret.md")).send().await.unwrap().status(),
        StatusCode::FORBIDDEN,
        "rogue Codex symlink inside codex bank must be refused"
    );
    assert_eq!(
        client.get(format!("{base}/rpc/v1/notes/file?bank=codex&path=fake.png")).send().await.unwrap().status(),
        StatusCode::FORBIDDEN,
        ".png symlink to .db must be refused"
    );
    host.shutdown().unwrap();
}

/// M3 regression: Settings, saved choice, and CATBOT_CODEX reject unsafe roots (data dir, bot
/// workspaces, /, home dir, credential dirs), preventing cross-bot workspace reads.
#[tokio::test]
async fn m3_unsafe_codex_roots_rejected_and_other_bot_workspace_protected() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let mem = tmp.path().join("memory");
    let fake_user_home = tmp.path().join("fake_user");
    let ssh_dir = fake_user_home.join(".ssh");
    let macos_keychains = fake_user_home.join("Library/Keychains");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    std::fs::create_dir_all(&macos_keychains).unwrap();

    let host = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    let palette_ws = home.join("bots/palette");
    std::fs::create_dir_all(&palette_ws).unwrap();
    std::fs::write(palette_ws.join("secret.md"), "palette private note").unwrap();

    for bad in [
        PathBuf::from("/"),
        fake_user_home.clone(),
        ssh_dir.clone(),
        macos_keychains.clone(),
        home.clone(),
        home.join("bots"),
        palette_ws.clone(),
        mem.clone(),
        tmp.path().join("does-not-exist"),
    ] {
        assert!(
            validate_codex_root(&bad, &home, Some(&mem), Some(&fake_user_home), true).is_err(),
            "validate_codex_root must reject {}",
            bad.display()
        );
    }

    let (base, _) = serve(host.clone()).await;
    let client = http();
    for bad in [&home, &home.join("bots"), &palette_ws] {
        let resp = client
            .post(format!("{base}/rpc/v1/settings/codex"))
            .json(&json!({ "path": bad.to_string_lossy() }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "must reject {}", bad.display());
    }

    let mut moxie = host.chat_hub.get_bot("moxie").unwrap();
    moxie.codex_access = true;
    moxie.approval_mode = "bypassPermissions".into();
    host.chat_hub.upsert_bot(moxie).unwrap();
    let ws_moxie = home.join("bots/moxie");
    std::fs::create_dir_all(&ws_moxie).unwrap();
    let ctx = ToolContext {
        bot_id: "moxie".into(),
        thread_id: None,
        turn_id: Uuid::new_v4(),
        approval_mode: "bypassPermissions".into(),
        workspace_dir: ws_moxie,
    };
    let read = host
        .tool_shelf
        .call(&ctx, "read_file", &json!({ "path": palette_ws.join("secret.md") }))
        .await;
    assert!(!read.ok, "moxie must not read palette's workspace note: {read:?}");
    host.shutdown().unwrap();

    // CATBOT_CODEX pointing at data dir is also rejected at boot.
    let home_env = tmp.path().join("data_env");
    std::fs::create_dir_all(&home_env).unwrap();
    let mut cfg_env = isolated_config(home_env.clone(), tmp.path().join("mem_env"));
    cfg_env.codex_env = Some(home_env.to_string_lossy().into_owned());
    let h_env = AssembledHost::boot(cfg_env, false, Some(vec![])).unwrap();
    assert_eq!(h_env.codex_status().path, None);
    assert_eq!(h_env.team.inbox.as_ref().unwrap().list(50).len(), 1);
    h_env.shutdown().unwrap();
}

/// M4 regression: `CATBOT_CODEX=off` clears stale managed link; real `Codex` dir blocks switch without
/// mutating state; a running turn keeps its Folders snapshot while the next turn uses the new Codex.
#[cfg(unix)]
#[tokio::test]
async fn m4_off_clears_link_failed_relink_rolls_back_and_running_vs_next_turn_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("data");
    let mem = tmp.path().join("memory");

    let h1 = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    assert!(mem.join("Codex").symlink_metadata().unwrap().file_type().is_symlink());

    // Capture a running turn's Folders snapshot BEFORE switching Codex.
    let mut moxie = h1.chat_hub.get_bot("moxie").unwrap();
    moxie.codex_access = true;
    let ctx = ToolContext {
        bot_id: "moxie".into(),
        thread_id: None,
        turn_id: Uuid::new_v4(),
        approval_mode: "default".into(),
        workspace_dir: home.join("bots/moxie"),
    };
    let running_turn_folders = h1.bot_access.folders_of(&moxie, &ctx);

    let alt = tmp.path().join("alt_codex");
    std::fs::create_dir_all(&alt).unwrap();
    std::fs::write(alt.join("Switched.md"), "# Switched\n").unwrap();
    h1.set_codex_folder(alt.clone()).unwrap();

    // Running turn keeps old Codex root; next turn gets new Codex root.
    assert!(running_turn_folders.roots.contains(&home.join("VaultCodex")));
    assert!(!running_turn_folders.roots.contains(&alt.canonicalize().unwrap()));
    let next_turn_folders = h1.bot_access.folders_of(&moxie, &ctx);
    assert!(next_turn_folders.roots.contains(&alt.canonicalize().unwrap()));
    assert!(!next_turn_folders.roots.contains(&home.join("VaultCodex")));
    h1.shutdown().unwrap();

    // Boot with CATBOT_CODEX=off removes the managed symlink.
    let mut cfg_off = isolated_config(home.clone(), mem.clone());
    cfg_off.codex_env = Some("off".into());
    let h_off = AssembledHost::boot(cfg_off, false, Some(vec![])).unwrap();
    assert!(mem.join("Codex").symlink_metadata().is_err(), "managed Codex symlink must be cleared when off");
    h_off.shutdown().unwrap();

    // Replace mem/Codex with a real directory -> switch fails and leaves previous state intact.
    let h_real = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    let prev = h_real.codex_status();
    let _ = std::fs::remove_file(mem.join("Codex"));
    std::fs::create_dir_all(mem.join("Codex")).unwrap();
    std::fs::write(mem.join("Codex/UserReal.md"), "keep").unwrap();
    let alt2 = tmp.path().join("alt_codex_2");
    std::fs::create_dir_all(&alt2).unwrap();
    assert!(h_real.set_codex_folder(alt2).is_err(), "real Codex dir must block relink");
    assert_eq!(h_real.codex_status().path, prev.path, "previous state must stay intact on failure");
    assert!(mem.join("Codex/UserReal.md").is_file(), "real Codex dir must never be deleted");
    h_real.shutdown().unwrap();
}

/// M6 regression: `HostConfig::isolated_for_test` never discovers real `$HOME/VaultCodex` or `$HOME/CatbotMemory`.
#[tokio::test]
async fn m6_isolated_test_config_never_uses_real_home() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::isolated_for_test(tmp.path());
    assert_eq!(cfg.codex_vault, None);
    assert_eq!(cfg.codex_env, None);
    assert!(cfg.home_dir.starts_with(tmp.path()));
    assert!(cfg.memory_vault.as_ref().unwrap().starts_with(tmp.path()));
    let host = AssembledHost::boot(cfg, true, Some(vec![])).unwrap();
    assert!(host.codex_status().path.unwrap().starts_with(tmp.path()));
    host.shutdown().unwrap();
}

/// S3 regression: Remote Door `/rpc/v1/notes/vaults` omits absolute local filesystem paths.
#[tokio::test]
async fn s3_remote_door_notes_vaults_omits_absolute_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let host = AssembledHost::boot(HostConfig::isolated_for_test(tmp.path()), true, Some(vec![])).unwrap();
    let remote_app = build_remote_router(host.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, remote_app).await });

    let code = host.remote_door.create_pairing_code().unwrap();
    let client = http();
    let paired: Value = client
        .post(format!("{base}/rpc/v1/devices/pair"))
        .json(&json!({ "code": code.code, "name": "Phone" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = paired["key"].as_str().unwrap();

    let vaults: Value = client
        .get(format!("{base}/rpc/v1/notes/vaults"))
        .bearer_auth(key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let list = vaults["vaults"].as_array().unwrap();
    assert!(!list.is_empty());
    for v in list {
        assert!(v.get("path").is_none(), "Remote Door must not expose local path: {v}");
        assert!(v["bank"].is_string() && v["name"].is_string());
    }
    host.shutdown().unwrap();
}

/// S2 regression: initial Codex choice is persisted only after successful boot,
/// and aborted boot writes no premature Codex settings to the ledger.
#[tokio::test]
async fn s2_codex_choice_persisted_after_boot_and_aborted_boot_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let mut bad = HostConfig::isolated_for_test(tmp.path());
    bad.listen_addr = "0.0.0.0:8798".parse().unwrap();
    assert!(AssembledHost::boot(bad.clone(), false, Some(vec![])).is_err());
    assert!(
        !bad.db_path().exists(),
        "aborted boot must not create or persist premature codex settings"
    );

    let ok_cfg = HostConfig::isolated_for_test(tmp.path());
    let host = AssembledHost::boot(ok_cfg.clone(), false, Some(vec![])).unwrap();
    let (saved_path, saved_src) = {
        let ledger = host.ledger.lock().unwrap();
        (
            ledger.get_setting("codex.path").unwrap(),
            ledger.get_setting("codex.source").unwrap(),
        )
    };
    assert_eq!(saved_path, Some(ok_cfg.home_dir.join("VaultCodex").to_string_lossy().to_string()));
    assert_eq!(saved_src.as_deref(), Some("own"));
    host.shutdown().unwrap();
}

/// M2 + M3 Round-2 regression: replacing the registered starter Codex root at runtime with a
/// symlink to another bot's workspace must be refused by the browser, bot folder access, and
/// memory index, and report Codex unavailable (never serving or exposing the workspace).
#[cfg(unix)]
#[tokio::test]
async fn m2_m3_r2_swapping_registered_starter_root_with_bot_workspace_symlink_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let mem = tmp.path().join("memory");
    let host = AssembledHost::boot(isolated_config(home.clone(), mem), true, Some(vec![])).unwrap();
    let app = build_router(host.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let client = http();

    // Create another bot's private workspace with a secret note.
    let other_ws = home.join("bots/other-bot");
    std::fs::create_dir_all(&other_ws).unwrap();
    std::fs::write(other_ws.join("Secret.md"), "# Other Bot Private Secret\n").unwrap();

    // Replace the registered starter folder `<home>/VaultCodex` with a symlink to `other_ws`.
    let starter = home.join("VaultCodex");
    std::fs::remove_dir_all(&starter).unwrap();
    std::os::unix::fs::symlink(&other_ws, &starter).unwrap();

    // 1. Browser must NOT serve `Secret.md` through the swapped Codex root.
    let resp = client
        .get(format!("{base}/rpc/v1/notes/note?bank=codex&path=Secret.md"))
        .send()
        .await
        .unwrap();
    assert!(
        resp.status() == reqwest::StatusCode::FORBIDDEN || resp.status() == reqwest::StatusCode::NOT_FOUND,
        "browser must refuse swapped Codex root, got {}",
        resp.status()
    );

    // 2. Bot folder resolver must NOT hand out the swapped root or other_ws to Moxie.
    let moxie = host.chat_hub.get_bot("moxie").unwrap();
    let ctx = turn_port::ToolContext {
        bot_id: moxie.bot_id.clone(),
        turn_id: uuid::Uuid::new_v4(),
        thread_id: None,
        workspace_dir: home.join("bots/moxie"),
        approval_mode: "default".into(),
    };
    let folders = host.bot_access.folders_of(&moxie, &ctx);
    assert!(
        !folders.roots.iter().any(|r| r == &starter || r.canonicalize().ok() == other_ws.canonicalize().ok()),
        "bot_access must not grant swapped Codex root: {:?}",
        folders.roots
    );
    let eng_folders = host.bot_access.engine_folders(&moxie, &ctx);
    assert!(
        !eng_folders.writable.iter().any(|r| r == &starter || r.canonicalize().ok() == other_ws.canonicalize().ok()),
        "engine_folders must not grant swapped Codex root: {:?}",
        eng_folders.writable
    );

    // 3. Memory index must refuse scanning the swapped Codex root.
    assert!(
        host.memory_index.refresh(memory_index::CODEX_BANK, &starter).is_err(),
        "memory_index.refresh must refuse swapped Codex root"
    );

    // 4. Status must report Codex unavailable, never the swapped target.
    let status = host.codex_status();
    assert_eq!(status.source, codex_starter::CodexSource::None);
    assert_eq!(status.path, None);

    host.shutdown().unwrap();
}

/// M4(b), M4(c), M4(d), and real server rollback Round-2 regression.
#[cfg(unix)]
#[tokio::test]
async fn m4_r2_user_symlink_preserved_reselecting_starter_keeps_own_and_rollback_verified() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let mem = tmp.path().join("memory");
    let alt = tmp.path().join("alt_codex");
    std::fs::create_dir_all(&alt).unwrap();
    std::fs::write(alt.join("AltNote.md"), "# Alt Note\n").unwrap();

    // 1. M4(c): switch away to `alt`, then reselect owned starter `<home>/VaultCodex` -> source MUST stay `Own`
    // and deleting `<home>/VaultCodex` + rebooting recreates starter files.
    let h1 = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    let starter = home.join("VaultCodex");
    h1.set_codex_folder(alt.clone()).unwrap();
    assert_eq!(h1.codex_status().source, codex_starter::CodexSource::Saved);

    let reselected = h1.set_codex_folder(starter.clone()).unwrap();
    assert_eq!(
        reselected.source,
        codex_starter::CodexSource::Own,
        "reselecting Catbot's verified starter folder must preserve CodexSource::Own"
    );
    h1.shutdown().unwrap();

    std::fs::remove_dir_all(&starter).unwrap();
    let h2 = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    assert_eq!(h2.codex_status().source, codex_starter::CodexSource::Own);
    assert!(starter.join("00 Home.md").is_file(), "reselected starter must recreate after deletion");

    // 2. M4(d): test the REAL WorkspaceToolProvider path on a single turn_id across a Codex switch.
    let moxie_ws = home.join("bots/moxie");
    std::fs::create_dir_all(&moxie_ws).unwrap();
    let turn_ctx = turn_port::ToolContext {
        bot_id: "moxie".into(),
        turn_id: uuid::Uuid::new_v4(),
        thread_id: None,
        workspace_dir: moxie_ws,
        approval_mode: "default".into(),
    };
    let read_starter = h2
        .tool_shelf
        .call(&turn_ctx, "read_file", &json!({ "path": starter.join("00 Home.md").to_string_lossy() }))
        .await;
    assert!(read_starter.ok, "starter note readable before switch: {}", read_starter.text);
    let read_alt_before = h2
        .tool_shelf
        .call(&turn_ctx, "read_file", &json!({ "path": alt.join("AltNote.md").to_string_lossy() }))
        .await;
    assert!(!read_alt_before.ok, "alt note must NOT be readable before switch");

    h2.set_codex_folder(alt.clone()).unwrap();
    let read_alt_after = h2
        .tool_shelf
        .call(&turn_ctx, "read_file", &json!({ "path": alt.join("AltNote.md").to_string_lossy() }))
        .await;
    assert!(read_alt_after.ok, "WorkspaceToolProvider resolves per call so alt note is readable: {}", read_alt_after.text);
    let read_starter_after = h2
        .tool_shelf
        .call(&turn_ctx, "read_file", &json!({ "path": starter.join("00 Home.md").to_string_lossy() }))
        .await;
    assert!(!read_starter_after.ok, "old Codex is no longer readable on subsequent tool calls after switch");

    // 3. M4 real server rollback: inject a SQLite trigger that aborts persisting `codex.path`,
    // forcing rollback of BOTH the memory vault link AND memory_index bank registration!
    let alt2 = tmp.path().join("alt_codex_2");
    std::fs::create_dir_all(&alt2).unwrap();
    std::fs::write(alt2.join("Alt2.md"), "# Alt 2\n").unwrap();
    {
        let guard = h2.ledger.lock().unwrap();
        guard
            .connection()
            .execute_batch(
                "CREATE TEMP TRIGGER fail_codex_save
                 BEFORE UPDATE ON ledger_settings
                 WHEN NEW.key = 'codex.path'
                 BEGIN SELECT RAISE(ABORT, 'simulated ledger failure'); END;",
            )
            .unwrap();
    }
    assert!(h2.set_codex_folder(alt2.clone()).is_err(), "DB trigger must fail switch");
    assert_eq!(
        mem.join("Codex").canonicalize().unwrap(),
        alt.canonicalize().unwrap(),
        "rollback must restore mem/Codex link to previous Codex"
    );
    assert_eq!(
        h2.memory_index.bank_root(memory_index::CODEX_BANK).unwrap().unwrap().canonicalize().unwrap(),
        alt.canonicalize().unwrap(),
        "rollback must restore memory_index CODEX_BANK to previous Codex"
    );
    // Round-3 Item 5: rollback must also restore search index rows so the old note is still searchable!
    let hits_after_rb = h2
        .memory_index
        .search(&h2.memory_access("moxie"), "Alt Note", 5)
        .unwrap();
    assert!(
        hits_after_rb.iter().any(|h| h.bank_id == memory_index::CODEX_BANK && h.rel_path == "AltNote.md"),
        "rollback must refresh restored Codex bank so old notes remain searchable: {hits_after_rb:?}"
    );
    assert_eq!(h2.codex_status().path, Some(alt.canonicalize().unwrap()));
    h2.shutdown().unwrap();

    // 4. M4(b): an unrelated user symlink named `Codex` pointing somewhere Catbot never registered
    // must NOT be removed on `off` or overwritten by `set_codex_folder`.
    let user_other = tmp.path().join("user_custom_vault");
    std::fs::create_dir_all(&user_other).unwrap();
    std::fs::write(user_other.join("Mine.md"), "# Mine\n").unwrap();
    std::fs::remove_file(mem.join("Codex")).unwrap();
    std::os::unix::fs::symlink(&user_other, mem.join("Codex")).unwrap();

    let mut cfg_off = isolated_config(home.clone(), mem.clone());
    cfg_off.codex_env = Some("off".into());
    let h_off = AssembledHost::boot(cfg_off, false, Some(vec![])).unwrap();
    assert_eq!(
        mem.join("Codex").canonicalize().unwrap(),
        user_other.canonicalize().unwrap(),
        "CATBOT_CODEX=off must NOT remove a user-created Codex symlink Catbot did not manage"
    );
    h_off.shutdown().unwrap();
}

/// S3 Round-2 regression: Remote Door `/stream/v1/events` must omit absolute local Codex path
/// on `codex.changed` events while still notifying paired devices.
#[tokio::test]
async fn s3_r2_remote_door_sse_omits_codex_path() {
    let tmp = tempfile::tempdir().unwrap();
    let host = AssembledHost::boot(HostConfig::isolated_for_test(tmp.path()), true, Some(vec![])).unwrap();
    let remote_app = build_remote_router(host.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, remote_app).await });

    let code = host.remote_door.create_pairing_code().unwrap();
    let client = http();
    let paired: Value = client
        .post(format!("{base}/rpc/v1/devices/pair"))
        .json(&json!({ "code": code.code, "name": "Phone" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = paired["key"].as_str().unwrap().to_string();

    let alt = tmp.path().join("switched_codex_secret_dir");
    std::fs::create_dir_all(&alt).unwrap();

    let mut resp = client
        .get(format!("{base}/stream/v1/events?k={key}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    let host_clone = host.clone();
    let alt_clone = alt.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        host_clone.set_codex_folder(alt_clone).unwrap();
    });

    let mut collected = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(Some(chunk))) =
            tokio::time::timeout(std::time::Duration::from_millis(400), resp.chunk()).await
        {
            collected.push_str(&String::from_utf8_lossy(&chunk));
            if collected.contains("codex.changed") && collected.contains("data:") {
                break;
            }
        }
    }
    assert!(collected.contains("codex.changed"), "expected codex.changed SSE event, got: {collected}");
    let data_line = collected
        .lines()
        .find(|l| l.starts_with("data:") && l.contains("codex.changed"))
        .expect("missing data line for codex.changed");
    let ev: Value = serde_json::from_str(data_line.trim_start_matches("data:").trim()).unwrap();
    assert!(
        ev["payload"].get("path").is_none(),
        "Remote Door SSE must omit payload.path, got: {ev}"
    );
    assert!(
        !data_line.contains("switched_codex_secret_dir"),
        "Remote Door SSE must not leak local directory path: {data_line}"
    );
    host.shutdown().unwrap();
}

/// S5 Round-2 regression: `/rpc/v1/memory/search?banks=codex,catbot-memory` filters on the server
/// BEFORE applying `limit`, so project-bank hits cannot crowd out vault hits.
#[tokio::test]
async fn s5_r2_memory_search_filters_banks_before_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let host = AssembledHost::boot(HostConfig::isolated_for_test(tmp.path()), true, Some(vec![])).unwrap();
    let app = build_router(host.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let client = http();

    // Put 1 matching note in Codex and 6 matching notes in a project bank.
    let codex_dir = host.codex_status().path.unwrap();
    std::fs::write(codex_dir.join("VaultNeedle.md"), "# Vault Needle\n\nneedle_token_s5\n").unwrap();
    host.memory_index.refresh(memory_index::CODEX_BANK, &codex_dir).unwrap();

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    for i in 0..6 {
        std::fs::write(
            proj_dir.join(format!("P{i}.md")),
            format!("# Project {i}\n\nneedle_token_s5 needle_token_s5 needle_token_s5\n"),
        )
        .unwrap();
    }
    host.memory_index
        .register_bank("project:testproj", &memory_index::BankScope::GlobalReadOnly, &proj_dir)
        .unwrap();
    host.memory_index.refresh("project:testproj", &proj_dir).unwrap();

    // With limit=3 and banks=codex,catbot-memory, the Codex note MUST appear (not crowded out by project hits).
    let res: Value = client
        .get(format!(
            "{base}/rpc/v1/memory/search?bot_id=moxie&q=needle_token_s5&limit=3&banks=codex,catbot-memory"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hits = res["hits"].as_array().unwrap();
    assert!(
        hits.iter().any(|h| h["bank_id"] == "codex" && h["rel_path"] == "VaultNeedle.md"),
        "S5: Codex hit must not be crowded out by project hits: {hits:?}"
    );
    assert!(
        hits.iter().all(|h| h["bank_id"] == "codex" || h["bank_id"] == "catbot-memory"),
        "S5: filtered search must return only requested banks: {hits:?}"
    );
    host.shutdown().unwrap();
}

/// S2 strengthened regression: when boot fails AFTER SqlLedger opens and Codex resolution runs
/// (before `foundation.boot()` finishes), no premature `codex.path`/`codex.source` is persisted.
#[tokio::test]
async fn s2_r2_aborted_boot_after_codex_resolution_writes_no_codex_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::isolated_for_test(tmp.path());
    std::fs::create_dir_all(&cfg.home_dir).unwrap();
    // Pre-create the DB with a conflicting `chat_sessions` table so `SqlLedger` opens and
    // Codex resolution + starter prepare run, then `SqliteChatHub::new` fails mid-boot BEFORE `foundation.boot()`.
    {
        let ledger = sql_ledger::SqlLedger::open_with_backup_dir(&cfg.db_path(), cfg.backups_dir()).unwrap();
        ledger
            .connection()
            .execute_batch("CREATE TABLE chat_sessions (broken INT);")
            .unwrap();
    }
    assert!(
        AssembledHost::boot(cfg.clone(), false, Some(vec![])).is_err(),
        "boot must fail during mid-boot brick initialization"
    );
    assert!(cfg.db_path().is_file(), "DB must already exist for this test to verify post-open abort");
    let ledger = sql_ledger::SqlLedger::open_with_backup_dir(&cfg.db_path(), cfg.backups_dir()).unwrap();
    assert_eq!(
        ledger.get_setting("codex.path").unwrap(),
        None,
        "S2: failed mid-boot must not persist premature codex.path"
    );
    assert_eq!(
        ledger.get_setting("codex.source").unwrap(),
        None,
        "S2: failed mid-boot must not persist premature codex.source"
    );
}

/// Round-3 Item 2 regression:
/// (a) `.catbot-codex-starter` is hidden from and not writable by bot workspace tools.
/// (b) Even if `.catbot-codex-starter` is damaged externally, a ledger-owned starter Codex
///     continues to serve (never becomes `None`) and does not re-seed into it.
#[tokio::test]
async fn r3_2_starter_marker_hidden_from_bots_and_damaged_marker_keeps_codex_alive() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let mem = tmp.path().join("memory");
    let host = AssembledHost::boot(isolated_config(home.clone(), mem.clone()), false, Some(vec![])).unwrap();
    let starter = home.join("VaultCodex");
    let marker = starter.join(codex_starter::OWNER_MARKER);
    assert!(marker.is_file());

    // Put Moxie in acceptEdits so write_file would succeed if not hidden.
    let mut moxie = host.chat_hub.get_bot("moxie").unwrap();
    moxie.approval_mode = "acceptEdits".into();
    host.chat_hub.upsert_bot(moxie).unwrap();

    let moxie_ws = home.join("bots/moxie");
    std::fs::create_dir_all(&moxie_ws).unwrap();
    let ctx = turn_port::ToolContext {
        bot_id: "moxie".into(),
        turn_id: uuid::Uuid::new_v4(),
        thread_id: None,
        workspace_dir: moxie_ws,
        approval_mode: "acceptEdits".into(),
    };

    // (a) Bot cannot read or overwrite `.catbot-codex-starter`.
    let r = host
        .tool_shelf
        .call(&ctx, "read_file", &json!({ "path": marker.to_string_lossy() }))
        .await;
    assert!(!r.ok, "bot must NOT be able to read starter marker: {}", r.text);
    let w = host
        .tool_shelf
        .call(&ctx, "write_file", &json!({ "path": marker.to_string_lossy(), "content": "corrupted" }))
        .await;
    assert!(!w.ok, "bot must NOT be able to write starter marker: {}", w.text);

    // (b) External damage to `.catbot-codex-starter` must NOT turn a working Codex into `None`.
    std::fs::write(&marker, "externally damaged\n").unwrap();
    let st = host.codex_status();
    assert_eq!(st.source, codex_starter::CodexSource::Own, "damaged marker must not break Codex status");
    assert_eq!(st.path, Some(starter.clone()));

    let app = build_router(host.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let resp = http()
        .get(format!("{base}/rpc/v1/notes/note?bank=codex&path=00%20Home.md"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK, "damaged marker must still allow reading Codex");
    host.shutdown().unwrap();

    // Delete one starter file while marker is damaged, then reboot: must keep serving WITHOUT re-seeding.
    let inbox_note = starter.join("01 Inbox/Inbox.md");
    std::fs::remove_file(&inbox_note).unwrap();
    let host2 = AssembledHost::boot(isolated_config(home.clone(), mem), false, Some(vec![])).unwrap();
    let st2 = host2.codex_status();
    assert_eq!(st2.source, codex_starter::CodexSource::Own);
    assert!(st2.path.is_some());
    assert!(
        !inbox_note.exists(),
        "damaged marker must NOT trigger re-seeding of deleted starter files"
    );
    host2.shutdown().unwrap();
}

/// Round-3 Item 4 regression (M4(b)): a pre-existing user symlink in `<memory>/Codex` pointing to
/// the same target as Catbot's Codex must survive BOTH `CATBOT_CODEX=off` and a Settings switch.
#[cfg(unix)]
#[tokio::test]
async fn r3_4_preexisting_same_target_user_codex_link_survives_off_and_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let mem = tmp.path().join("memory");
    let user_codex = tmp.path().join("user_vault");
    let alt_codex = tmp.path().join("alt_vault");
    std::fs::create_dir_all(&mem).unwrap();
    std::fs::create_dir_all(&user_codex).unwrap();
    std::fs::create_dir_all(&alt_codex).unwrap();
    std::fs::write(user_codex.join("User.md"), "# User\n").unwrap();
    std::fs::write(alt_codex.join("Alt.md"), "# Alt\n").unwrap();

    // User created `mem/Codex -> user_codex` BEFORE Catbot V2 ever ran.
    std::os::unix::fs::symlink(&user_codex, mem.join("Codex")).unwrap();

    let mut cfg = isolated_config(home.clone(), mem.clone());
    cfg.codex_vault = Some(user_codex.clone());
    let h1 = AssembledHost::boot(cfg, false, Some(vec![])).unwrap();
    assert_eq!(h1.codex_status().source, codex_starter::CodexSource::Found);
    assert_eq!(
        mem.join("Codex").canonicalize().unwrap(),
        user_codex.canonicalize().unwrap()
    );

    // Settings switch must NOT overwrite the pre-existing user symlink.
    assert!(
        h1.set_codex_folder(alt_codex).is_err(),
        "switch must refuse to overwrite user-created Codex symlink"
    );
    assert_eq!(
        mem.join("Codex").canonicalize().unwrap(),
        user_codex.canonicalize().unwrap(),
        "pre-existing same-target user link must survive switch attempt"
    );
    h1.shutdown().unwrap();

    // `CATBOT_CODEX=off` must NOT delete the pre-existing same-target user symlink.
    let mut cfg_off = isolated_config(home, mem.clone());
    cfg_off.codex_env = Some("off".into());
    let h_off = AssembledHost::boot(cfg_off, false, Some(vec![])).unwrap();
    assert!(
        mem.join("Codex").symlink_metadata().is_ok(),
        "pre-existing same-target user link must survive CATBOT_CODEX=off"
    );
    assert_eq!(
        mem.join("Codex").canonicalize().unwrap(),
        user_codex.canonicalize().unwrap()
    );
    h_off.shutdown().unwrap();
}

/// Round-3 Item 6 regression (S2): a failed first boot that already created the starter folder
/// (with a verifying marker) followed by a successful retry adopts the starter as `Own` and saves it.
#[tokio::test]
async fn r3_6_failed_first_boot_then_retry_adopts_starter_codex() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = HostConfig::isolated_for_test(tmp.path());
    std::fs::create_dir_all(&cfg.home_dir).unwrap();
    {
        let ledger = sql_ledger::SqlLedger::open_with_backup_dir(&cfg.db_path(), cfg.backups_dir()).unwrap();
        ledger
            .connection()
            .execute_batch("CREATE TABLE chat_sessions (broken INT);")
            .unwrap();
    }
    // First boot fails mid-boot after starter files + marker were created, before settings persisted.
    assert!(AssembledHost::boot(cfg.clone(), false, Some(vec![])).is_err());
    let starter = cfg.home_dir.join("VaultCodex");
    assert!(starter.join("00 Home.md").is_file());
    assert!(codex_starter::is_owned_starter_dir(&starter));

    // Fix the DB issue and retry boot -> must adopt the starter folder as Own and persist ledger id!
    {
        let ledger = sql_ledger::SqlLedger::open_with_backup_dir(&cfg.db_path(), cfg.backups_dir()).unwrap();
        ledger.connection().execute_batch("DROP TABLE chat_sessions;").unwrap();
    }
    let host = AssembledHost::boot(cfg.clone(), false, Some(vec![])).unwrap();
    let st = host.codex_status();
    assert_eq!(st.source, codex_starter::CodexSource::Own, "retry must adopt verified starter as Own");
    assert_eq!(st.path, Some(starter.clone()));
    {
        let guard = host.ledger.lock().unwrap();
        assert_eq!(guard.get_setting("codex.source").unwrap().as_deref(), Some("own"));
        assert_eq!(
            guard.get_setting("codex.starter_id").unwrap(),
            codex_starter::read_owner_marker(&starter)
        );
    }
    host.shutdown().unwrap();
}

/// Round-6 Item 1b caller-propagation regression: `POST /rpc/v1/bots` and `POST /rpc/v1/teams`
/// propagate rename errors when the bot/team note is refused (hard-linked/symlinked/invalid UTF-8)
/// and leave the original file untouched.
#[cfg(unix)]
#[tokio::test]
async fn r6_1b_rename_routes_propagate_error_for_refused_notes_without_data_loss() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let mem = tmp.path().join("memory");
    let host = AssembledHost::boot(isolated_config(home, mem.clone()), false, Some(vec![])).unwrap();
    let app = build_router(host.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let client = http();

    // 1. Bot rename with hard-linked note -> must propagate error and keep note intact.
    let mut moxie = host.chat_hub.get_bot("moxie").unwrap();
    let moxie_note = mem.join("Bots/Moxie.md");
    std::fs::create_dir_all(mem.join("Bots")).unwrap();
    std::fs::write(&moxie_note, "# Moxie\nkeep_moxie_r6\n").unwrap();
    std::fs::hard_link(&moxie_note, mem.join("Bots/MoxieHardCopy.md")).unwrap();

    moxie.name = "MoxieRenamed".into();
    let resp = client
        .post(format!("{base}/rpc/v1/bots"))
        .json(&moxie)
        .send()
        .await
        .unwrap();
    assert!(
        !resp.status().is_success(),
        "POST /rpc/v1/bots must propagate rename_bot error for refused hard-linked note, got {}",
        resp.status()
    );
    assert_eq!(std::fs::read_to_string(&moxie_note).unwrap(), "# Moxie\nkeep_moxie_r6\n");
    assert!(!mem.join("Bots/MoxieRenamed.md").exists());

    // 2. Team rename with symlinked note -> must propagate error and keep note intact.
    let created: Value = client
        .post(format!("{base}/rpc/v1/teams"))
        .json(&json!({ "name": "OldSquad", "instructions": "" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let team_id = created["team"]["team_id"].as_str().unwrap().to_string();
    let team_note_path = mem.join("Departments/OldSquad.md");
    let real_target = mem.join("Departments/OtherReal.md");
    std::fs::write(&real_target, "# OtherReal\nkeep_team_r6\n").unwrap();
    let _ = std::fs::remove_file(&team_note_path);
    std::os::unix::fs::symlink(&real_target, &team_note_path).unwrap();

    let resp_team = client
        .post(format!("{base}/rpc/v1/teams"))
        .json(&json!({ "team_id": team_id, "name": "NewSquad", "instructions": "" }))
        .send()
        .await
        .unwrap();
    assert!(
        !resp_team.status().is_success(),
        "POST /rpc/v1/teams must propagate rename_team_note error for symlinked note, got {}",
        resp_team.status()
    );
    assert!(team_note_path.symlink_metadata().is_ok());
    assert!(!mem.join("Departments/NewSquad.md").exists());
    host.shutdown().unwrap();
}
