//! The file and command tools as a bot meets them.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};
use turn_port::{ApprovalAnswer, ApprovalAsk, ApprovalAskPort, ToolContext, ToolOutput, ToolProviderPort};
use uuid::Uuid;
use workspace_tools::{BotFolders, Folders, WorkspaceToolProvider};

struct Given(Folders);
impl BotFolders for Given {
    fn folders(&self, ctx: &ToolContext) -> Option<Folders> {
        (ctx.bot_id == "b").then(|| self.0.clone())
    }
}

struct Person {
    says: bool,
    asked: Mutex<Vec<(String, String)>>,
}
#[async_trait]
impl ApprovalAskPort for Person {
    async fn ask(&self, ask: ApprovalAsk) -> ApprovalAnswer {
        self.asked.lock().unwrap().push((ask.action_kind, ask.detail));
        if self.says { ApprovalAnswer::AllowOnce } else { ApprovalAnswer::Deny { reason: Some("not now".into()) } }
    }
}

struct Bot {
    tmp: tempfile::TempDir,
    folders: Folders,
}

impl Bot {
    fn new(mode: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let at = |p: &str| tmp.path().join(p);
        for dir in ["bot/deep/er", "bot/locked", "vault/Bots", "elsewhere"] {
            fs::create_dir_all(at(dir)).unwrap();
        }
        fs::write(at("elsewhere/secret.txt"), "beans").unwrap();
        fs::write(at("bot/locked/rules.txt"), "beans").unwrap();
        fs::write(at("bot/deep/er/note.md"), "---\nsummary: Where beans go.\n---\nPlant BEANS here\n").unwrap();
        fs::write(at("vault/Bots/Other.md"), "beans, privately").unwrap();
        fs::write(at("vault/Bots/Me.md"), "beans, mine").unwrap();
        let folders = Folders {
            folder: at("bot"),
            roots: vec![at("bot"), at("vault")],
            read_only: vec![at("bot/locked")],
            hidden: vec![at("vault/Bots/Other.md")],
            each_time: vec![":8798".into()],
            mode: mode.into(),
        };
        Self { tmp, folders }
    }
    fn at(&self, p: &str) -> PathBuf {
        self.tmp.path().join(p)
    }
    async fn call(&self, person: &Arc<Person>, tool: &str, args: Value) -> ToolOutput {
        let provider = WorkspaceToolProvider::new(Arc::new(Given(self.folders.clone())), person.clone());
        let ctx = ToolContext { bot_id: "b".into(), thread_id: None, turn_id: Uuid::new_v4(), approval_mode: "default".into(), workspace_dir: PathBuf::new() };
        provider.call(&ctx, tool, &args).await
    }
}

fn person(says: bool) -> Arc<Person> {
    Arc::new(Person { says, asked: Mutex::default() })
}

#[tokio::test]
async fn a_search_goes_below_the_folder_and_skips_what_is_hidden() {
    let bot = Bot::new("default");
    let me = person(false);
    let out = bot.call(&me, "search_files", json!({ "text": "beans" })).await;
    assert!(out.ok && out.text.contains("note.md (2 lines) — Where beans go.") && out.text.contains("Plant BEANS here"), "{}", out.text);
    let vault = bot.call(&me, "search_files", json!({ "text": "beans", "path": bot.at("vault") })).await;
    assert!(vault.text.contains("Me.md") && !vault.text.contains("Other"), "{}", vault.text);
    assert!(!bot.call(&me, "list_files", json!({ "path": bot.at("vault/Bots") })).await.text.contains("Other"));
    assert!(!bot.call(&me, "read_file", json!({ "path": bot.at("vault/Bots/Other.md") })).await.ok);
    assert!(me.asked.lock().unwrap().is_empty(), "looking never asks");
}

