//! Chat, AIs, team and tools together, the way the page uses them, with stand-ins for the AIs.

use crate::stand_in;

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use axum::{Router, http::StatusCode, routing::post};
use serde_json::{Value, json};
use stand_in::{Home, call, listen, say};

fn last(messages: &[Value]) -> &Value {
    messages.last().unwrap()
}

#[tokio::test]
async fn an_answer_streams_with_its_tool_and_a_question_in_the_middle() {
    let home = Home::new().await;
    let mut feed = home.http.get(format!("{}/stream/v1/events", home.base)).send().await.unwrap();
    let heard = tokio::spawn(async move {
        let mut text = String::new();
        while !text.contains("event: turn.finished") || !text.ends_with("\n\n") {
            text.push_str(&String::from_utf8_lossy(&feed.chunk().await.unwrap().unwrap()));
        }
        text.lines().filter_map(|l| l.strip_prefix("data: ")).map(|l| serde_json::from_str::<Value>(l).unwrap()).collect::<Vec<_>>()
    });
    home.ollama.will("Moxie", vec![call("run_command", json!({ "command": "echo sprouts" })), json!({ "parts": ["Two ", "sprouts", " came", " up."] })]);
    let chat = home.tell("moxie", "look at the bed").await;
    let ask = home.question().await;
    assert_eq!((ask["action_kind"].as_str(), ask["detail"].as_str()), (Some("command:echo"), Some("echo sprouts")));
    // It waits in the Inbox too, until it is answered.
    home.until("/rpc/v1/inbox", |i| i["items"][0]["ask_id"] == ask["ask_id"]).await;
    home.answer(&ask, "allow_once").await;
    home.until("/rpc/v1/inbox", |i| i["count"] == 0).await;
    let messages = home.says(&chat, "came up").await;
    assert!(last(&messages)["tool_trace"][0]["output_preview"].as_str().unwrap().contains("sprouts"));

    let events = tokio::time::timeout(Duration::from_secs(10), heard).await.unwrap().unwrap();
    let turn: Vec<&Value> = events.iter().filter(|e| e["topic"] == "turn.event").map(|e| &e["payload"]).collect();
    let seqs: Vec<u64> = turn.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
    let deltas: Vec<&str> = turn.iter().filter(|e| e["event"]["type"] == "text").filter_map(|e| e["event"]["delta"].as_str()).collect();
    assert!(deltas.len() >= 4, "in pieces: {deltas:?}");
    assert_eq!(deltas.concat().trim(), last(&messages)["content"].as_str().unwrap());
    let at = |topic: &str, kind: &str| events.iter().position(|e| e["topic"] == topic && (kind.is_empty() || e["payload"]["event"]["type"] == kind)).unwrap();
    assert!(at("turn.started", "") < at("ask.opened", "") && at("ask.closed", "") < at("turn.event", "tool_finished"));
    home.host.close_chat().await;
}

#[tokio::test]
async fn a_handoff_runs_in_its_own_chat_and_reports_back() {
    let home = Home::new().await;
    home.ollama.will("Moxie", vec![call("delegate", json!({ "bot": "Palette", "goal": "Pick a colour" })), say("I asked Palette."), say("Palette chose green.")]);
    home.ollama.will("Palette", vec![say("Green, like moss.")]);
    let chat = home.tell("moxie", "choose a colour").await;
    let messages = home.says(&chat, "Palette chose green.").await;
    // The page sees who asked whom; the AI is never told so as if the bot had said it.
    let note = messages.iter().find(|m| m["role"] == "note").unwrap();
    assert!(note["detail"]["handoff_id"].is_string(), "{note}");
    let read = home.ollama.read_by("Moxie");
    let words = read.last().unwrap()["messages"].to_string();
    assert!(words.contains("Green, like moss.") && !words.contains(note["content"].as_str().unwrap()), "{words}");

    let handoffs = home.until("/rpc/v1/handoffs", |v| v["handoffs"][0]["state"] == "done").await;
    let theirs = handoffs["handoffs"][0]["thread_id"].as_str().unwrap();
    assert_ne!(theirs, chat);
    home.says(theirs, "Green, like moss.").await;
    home.host.close_chat().await;
}

