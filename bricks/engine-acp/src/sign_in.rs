//! Signing an agent in through ACP's `authenticate`: it gives a page to open, and a code to type
//! there. Muse Code does this.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_kit::AbortOnDrop;
use engine_port::ApprovalMode;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;

use crate::Agent;
use crate::talk::{START_TIME, Talk};

/// How long it has to give its page, and the person to finish there.
const PAGE_TIME: Duration = Duration::from_secs(25);
const SIGN_IN_TIME: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInPage {
    pub url: String,
    pub code: Option<String>,
}

/// Starts the sign-in. The page is None when the agent was signed in already. `finished` hears how
/// it ended; dropping the task gives up.
pub async fn sign_in(agent: &Agent, finished: impl FnOnce(Result<(), String>) + Send + 'static) -> Result<(Option<SignInPage>, tokio::task::JoinHandle<()>), String> {
    let method = agent.profile.page_sign_in.ok_or_else(|| format!("{} signs in on its own: {}", agent.name, agent.sign_in))?;
    let folder = agent.homes.agent(agent.profile.id);
    std::fs::create_dir_all(&folder).map_err(|e| format!("Catbot couldn't make a folder for {}: {e}", agent.name))?;
    let (talk, stdout) = Talk::start(agent, &folder, ApprovalMode::Default, "").map_err(|e| e.message)?;
    let (page_tx, page_rx) = oneshot::channel::<SignInPage>();
    let page_tx = Arc::new(Mutex::new(Some(page_tx)));
    let link = talk.link.clone();
    let reader = AbortOnDrop(tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(message) = serde_json::from_str::<Value>(line.trim()) else { continue };
            if link.answered(&message) {
                continue;
            }
            let Some(id) = message.get("id") else { continue };
            let params = &message["params"];
            if message["method"] != "elicitation/create" || params["mode"] != "url" {
                link.refuse(id, -32601, "not now").await;
                continue;
            }
            match params["url"].as_str().filter(|u| u.starts_with("https://")) {
                Some(url) => {
                    if let Some(tx) = page_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        let _ = tx.send(SignInPage { url: url.into(), code: code_in(url, params["message"].as_str().unwrap_or_default()) });
                    }
                    link.reply(id, json!({ "action": "accept" })).await;
                }
                None => link.reply(id, json!({ "action": "decline" })).await,
            }
        }
        link.closed();
    }));
    let hello = json!({
        "protocolVersion": 1,
        "clientInfo": { "name": "catbot", "version": env!("CARGO_PKG_VERSION") },
        "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false, "elicitation": { "url": {} } },
    });
    if let Err(problem) = talk.link.call("initialize", hello, Some(START_TIME)).await {
        return Err(talk.failed(agent, &problem).await.message);
    }
    let (done_tx, mut done_rx) = oneshot::channel::<Result<(), String>>();
    let (name, asking) = (agent.name.clone(), agent.clone());
    let task = tokio::spawn(async move {
        let _reader = reader;
        let answer = talk.link.call("authenticate", json!({ "methodId": method }), Some(SIGN_IN_TIME)).await;
        let answer = match answer {
            Ok(_) => Ok(()),
            Err(problem) => Err(talk.failed(&asking, &problem).await.message),
        };
        let _ = done_tx.send(answer.clone());
        finished(answer);
    });
    tokio::select! {
        biased;
        Ok(page) = page_rx => Ok((Some(page), task)),
        done = &mut done_rx => match done {
            Ok(Ok(())) => Ok((None, task)),
            Ok(Err(problem)) => Err(problem),
            Err(_) => Err(format!("{name} stopped before giving a sign-in page")),
        },
        _ = tokio::time::sleep(PAGE_TIME) => {
            task.abort();
            Err(format!("{name} didn't give a sign-in page within {} seconds. Try again.", PAGE_TIME.as_secs()))
        }
    }
}

/// The code to type: the link's `code=`, or the one its message names.
fn code_in(url: &str, message: &str) -> Option<String> {
    let from_link = reqwest::Url::parse(url).ok().and_then(|u| u.query_pairs().find(|(k, _)| k == "code").map(|(_, v)| v.into_owned()));
    let words: Vec<&str> = message.split_whitespace().collect();
    let from_words = || words.windows(2).find(|w| w[0].eq_ignore_ascii_case("code")).map(|w| w[1].trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-').to_string());
    from_link.or_else(from_words).filter(|c| !c.is_empty() && c.len() <= 32)
}
