//! Native desktop notifications for Catbot V2 (`notify-rust`).
//!
//! Watches live `FoundationEvent`s from the embedded server and alerts the user when the window is
//! unfocused or tucked in the tray:
//! - A bot finishes a turn (`turn.finished`)
//! - A bot asks for approval (`ask.opened`)
//! - A bot sends a message to the Inbox (`inbox.changed` with `kind == "message"`)
//!
//! Clicking a notification brings Catbot V2 forward and opens that bot's chat.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use catbot_foundation::FoundationEvent;
use catbot_server::AssembledHost;
use catbot_server::desktop_prefs::DesktopPrefs;
use tao::event_loop::EventLoopProxy;

use crate::AppEvent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopNotice {
    pub title: String,
    pub body: String,
    pub bot_id: Option<String>,
    pub thread_id: Option<String>,
}

fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = line.chars().take(160).collect();
    if line.chars().count() > 160 { format!("{cut}…") } else { cut }
}

/// Decides whether an event calls for a desktop notification under `prefs`.
pub fn classify<F>(ev: &FoundationEvent, prefs: DesktopPrefs, bot_name: F) -> Option<DesktopNotice>
where
    F: Fn(&str) -> String,
{
    let p = &ev.payload;
    match ev.topic.as_str() {
        "turn.finished" => {
            if !prefs.notify_finished || p["stopped_early"].as_bool() == Some(true) {
                return None;
            }
            let bot_id = p["bot_id"].as_str()?;
            let name = bot_name(bot_id);
            let ok = p["ok"].as_bool().unwrap_or(true);
            let title = if ok {
                format!("{name} finished")
            } else {
                format!("{name} ran into a problem")
            };
            let snippet = if ok {
                p["message"]["content"]
                    .as_str()
                    .or_else(|| p["message"]["text"].as_str())
                    .unwrap_or("Reply is ready.")
            } else {
                p["error"].as_str().unwrap_or("Check the chat for details.")
            };
            Some(DesktopNotice {
                title,
                body: short(snippet),
                bot_id: Some(bot_id.to_string()),
                thread_id: p["thread_id"].as_str().map(str::to_string),
            })
        }
        "ask.opened" => {
            if !prefs.notify_asking {
                return None;
            }
            let ask = &p["ask"];
            let bot_id = ask["bot_id"].as_str().unwrap_or_default();
            let name = if bot_id.is_empty() { "A bot".to_string() } else { bot_name(bot_id) };
            let what = ask["summary"]
                .as_str()
                .or_else(|| ask["tool"].as_str())
                .unwrap_or("a step");
            Some(DesktopNotice {
                title: format!("{name} is asking"),
                body: short(&format!("Approve: {what}")),
                bot_id: (!bot_id.is_empty()).then(|| bot_id.to_string()),
                thread_id: ask["thread_id"].as_str().map(str::to_string),
            })
        }
        "inbox.changed" => {
            if !prefs.notify_messages {
                return None;
            }
            let item = p.get("item")?;
            if item.is_null() || item["kind"].as_str() != Some("message") {
                return None;
            }
            let bot_id = item["bot_id"].as_str().unwrap_or_default();
            let name = if bot_id.is_empty() { "A bot".to_string() } else { bot_name(bot_id) };
            let body = item["body"]
                .as_str()
                .or_else(|| item["title"].as_str())
                .unwrap_or("New message in your Inbox.");
            Some(DesktopNotice {
                title: format!("{name} sent you a message"),
                body: short(body),
                bot_id: (!bot_id.is_empty()).then(|| bot_id.to_string()),
                thread_id: item["thread_id"].as_str().map(str::to_string),
            })
        }
        _ => None,
    }
}

fn waiting_count(host: &AssembledHost) -> usize {
    let asks = host.approval_desk.open().len();
    let unread = host.team.inbox.as_ref().map_or(0, |i| i.count());
    asks + unread
}

#[cfg(target_os = "macos")]
fn send_macos_notification(title: &str, body: &str) -> Result<(), String> {
    let out = std::process::Command::new("osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
            "-e",
            "end run",
            "--",
            title,
            body,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("failed to launch osascript: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            format!("osascript exited with {}", out.status)
        } else {
            stderr
        })
    }
}