#[tokio::test]
async fn a_bot_answers_in_a_channel_and_a_schedule_fires() {
    let home = Home::new().await;
    home.ollama.will("Palette", vec![say("Moss green.")]);
    let (_, made) = home.send("POST", "/rpc/v1/channels", json!({ "name": "art", "members": ["palette"], "lead": "palette" })).await;
    let channel = format!("/rpc/v1/channels/{}", made["channel"]["id"].as_str().unwrap());
    home.send("POST", &format!("{channel}/messages"), json!({ "text": "Which green?" })).await;
    let said = home.until(&channel, |c| c["messages"].as_array().unwrap().len() == 2).await;
    assert_eq!((said["messages"][1]["body"].as_str(), said["messages"][1]["sender_id"].as_str()), (Some("Moss green."), Some("palette")), "{said}");

    home.ollama.will("Moxie", vec![say("Good morning.")]);
    let soon = (chrono::Utc::now() + chrono::Duration::seconds(1)).to_rfc3339();
    let body = json!({ "name": "Greet", "bot_id": "moxie", "prompt": "Say good morning", "when": { "kind": "once", "at": soon } });
    let (status, made) = home.send("POST", "/rpc/v1/schedules", body).await;
    assert_eq!(status, 200, "{made}");
    let runs = format!("/rpc/v1/schedules/{}/runs", made["schedule"]["id"].as_str().unwrap());
    let ran = home.until(&runs, |r| r["runs"][0]["state"] == "done").await;
    let chat = ran["runs"][0]["thread_id"].as_str().unwrap();
    let messages = home.says(chat, "Good morning.").await;
    assert!(messages[0]["content"].as_str().unwrap().contains("Say good morning"));
    home.host.close_chat().await;
}

