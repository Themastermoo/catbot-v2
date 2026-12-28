//! Fits a turn's request into the AI's memory before each step (`context-fit`).

use context_fit::{Fit, cut_newest_result, fold_old_steps, pieces, plan_summary, request_bytes, summary_message, summary_request, transcript, trim_tool_results};
use engine_port::EngineMessage;
use serde_json::{Value, json};

use super::TurnRunner;
use super::live::Live;
use super::side::Asked;

/// Where a turn's request stands against the AI's memory.
pub(crate) struct Room {
    pub fit: Fit,
    /// One past the chat's last message in the request; the turn's own steps come after.
    pub history_end: usize,
    /// The saved message behind each of the chat's messages in the request (`1..history_end`).
    pub ids: Vec<Option<i64>>,
}

/// A summary and the last saved message it covers.
pub(crate) type NewSummary = (String, i64);

impl TurnRunner {
    /// Makes the request fit: folds the task's older steps, summarises the chat's older messages,
    /// folds all but the last step, then cuts the middle out of the newest result. Each says so.
    pub(crate) async fn make_room(&self, asked: &Asked<'_>, messages: &mut Vec<Value>, tools: &Value, room: &mut Room, live: &Live) -> Result<Option<NewSummary>, String> {
        let f = room.fit;
        let fits = |messages: &[Value]| f.fits(request_bytes(messages, tools));
        if fits(messages) {
            return Ok(None);
        }
        let memory = format!("the AI's memory ({} tokens)", f.window);
        let folded = |n: usize| format!("Folded {n} of this task's earlier steps into a short list to fit {memory}.");
        let n = fold_old_steps(messages, tools, &f, room.history_end, 3);
        if n > 0 {
            live.notice(folded(n));
        }
        if fits(messages) {
            return Ok(None);
        }
        let mut summarised = None;
        let keep_from = room.history_end.saturating_sub(1);
        let summary_tokens = (f.window / 8).clamp(256, 2048);
        let end = plan_summary(messages, tools, &f, keep_from, summary_tokens).or((keep_from > 1).then_some(keep_from));
        if let Some(end) = end {
            match self.summarise(asked, &f, &messages[1..end], summary_tokens).await {
                Ok(summary) => {
                    let covered = end - 1;
                    let through = room.ids.iter().take(covered).flatten().max().copied();
                    messages.splice(1..end, [summary_message(&summary)]);
                    room.ids.splice(0..covered.min(room.ids.len()), [None]);
                    room.history_end -= covered - 1;
                    summarised = through.map(|through| (summary, through));
                    live.notice(format!("Summarised {covered} earlier messages to fit {memory}. The chat carries on from the summary."));
                }
                Err(why) => {
                    // Without a summary the oldest messages are left out: better than no answer.
                    messages.splice(1..end, [json!({ "role": "user", "content": "[Earlier messages of this chat are left out here; they were too long for your memory.]" })]);
                    room.ids.splice(0..(end - 1).min(room.ids.len()), [None]);
                    room.history_end -= end - 2;
                    live.notice(format!("Left out {} earlier messages to fit {memory}. They could not be summarised: {why}", end - 1));
                }
            }
        }
        if fits(messages) {
            return Ok(summarised);
        }
        let n = fold_old_steps(messages, tools, &f, room.history_end, 1);
        if n > 0 {
            live.notice(folded(n));
        }
        if fits(messages) {
            return Ok(summarised);
        }
        if cut_newest_result(messages, tools, &f) {
            live.notice(format!("Left out the middle of the last tool result to fit {memory}."));
        }
        if fits(messages) {
            return Ok(summarised);
        }
        let trimmed = trim_tool_results(messages, tools, &f);
        if trimmed > 0 {
            live.notice(format!("Distilled {trimmed} oversized tool result{} into heading outlines to fit {memory}.", if trimmed == 1 { "" } else { "s" }));
        }
        if fits(messages) {
            return Ok(summarised);
        }
        Err(format!(
            "This doesn't fit in {memory}, even shortened: the instructions, the tools and your last message take about {} tokens, and a \
             request may take {} (a quarter is kept for the answer). Give the bot more memory per chat, pick another model, or send a \
             shorter message.",
            f.tokens(request_bytes(messages, tools)),
            f.budget()
        ))
    }

    /// The AI's own summary of some messages, a piece at a time so each request fits.
    pub(crate) async fn summarise(&self, asked: &Asked<'_>, f: &Fit, older: &[Value], summary_tokens: u64) -> Result<String, String> {
        let words = summary_tokens * 3 / 4;
        let room = f.budget().saturating_sub(summary_tokens + 300);
        let piece_bytes = (room as f64 * f.per_token * 0.9) as usize;
        let mut so_far: Option<String> = None;
        for piece in pieces(&transcript(older, "Assistant"), piece_bytes) {
            let ask = summary_request(so_far.as_deref(), &piece, words);
            let text = |at: usize| ask[at]["content"].as_str().unwrap_or_default().to_string();
            let answer = self.ask_bare(asked, text(0), vec![EngineMessage::user(text(1))], std::time::Duration::from_secs(600)).await?;
            so_far = Some(answer);
        }
        so_far.ok_or_else(|| "there was nothing to summarise".into())
    }
}
