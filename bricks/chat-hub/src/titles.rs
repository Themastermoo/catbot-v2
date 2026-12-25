//! Names for chats: from the first line of the first message at once, then a better one from a
//! one-off question.
//!
//! The first-line rule, the prompt and the cleaning come from Catbot V1 (see NOTICE).

/// What a chat is called before it has a message.
pub const UNTITLED: &str = "New chat";

/// The longest name kept, in characters.
const MAX_CHARS: usize = 60;
/// Most of a message the namer is shown.
const INPUT_MAX_CHARS: usize = 1_500;

pub const NAMER: &str = "You only name conversations. You have no tools. Answer with the title alone.";
pub const SUMMARISER: &str = "You only summarize conversations. You have no tools. Answer with the summary alone.";

/// The name a chat gets at once: its first message's first line, cut to 48 characters.
pub fn from_message(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return UNTITLED.to_string();
    }
    if line.chars().count() > 48 {
        let cut: String = line.chars().take(47).collect();
        format!("{}…", cut.trim_end())
    } else {
        line.to_string()
    }
}

/// What the namer is asked.
pub fn prompt(text: &str) -> String {
    let text: String = text.trim().chars().take(INPUT_MAX_CHARS).collect();
    format!(
        "Name the conversation that begins with the message below.\n\
         Reply with only a short title: 3 to 6 words, plain text, no quotes, no trailing period.\n\
         Message:\n{text}"
    )
}

/// The namer's reply as a name, or None if it isn't one.
pub fn clean(reply: &str) -> Option<String> {
    let line = reply.trim().lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line.strip_prefix("Title:").or_else(|| line.strip_prefix("title:")).unwrap_or(line).trim();
    let line = line.trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’' | '*' | '`' | '#')).trim();
    let line = line.trim_end_matches(['.', '。']).trim();
    if line.is_empty() || line.chars().count() > MAX_CHARS {
        return None;
    }
    Some(line.to_string())
}

/// What the small model is asked when Catbot compacts a chat for an AI that can't do it itself:
/// a summary to stand in for everything up to now. `earlier` is the last summary,
/// if the chat was compacted before.
pub fn summary_prompt(earlier: Option<&str>, conversation: &str) -> String {
    let earlier = earlier.map(|e| format!("<earlier-summary>\n{}\n</earlier-summary>\n\n", e.trim())).unwrap_or_default();
    format!(
        "Summarize the conversation below so the assistant can carry on from your summary instead of the whole conversation.\n\
         Keep what it needs to go on: what the person wants and has decided, facts and names, files and paths, what was done, \
         what is still open, and where things stand. Leave out greetings and anything settled that won't matter again.\n\
         Write plain notes in the conversation's language, at most about 500 words. If there is an earlier summary, fold it in.\n\n\
         {earlier}<conversation>\n{}\n</conversation>",
        conversation.trim()
    )
}