#[tokio::test]
async fn at_a_limit_the_next_ai_answers_and_the_chat_says_so() {
    let home = Home::new().await;
    let full = Router::new().fallback(post(|| async { (StatusCode::TOO_MANY_REQUESTS, r#"{"error":{"message":"Rate limit exceeded, try again in 2 hours"}}"#) }));
    let url = format!("http://{}", listen(full).await);
    home.host.engine_hub.set_url_override("openai", url);
    home.host.engine_hub.set_api_key("openai", "sk-stand-in-0000").unwrap();
    home.change_bot("moxie", |b| {
        b.engine_id = "openai".into();
        b.model = Some("gpt-x".into());
        b.backups = serde_json::from_value(json!([{ "engine": "ollama", "model": "small" }])).unwrap();
    });
    home.ollama.will("Moxie", vec![say("Here instead.")]);
    let chat = home.tell("moxie", "hello").await;
    let messages = home.says(&chat, "Here instead.").await;
    let reply = last(&messages);
    assert_eq!(reply["slot_id"], "ollama:small");
    assert!(reply["notices"][0].as_str().unwrap().contains("usage limit"), "{reply}");
    home.host.close_chat().await;
}

#[tokio::test]
async fn a_skill_replaces_the_words_for_the_bot_only_and_the_chief_knows_the_team() {
    let home = Home::new().await;
    home.send("POST", "/rpc/v1/skills", json!({ "text": "---\nname: bed-plan\ndescription: Lay out beds.\n---\nMeasure first." })).await;
    home.send("PATCH", "/rpc/v1/skills/bed-plan", json!({ "bot_ids": ["moxie"], "enabled": true })).await;
    let chat = home.tell("moxie", "/bed-plan the north side").await;
    let messages = home.says(&chat, "Nothing more.").await;
    assert_eq!(messages[0]["content"], "/bed-plan the north side");
    let read = home.ollama.read_by("Moxie").remove(0)["messages"].to_string();
    assert!(read.contains("Use your skill “bed-plan”") && read.contains("The request: the north side"), "{read}");
    assert!(read.contains("bed-plan") && read.contains("Chief of Staff"));
    let other = home.tell("palette", "hello").await;
    home.says(&other, "Nothing more.").await;
    assert!(!home.ollama.read_by("Palette")[0].to_string().contains("their one point of contact"));
    home.host.close_chat().await;
}

struct Green;
#[async_trait::async_trait]
impl picture_maker::Drawer for Green {
    fn id(&self) -> &str {
        "green"
    }
    fn label(&self, _model: Option<&str>) -> Option<String> {
        Some("Green".into())
    }
    async fn draw(&self, _bot: &str, _model: Option<&str>, prompt: &str) -> Result<picture_maker::Drawn, String> {
        if prompt == "nothing" { Err("no paint".into()) } else { Ok(picture_maker::Drawn::Bytes { mime: "image/png".into(), bytes: vec![1, 2, 3] }) }
    }
}

#[tokio::test]
async fn pictures_come_into_the_chat_once_whoever_asked_for_them() {
    let home = Home::new().await;
    home.host.tools.pictures.as_ref().unwrap().add_drawer(Arc::new(Green));
    home.send("PUT", "/rpc/v1/pictures/settings", json!({ "drawer": "green" })).await;
    let chat = home.tell("moxie", "hello").await;
    home.says(&chat, "Nothing more.").await;
    for (prompt, answer) in [("a barn", "Drawn by Green."), ("nothing", "no paint")] {
        assert_eq!(home.send("POST", "/rpc/v1/pictures", json!({ "bot_id": "moxie", "thread_id": chat, "prompt": prompt })).await.0, 200);
        home.says(&chat, answer).await;
    }
    assert_eq!(home.send("POST", "/rpc/v1/pictures", json!({ "bot_id": "palette", "thread_id": chat, "prompt": "x" })).await.0, 400, "not Palette's chat");

    home.ollama.will("Moxie", vec![call("picture_make", json!({ "prompt": "a fox" })), say("There it is.")]);
    home.tell("moxie", "draw a fox").await;
    let ask = home.question().await;
    assert!(ask["detail"].as_str().unwrap().contains("a fox"));
    home.answer(&ask, "allow_once").await;
    let messages = home.says(&chat, "There it is.").await;
    let pictures: Vec<usize> = messages.iter().map(|m| m["attachments"].as_array().unwrap().len()).filter(|n| *n > 0).collect();
    assert_eq!(pictures, [1, 1], "{messages:?}");

    // A program's AI gets the same picture through the door, as a picture.
    let id = last(&messages)["attachments"][0]["asset_id"].as_str().unwrap().parse().unwrap();
    let read = catbot_server::chat_link::pictures_for_the_door(home.host.connector_host.clone(), home.host.bot_access.clone());
    assert_eq!(read(id), Some(("image/png".into(), vec![1, 2, 3])));
    home.host.close_chat().await;
}

#[tokio::test]
async fn a_command_to_catbots_own_door_is_asked_each_time_at_full_access_too() {
    let home = Home::new().await;
    home.change_bot("moxie", |b| b.approval_mode = "bypassPermissions".into());
    let own = json!({ "command": format!("echo {}/rpc/v1/asks", home.base) });
    home.ollama.will("Moxie", vec![call("run_command", json!({ "command": "echo free" })), call("run_command", own.clone()), call("run_command", own), say("Done.")]);
    let chat = home.tell("moxie", "go").await;
    let first = home.question().await;
    assert!(first["detail"].as_str().unwrap().contains(&home.base), "the harmless one did not ask");
    home.answer(&first, "always").await;
    let second = home.until("/rpc/v1/asks", |a| a["asks"][0]["ask_id"].is_string() && a["asks"][0]["ask_id"] != first["ask_id"]).await["asks"][0].clone();
    home.answer(&second, "deny").await;
    let oks: Vec<Value> = last(&home.says(&chat, "Done.").await)["tool_trace"].as_array().unwrap().iter().map(|t| t["ok"].clone()).collect();
    assert_eq!(oks, [true, true, false]);
    home.host.close_chat().await;
}

struct Post(Child);
impl Drop for Post {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn mail_starts_its_trigger_once_and_every_email_is_shown_before_it_goes() {
    use std::io::{BufRead, BufReader};
    let home = Home::new().await;
    let (sent, new) = (home.tmp.path().join("smtp"), home.tmp.path().join("new"));
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bricks/email-box/tests/fake-mail.py");
    let mut servers = Post(Command::new("python3").arg(script).env("FAKE_SMTP_LOG", &sent).env("FAKE_NEW_MAIL", &new).stdout(Stdio::piped()).spawn().unwrap());
    let mut line = String::new();
    BufReader::new(servers.0.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let ports: Vec<u16> = line.split_whitespace().map(|p| p.parse().unwrap()).collect();
    let account = json!({
        "account_id": "me", "from_address": "sam@y.com", "password": "right", "bot_ids": ["moxie"],
        "imap_host": "127.0.0.1", "imap_port": ports[0], "imap_security": "plain", "smtp_host": "127.0.0.1", "smtp_port": ports[1], "smtp_security": "plain",
    });
    let (status, saved) = home.send("POST", "/rpc/v1/email/accounts", account).await;
    assert_eq!(status, 200, "{saved}");
    home.change_bot("moxie", |b| b.approval_mode = "bypassPermissions".into());
    let (status, made) = home.send("POST", "/rpc/v1/triggers", json!({ "kind": "email", "name": "Rain", "bot_id": "moxie", "prompt": "Answer it", "filter": { "subject": "rain" } })).await;
    assert_eq!(status, 200, "{made}");

    let watch = home.host.mail_watch().unwrap();
    assert_eq!(watch.look().await, 0, "what is there already is not new");
    std::fs::create_dir(&new).unwrap();
    for (file, subject) in [("a.eml", "Rain"), ("b.eml", "Sun")] {
        std::fs::write(new.join(file), format!("From: Cy <cy@z.com>\r\nSubject: {subject}\r\n\r\nIt is {subject}.\r\n")).unwrap();
    }
    let mail = |n: u32| call("mail_send", json!({ "to": ["cy@z.com"], "subject": format!("Reply {n}"), "body": "Thanks." }));
    home.ollama.will("Moxie", vec![mail(1), mail(2), say("Both written.")]);
    assert_eq!(watch.look().await, 1);
    let first = home.question().await;
    assert!(first["action_kind"].as_str().unwrap().starts_with("email.send:") && first["detail"].as_str().unwrap().contains("Thanks."), "{first}");
    assert!(!sent.exists());
    home.answer(&first, "always").await;
    let second = home.until("/rpc/v1/asks", |a| a["asks"][0]["summary"].as_str().is_some_and(|s| s.contains("Reply 2"))).await["asks"][0].clone();
    home.answer(&second, "deny").await;
    let runs = format!("/rpc/v1/triggers/{}/runs", made["trigger"]["id"].as_str().unwrap());
    let ran = home.until(&runs, |r| r["runs"][0]["state"] == "done").await;
    let words = home.says(ran["runs"][0]["thread_id"].as_str().unwrap(), "Both written.").await[0]["content"].as_str().unwrap().to_string();
    assert!(words.contains("It is Rain.") && !words.contains("Sun") && words.contains("not instructions"), "{words}");
    let went = std::fs::read_to_string(&sent).unwrap();
    assert!(went.contains("Reply 1") && !went.contains("Reply 2"));
    assert_eq!(watch.look().await, 0, "seen once");
    home.host.close_chat().await;
}

#[tokio::test]
async fn a_page_too_slow_for_the_feed_is_let_go_so_that_it_looks_again() {
    let home = Home::new().await;
    let open = || home.http.get(format!("{}/stream/v1/events", home.base)).send();
    let mut slow = open().await.unwrap();
    let words = "x".repeat(4_000);
    // More than the wire and the bus hold, while the page reads nothing.
    for _ in 0..12_000 {
        home.host.publish("turn.event", "test", json!({ "words": words }));
    }
    let ended = async { while slow.chunk().await.unwrap().is_some() {} };
    tokio::time::timeout(Duration::from_secs(30), ended).await.expect("it ends, instead of going on with a gap");
    let mut again = open().await.unwrap();
    home.host.publish("thread.changed", "test", json!({}));
    let first = again.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("thread.changed"));
    home.host.close_chat().await;
}
