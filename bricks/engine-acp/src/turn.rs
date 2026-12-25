//! One turn: the session, its model, the message, and its end.

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use engine_bridge::{Helper, tools_server};
use engine_kit::{AbortOnDrop, Asker, Speaker, Workspace, first_prompt, resumed_prompt};
use engine_port::{EngineFailure, EngineOutcome, EngineSession, EngineTurn, EngineUsage, FailureKind, TurnLinks};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::ChildStdout;

use crate::hear::{Heard, update};
use crate::serve::Serving;
use crate::talk::{START_TIME, Talk};
use crate::{Agent, grok, lists};

pub async fn run(agent: &Agent, helper: Option<&Helper>, turn: &EngineTurn, links: &TurnLinks, session: &Mutex<Option<EngineSession>>) -> Result<EngineOutcome, EngineFailure> {
    let speaker = Speaker::new(links.observer.clone());
    if agent.profile.id == grok::ID {
        grok::ensure_steer(&agent.homes);
    }
    let (talk, stdout) = Talk::start(agent, &turn.folders.workspace, turn.mode, &turn.model)?;
    let heard = Arc::new(Mutex::new(Heard::default()));
    let serving = Serving {
        link: talk.link.clone(),
        asker: Asker::new(turn, links),
        speaker: speaker.clone(),
        heard: heard.clone(),
        workspace: Arc::new(Workspace::new(&turn.folders)),
        mode: turn.mode,
    };
    let _reader = AbortOnDrop(tokio::spawn(read(stdout, serving)));
    let (stop, sent) = match converse(agent, helper, turn, links, &talk, &speaker, &heard, session).await {
        Ok(ended) => ended,
        Err(problem) => return Err(talk.failed(agent, &problem).await),
    };
    if stop == "refusal" {
        return Err(EngineFailure::new(FailureKind::Failed, format!("{} declined to answer.", agent.name)));
    }
    let text = speaker.text();
    // Agent programs don't say what they used.
    let usage = EngineUsage::guess(sent, text.len());
    speaker.usage(usage);
    Ok(EngineOutcome {
        text,
        usage,
        session: session.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        model: turn.model.clone(),
        stop_reason: Some(stop),
        ..EngineOutcome::default()
    })
}

/// The handshake, the session and the message: why it stopped, and how many bytes were sent.
#[allow(clippy::too_many_arguments)]
async fn converse(agent: &Agent, helper: Option<&Helper>, turn: &EngineTurn, links: &TurnLinks, talk: &Talk, speaker: &Speaker, heard: &Mutex<Heard>, session: &Mutex<Option<EngineSession>>) -> Result<(String, usize), String> {
    let link = &talk.link;
    let init = talk.introduce(agent, true).await?;
    let can = &init["agentCapabilities"];
    let server = tools_server(helper, turn.tools_door.as_ref(), can["mcpCapabilities"]["http"] == true);
    let without = || speaker.notice(format!("Catbot's tools didn't start in {}, so it goes on without them: no pages and no connected apps.", agent.name));
    if server.is_none() && turn.tools_door.is_some() {
        without();
    }
    let mcp: Vec<Value> = server.iter().map(|s| s.for_acp()).collect();
    let cwd = &turn.folders.workspace;

    let mut opened = None;
    if let Some(saved) = turn.session.as_ref().filter(|s| s.engine_id == agent.profile.id && can["loadSession"] == true) {
        // One it no longer has is started again below, told the chat so far.
        let loaded = link.call("session/load", json!({ "sessionId": saved.id, "cwd": cwd, "mcpServers": mcp }), Some(START_TIME)).await;
        opened = loaded.ok().map(|answer| (saved.id.clone(), answer));
    }
    let resumed = opened.is_some();
    let (id, answer) = match opened {
        Some(opened) => opened,
        None => {
            let new = |mcp: Vec<Value>| link.call("session/new", json!({ "cwd": cwd, "mcpServers": mcp }), Some(START_TIME));
            let made = match new(mcp.clone()).await {
                Err(why) if !mcp.is_empty() => {
                    // Only when it does start without the tools were they the trouble; else it was
                    // something else, such as the sign-in.
                    let made = new(Vec::new()).await.map_err(|_| why)?;
                    without();
                    made
                }
                made => made?,
            };
            (made["sessionId"].as_str().ok_or("it made no session")?.to_string(), made)
        }
    };
    *session.lock().unwrap_or_else(|e| e.into_inner()) = Some(EngineSession { engine_id: agent.profile.id.into(), id: id.clone() });
    if let Some(trouble) = lists::choose(agent, link, &id, &answer, turn.model.trim(), turn.effort.as_deref()).await {
        speaker.notice(trouble);
    }

    let text = if resumed { resumed_prompt(turn) } else { first_prompt(turn, true) };
    let mut prompt = vec![json!({ "type": "text", "text": text })];
    if !turn.images.is_empty() {
        if can["promptCapabilities"]["image"] == true {
            let encode = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
            prompt.extend(turn.images.iter().map(|i| json!({ "type": "image", "data": encode(&i.bytes), "mimeType": i.mime })));
        } else {
            speaker.notice(format!("{} can't be shown pictures, so they were left out.", agent.name));
        }
    }
    // A loaded session's replay came before its answer, and the reader takes both in order.
    heard.lock().unwrap_or_else(|e| e.into_inner()).listening = true;
    let _open = (agent.profile.id == grok::ID && grok::steers(&agent.homes)).then(|| grok::open(&links.steering, link, &id));
    let answer = link.call("session/prompt", json!({ "sessionId": id, "prompt": prompt }), None).await?;
    Ok((answer["stopReason"].as_str().unwrap_or("end_turn").to_string(), text.len()))
}

async fn read(stdout: ChildStdout, serving: Serving) {
    let mut lines = BufReader::new(stdout).lines();
    // Its requests, each in a task of its own so its updates keep coming; dropped with this one.
    let mut open = tokio::task::JoinSet::new();
    while let Ok(Some(line)) = lines.next_line().await {
        while open.try_join_next().is_some() {}
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else { continue };
        if serving.link.answered(&message) {
            continue;
        }
        let method = message["method"].as_str().unwrap_or_default().to_string();
        match message.get("id").cloned() {
            Some(id) => {
                let serving = serving.clone();
                open.spawn(async move { serving.serve(&method, &id, &message["params"]).await });
            }
            None if method == "session/update" => update(&message["params"]["update"], &serving.speaker, &serving.heard),
            None => {}
        }
    }
    serving.link.closed();
}