fn show_notice(notice: DesktopNotice, proxy: EventLoopProxy<AppEvent>) {
    let _ = std::thread::Builder::new().name("catbot-v2-notify".into()).spawn(move || {
        #[cfg(target_os = "macos")]
        {
            let _ = proxy;
            if let Err(err) = send_macos_notification(&notice.title, &notice.body) {
                eprintln!("catbot-v2: desktop notification failed: {err}");
            }
        }
        #[cfg(target_os = "linux")]
        {
            let mut n = notify_rust::Notification::new();
            n.appname("Catbot V2")
                .icon("catbot-v2")
                .summary(&notice.title)
                .body(&notice.body)
                .action("default", "Open");
            if let Ok(handle) = n.show() {
                handle.wait_for_action(|action| {
                    if action != "__closed" {
                        let event = match (&notice.bot_id, &notice.thread_id) {
                            (Some(bot_id), thread_id) => AppEvent::OpenChat {
                                bot_id: bot_id.clone(),
                                thread_id: thread_id.clone(),
                            },
                            _ => AppEvent::ShowWindow,
                        };
                        let _ = proxy.send_event(event);
                    }
                });
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = proxy;
            let mut n = notify_rust::Notification::new();
            n.appname("Catbot V2")
                .icon("catbot-v2")
                .summary(&notice.title)
                .body(&notice.body);
            if let Err(err) = n.show() {
                eprintln!("catbot-v2: desktop notification failed: {err}");
            }
        }
    });
}

/// One-time subtle notice the first time closing the window tucks Catbot V2 into the tray.
pub fn show_tray_hint() {
    let _ = std::thread::Builder::new().name("catbot-v2-tray-hint".into()).spawn(|| {
        let title = "Catbot V2 is running in the tray";
        let body = "Bots and schedules keep working. Click the tray icon to reopen, or right-click to Quit.";
        #[cfg(target_os = "macos")]
        {
            if let Err(err) = send_macos_notification(title, body) {
                eprintln!("catbot-v2: tray hint notification failed: {err}");
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Err(err) = notify_rust::Notification::new()
                .appname("Catbot V2")
                .icon("catbot-v2")
                .summary(title)
                .body(body)
                .show()
            {
                eprintln!("catbot-v2: tray hint notification failed: {err}");
            }
        }
    });
}

/// Watches the embedded host's live events to drive desktop alerts and the tray's waiting counter.
pub fn watch_host(
    host: Arc<AssembledHost>,
    home_dir: PathBuf,
    focused: Arc<AtomicBool>,
    proxy: EventLoopProxy<AppEvent>,
) {
    let mut rx = host.foundation.lock().unwrap().registry.event_bus().subscribe();
    let _ = proxy.send_event(AppEvent::WaitingChanged(waiting_count(&host)));

    let _ = std::thread::Builder::new().name("catbot-v2-events".into()).spawn(move || {
        loop {
            match rx.blocking_recv() {
                Ok(ev) => {
                    if ev.topic == "pet.open_chat"
                        && let Some(bot_id) = ev.payload["bot_id"].as_str()
                    {
                        let _ = proxy.send_event(AppEvent::OpenChat {
                            bot_id: bot_id.to_string(),
                            thread_id: None,
                        });
                        continue;
                    }
                    if matches!(ev.topic.as_str(), "ask.opened" | "ask.closed" | "inbox.changed")
                        && proxy.send_event(AppEvent::WaitingChanged(waiting_count(&host))).is_err()
                    {
                        break;
                    }
                    if focused.load(Ordering::Relaxed) {
                        continue;
                    }
                    let prefs = DesktopPrefs::load(&home_dir);
                    let notice = classify(&ev, prefs, |bot_id| {
                        host.chat_hub
                            .get_bot(bot_id)
                            .map(|b| b.name)
                            .unwrap_or_else(|_| bot_id.to_string())
                    });
                    if let Some(notice) = notice {
                        show_notice(notice, proxy.clone());
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let _ = proxy.send_event(AppEvent::WaitingChanged(waiting_count(&host)));
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn ev(topic: &str, payload: serde_json::Value) -> FoundationEvent {
        FoundationEvent { topic: topic.into(), source_brick: "test".into(), payload }
    }

    #[test]
    fn classifies_turn_finished_asks_and_inbox_messages_respecting_prefs() {
        let all = DesktopPrefs::default();
        let name = |id: &str| if id == "moxie" { "Moxie".into() } else { id.into() };

        let done = ev("turn.finished", json!({ "bot_id": "moxie", "thread_id": "t1", "ok": true, "stopped_early": false, "message": { "content": "Build\nis   green." } }));
        let n = classify(&done, all, name).unwrap();
        assert_eq!((n.title.as_str(), n.body.as_str(), n.bot_id.as_deref(), n.thread_id.as_deref()), ("Moxie finished", "Build is green.", Some("moxie"), Some("t1")));

        // User-stopped turns do not alert.
        let stopped = ev("turn.finished", json!({ "bot_id": "moxie", "ok": false, "stopped_early": true }));
        assert!(classify(&stopped, all, name).is_none());

        // Approval asks alert unless turned off.
        let ask = ev("ask.opened", json!({ "ask": { "bot_id": "moxie", "thread_id": "t2", "summary": "Run cargo test" } }));
        let n = classify(&ask, all, name).unwrap();
        assert_eq!((n.title.as_str(), n.body.as_str()), ("Moxie is asking", "Approve: Run cargo test"));
        assert!(classify(&ask, DesktopPrefs { notify_asking: false, ..all }, name).is_none());

        // Inbox messages alert; non-message inbox updates (like mark-read) do not.
        let msg = ev("inbox.changed", json!({ "item": { "kind": "message", "bot_id": "moxie", "body": "Ready for review" } }));
        let n = classify(&msg, all, name).unwrap();
        assert_eq!((n.title.as_str(), n.body.as_str()), ("Moxie sent you a message", "Ready for review"));
        let read = ev("inbox.changed", json!({ "item": null, "count": 0 }));
        assert!(classify(&read, all, name).is_none());
    }
}
