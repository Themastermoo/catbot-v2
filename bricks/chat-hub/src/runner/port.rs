//! Turns that somebody waits for: `turn.run/v1`, and the older route that answers when all is done.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{oneshot, watch};
use turn_port::{TurnError, TurnObserver, TurnOrigin, TurnOutcome, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

use super::{Finished, NewTurn, TurnRunner};
use crate::ChatHubError;
use crate::threads::ChatMessage;

/// The runner as `turn.run/v1`.
#[derive(Clone)]
pub struct TurnRunnerHandle(pub Arc<TurnRunner>);

impl TurnRunner {
    /// Runs one message to its end, for a caller that waits.
    pub async fn send_and_wait(self: &Arc<Self>, new: NewTurn) -> Result<(TurnOutcome, ChatMessage), TurnError> {
        self.wait_for(new, TurnOrigin::Person, "You", Arc::new(turn_port::NoObserver), None).await
    }

    async fn wait_for(
        self: &Arc<Self>,
        mut new: NewTurn,
        origin: TurnOrigin,
        sender: &str,
        observer: Arc<dyn TurnObserver>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Finished {
        let turn_id = *new.turn_id.get_or_insert_with(Uuid::new_v4);
        let (done, mut finished) = oneshot::channel();
        self.put(new, origin, sender, Some((done, observer))).map_err(|e| {
            self.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&turn_id);
            match e {
                ChatHubError::UnknownBot(id) => TurnError::UnknownBot(id),
                ChatHubError::UnknownThread(id) => TurnError::UnknownThread(id),
                other => TurnError::Failed(other.to_string()),
            }
        })?;
        /// A caller that goes away stops its turn.
        struct Leaving<'a>(&'a TurnRunner, Uuid, bool);
        impl Drop for Leaving<'_> {
            fn drop(&mut self) {
                if !self.2 {
                    self.0.stop(self.1);
                }
            }
        }
        let mut leaving = Leaving(self, turn_id, false);
        let stopped = async {
            match cancel {
                Some(mut cancel) => {
                    if cancel.wait_for(|stop| *stop).await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
                None => std::future::pending().await,
            }
        };
        let answer = tokio::select! {
            answer = &mut finished => answer,
            _ = stopped => {
                self.stop(turn_id);
                finished.await
            }
        };
        leaving.2 = true;
        answer.unwrap_or_else(|_| Err(TurnError::Failed("Catbot is closing.".into())))
    }
}

/// The chat a turn from elsewhere runs in, where the caller names none: its key and its name. None:
/// the bot's Main chat.
fn chat_for(origin: &TurnOrigin) -> Option<(String, String)> {
    match origin {
        TurnOrigin::Person => None,
        TurnOrigin::Handoff { task_id, from_bot } => Some((format!("handoff:{task_id}"), format!("From @{from_bot}"))),
        TurnOrigin::Channel { channel_id } => Some((format!("channel:{channel_id}"), format!("Channel {channel_id}"))),
        TurnOrigin::Schedule { job_id } => Some((format!("schedule:{job_id}"), "Schedule".into())),
        TurnOrigin::Trigger { trigger_id } => Some((format!("trigger:{trigger_id}"), "Trigger".into())),
        TurnOrigin::Burst { parent_thread } => Some((format!("burst:{parent_thread}:{}", Uuid::new_v4()), "Side task".into())),
    }
}

#[async_trait]
impl TurnRunnerPort for TurnRunnerHandle {
    async fn run_turn(&self, req: TurnRequest, observer: Arc<dyn TurnObserver>) -> Result<TurnOutcome, TurnError> {
        let runner = &self.0;
        let failed = |e: ChatHubError| match e {
            ChatHubError::UnknownBot(id) => TurnError::UnknownBot(id),
            other => TurnError::Failed(other.to_string()),
        };
        let thread_id = match (req.thread_id, chat_for(&req.origin)) {
            (None, Some((key, title))) => Some(runner.hub.ensure_origin_thread(&req.bot_id, &key, &title).map_err(failed)?.thread_id),
            (given, _) => given,
        };
        let sender = match &req.origin {
            TurnOrigin::Person => "You".to_string(),
            TurnOrigin::Handoff { from_bot, .. } => format!("@{from_bot}"),
            TurnOrigin::Channel { .. } => "Channel".into(),
            TurnOrigin::Schedule { .. } => "Schedule".into(),
            TurnOrigin::Trigger { .. } => "Trigger".into(),
            TurnOrigin::Burst { .. } => "Side task".into(),
        };
        let new = NewTurn {
            turn_id: Some(req.turn_id),
            bot_id: req.bot_id,
            thread_id,
            text: req.text,
            attachments: req.attachments,
            engine_id: req.engine_id,
            model: req.model,
        };
        runner.wait_for(new, req.origin, &sender, observer, Some(req.cancel)).await.map(|(outcome, _)| outcome)
    }
}