#[cfg(unix)]
#[tokio::test]
async fn no_path_or_link_leads_outside_and_read_only_stays_so_at_full_access() {
    use std::os::unix::fs::symlink;
    let bot = Bot::new("bypassPermissions");
    let me = person(true);
    symlink(bot.at("elsewhere"), bot.at("bot/way-out")).unwrap();
    symlink(bot.at("elsewhere/not-yet"), bot.at("bot/dangling")).unwrap();
    symlink(bot.at("bot/locked"), bot.at("bot/side-door")).unwrap();
    for path in ["../elsewhere/secret.txt", "way-out/secret.txt", "/etc/hostname"] {
        assert!(!bot.call(&me, "read_file", json!({ "path": path })).await.ok, "{path}");
    }
    for path in ["dangling", "way-out/x", "locked/rules.txt", "side-door/rules.txt", "deep/../locked/x"] {
        assert!(!bot.call(&me, "write_file", json!({ "path": path, "content": "x" })).await.ok, "{path}");
    }
    assert!(bot.call(&me, "read_file", json!({ "path": "locked/rules.txt" })).await.ok);
    assert_eq!(fs::read_dir(bot.at("elsewhere")).unwrap().count(), 1);
    // Full access runs commands without asking, unless one names a guarded place.
    assert!(bot.call(&me, "run_command", json!({ "command": "echo hi" })).await.text.contains("hi"));
    assert!(me.asked.lock().unwrap().is_empty());
    bot.call(&me, "run_command", json!({ "command": format!("ls {}", bot.at("bot/locked").display()) })).await;
    // Nor one that names what the bot may not read, or Catbot's own address.
    bot.call(&me, "run_command", json!({ "command": format!("wc {}", bot.at("vault/Bots/Other.md").display()) })).await;
    bot.call(&me, "run_command", json!({ "command": "echo http://127.0.0.1:8798/rpc" })).await;
    let kinds: Vec<String> = me.asked.lock().unwrap().iter().map(|(kind, _)| kind.clone()).collect();
    assert_eq!(kinds, ["command!"; 3]);
}

#[tokio::test]
async fn changes_and_commands_ask_and_a_no_changes_nothing() {
    let bot = Bot::new("default");
    let no = person(false);
    for (tool, args) in [
        ("write_file", json!({ "path": "new.txt", "content": "x" })),
        ("edit_file", json!({ "path": "deep/er/note.md", "old_text": "Plant", "new_text": "Pull" })),
        ("run_command", json!({ "command": "touch made" })),
    ] {
        let out = bot.call(&no, tool, args).await;
        assert!(!out.ok && out.text.contains("not now"), "{}", out.text);
    }
    assert!(!bot.at("bot/new.txt").exists() && !bot.at("bot/made").exists());
    assert_eq!(no.asked.lock().unwrap()[2], ("command:touch".to_string(), "touch made".to_string()));

    let planning = Bot::new("plan");
    let yes = person(true);
    assert!(!planning.call(&yes, "run_command", json!({ "command": "ls" })).await.ok);
    assert!(yes.asked.lock().unwrap().is_empty(), "plan mode doesn't even ask");
}

#[tokio::test]
async fn an_edit_must_match_once_and_a_long_file_is_read_in_parts() {
    let bot = Bot::new("acceptEdits");
    let me = person(false);
    fs::write(bot.at("bot/two.txt"), "a a").unwrap();
    assert!(bot.call(&me, "edit_file", json!({ "path": "two.txt", "old_text": "a", "new_text": "b" })).await.text.contains("2 times"));
    assert!(bot.call(&me, "edit_file", json!({ "path": "two.txt", "old_text": "a a", "new_text": "b" })).await.ok);
    assert_eq!(fs::read_to_string(bot.at("bot/two.txt")).unwrap(), "b");

    let long: String = (1..=400).map(|n| if n == 350 { "## Late part\n".into() } else { format!("line {n}\n") }).collect();
    fs::write(bot.at("bot/long.md"), long).unwrap();
    let start = bot.call(&me, "read_file", json!({ "path": "long.md" })).await.text;
    assert!(start.contains("line 300") && !start.contains("line 301") && start.contains("line 350: ## Late part"), "{start}");
    let part = bot.call(&me, "read_file", json!({ "path": "long.md", "section": "late" })).await.text;
    assert!(part.contains("line 351") && !part.contains("line 349"));
    let lines = bot.call(&me, "read_file", json!({ "path": "long.md", "offset": 10, "limit": 2 })).await.text;
    assert!(lines.contains("line 10\n") && lines.contains("line 11\n") && !lines.contains("line 12"));
    fs::write(bot.at("bot/bin"), [1, 0, 2]).unwrap();
    assert!(!bot.call(&me, "read_file", json!({ "path": "bin" })).await.ok);
    fs::File::create(bot.at("bot/huge")).unwrap().set_len(11 * 1024 * 1024).unwrap();
    assert!(bot.call(&me, "read_file", json!({ "path": "huge" })).await.text.contains("too large"));
}
