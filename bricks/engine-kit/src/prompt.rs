//! What a program is told when it starts a conversation it can't remember.

use engine_port::{EngineMessage, EngineTurn};

/// The most messages, and characters of each, that a new session is given.
const MOST_MESSAGES: usize = 30;
const MOST_CHARS: usize = 4000;

/// A new session's first message: the instructions (when the program has no other place for them),
/// the chat so far, then the person's message.
pub fn first_prompt(turn: &EngineTurn, with_instructions: bool) -> String {
    let mut prompt = String::new();
    if with_instructions && !turn.instructions.trim().is_empty() {
        prompt.push_str(&format!("<catbot_instructions>\n{}\n</catbot_instructions>\n\n", turn.instructions.trim()));
    }
    let at = turn.messages.iter().rposition(|m| matches!(m, EngineMessage::User { .. })).unwrap_or(turn.messages.len());
    let earlier = lines(&turn.messages[..at]);
    if !earlier.is_empty() {
        prompt.push_str(&format!("<conversation_so_far>\n{earlier}</conversation_so_far>\n\n"));
    }
    // Another AI began this turn and stopped: what it did isn't done twice.
    let done = lines(turn.messages.get(at + 1..).unwrap_or_default());
    if !done.is_empty() {
        prompt.push_str(&format!("<already_done_for_the_message_below>\n{done}</already_done_for_the_message_below>\n\n"));
    }
    prompt.push_str(turn.last_user_text());
    prompt
}

/// What a session that remembers the chat is given.
pub fn resumed_prompt(turn: &EngineTurn) -> String {
    turn.last_user_text().to_string()
}

fn lines(messages: &[EngineMessage]) -> String {
    let short = |text: &str| text.chars().take(MOST_CHARS).collect::<String>();
    messages[messages.len().saturating_sub(MOST_MESSAGES)..]
        .iter()
        .map(|m| match m {
            EngineMessage::User { text } => format!("Person: {}\n\n", short(text)),
            EngineMessage::Assistant { text, tool_calls } => {
                let calls: String = tool_calls.iter().map(|c| format!("(You used {} with {})\n", c.name, short(&c.arguments.to_string()))).collect();
                let said = if text.trim().is_empty() { String::new() } else { format!("You: {}\n", short(text)) };
                format!("{said}{calls}\n")
            }
            EngineMessage::ToolResult { name, ok, text, .. } => format!("({name} {}: {})\n\n", if *ok { "answered" } else { "failed" }, short(text)),
        })
        .collect()
}
