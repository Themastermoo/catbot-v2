//! Streaming sentence and clause chunker solving V1's latency and pause bugs.
//!
//! V1's `ready_pieces` required >= 24 characters and only split on `.`, `!`, `?`, `…` followed
//! by whitespace, which caused:
//! 1. High time-to-first-audio on short opening acknowledgements (e.g. "Sure!").
//! 2. Awkward run-on pauses on long comma/semicolon-separated clauses without sentence stops.
//! 3. Premature cuts on common abbreviations (`Dr.`, `e.g.`, `i.e.`) and decimals (`3.14`).
//! 4. No instant `AtomicBool` barge-in cancellation hook inside the chunker.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

const ABBREVIATIONS: [&str; 12] = [
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "vs", "etc", "e.g", "i.e",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkOptions {
    /// Early-flush threshold for the very first chunk to minimize time-to-first-audio.
    pub first_chunk_min_chars: usize,
    /// Minimum character length for subsequent sentence-boundary flushes.
    pub min_sentence_chars: usize,
    /// Soft clause split threshold on `,`, `;`, `:`, `—`, `–` to prevent comma-run-on pauses.
    pub soft_clause_chars: usize,
    /// Hard maximum chunk length; wraps cleanly on the last whitespace boundary before this limit.
    pub max_chunk_chars: usize,
    /// Strip markdown formatting, URLs, and fenced code blocks before chunking.
    pub strip_markdown: bool,
}

impl Default for ChunkOptions {
    fn default() -> Self {
        Self {
            first_chunk_min_chars: 4,
            min_sentence_chars: 16,
            soft_clause_chars: 72,
            max_chunk_chars: 180,
            strip_markdown: true,
        }
    }
}

/// Output of `split_speakable_chunks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkStreamResult {
    pub chunks: Vec<String>,
    pub cancelled: bool,
}

/// Strips markdown marks, links, URLs, and fenced code blocks for natural spoken output.
///
/// Mirrors V1's `speakable()` behavior so bots never read backticks, URLs, or code blocks verbatim.
pub fn sanitize_for_speech(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_code = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if !in_code {
                out.push_str("(There's some code here.)\n\n");
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        if trimmed.starts_with('|')
            && trimmed.ends_with('|')
            && trimmed
                .chars()
                .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
        {
            continue;
        }
        let line = trimmed
            .trim_start_matches(['#', '>', ' '])
            .trim_start_matches("- ")
            .trim_start_matches("* ");
        let mut plain = String::with_capacity(line.len());
        let mut rest = line;
        while let Some(open) = rest.find('[') {
            let (before, after) = rest.split_at(open);
            plain.push_str(before);
            match (after.find("]("), after.find(')')) {
                (Some(mid), Some(close)) if mid < close => {
                    plain.push_str(&after[1..mid]);
                    rest = &after[close + 1..];
                }
                _ => {
                    plain.push('[');
                    rest = &after[1..];
                }
            }
        }
        plain.push_str(rest);
        let words: Vec<String> = plain
            .split_whitespace()
            .map(|w| {
                if w.starts_with("http://") || w.starts_with("https://") {
                    let trimmed_url = w.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
                    let suffix = &w[trimmed_url.len()..];
                    let spoken_punct = suffix.trim_end_matches([')', ']']);
                    format!("a link{spoken_punct}")
                } else {
                    w.replace(['*', '`', '|'], "").replace("__", "")
                }
            })
            .filter(|w| !w.is_empty())
            .collect();
        if !words.is_empty() {
            out.push_str(&words.join(" "));
            out.push('\n');
        } else if !out.ends_with("\n\n") && !out.is_empty() {
            out.push('\n');
        }
    }
    out.trim().to_string()
}

/// Splits text into speakable low-latency chunks while honoring barge-in `cancel`.
pub fn split_speakable_chunks(
    text: &str,
    opts: &ChunkOptions,
    cancel: &AtomicBool,
) -> ChunkStreamResult {
    if cancel.load(Ordering::Acquire) {
        return ChunkStreamResult {
            chunks: Vec::new(),
            cancelled: true,
        };
    }

    let prepared = if opts.strip_markdown {
        sanitize_for_speech(text)
    } else {
        text.to_string()
    };

    let mut chunker = StreamingChunker::new(opts.clone());
    let mut chunks = chunker.push(&prepared, cancel);
    if cancel.load(Ordering::Acquire) {
        return ChunkStreamResult {
            chunks,
            cancelled: true,
        };
    }
    let (tail, cancelled) = chunker.finish(cancel);
    chunks.extend(tail);
    ChunkStreamResult { chunks, cancelled }
}

/// Stateful token-by-token streaming chunker for live LLM replies.
#[derive(Debug, Clone)]
pub struct StreamingChunker {
    opts: ChunkOptions,
    buf: String,
    emitted_any: bool,
}

impl StreamingChunker {
    pub fn new(opts: ChunkOptions) -> Self {
        Self {
            opts,
            buf: String::new(),
            emitted_any: false,
        }
    }

    /// Feeds a text delta and immediately returns any ready speakable chunks.
    pub fn push(&mut self, delta: &str, cancel: &AtomicBool) -> Vec<String> {
        if cancel.load(Ordering::Acquire) {
            return Vec::new();
        }
        self.buf.push_str(delta);
        self.drain_ready(false, cancel)
    }

    /// Flushes remaining buffered speech at end-of-stream.
    ///
    /// Returns `(chunks, cancelled)`.
    pub fn finish(&mut self, cancel: &AtomicBool) -> (Vec<String>, bool) {
        if cancel.load(Ordering::Acquire) {
            return (Vec::new(), true);
        }
        let chunks = self.drain_ready(true, cancel);
        (chunks, cancel.load(Ordering::Acquire))
    }

    fn drain_ready(&mut self, eof: bool, cancel: &AtomicBool) -> Vec<String> {
        let mut out = Vec::new();
        let max_chars = self.opts.max_chunk_chars.max(16);
        let soft_chars = self.opts.soft_clause_chars.max(12).min(max_chars);

        loop {
            if cancel.load(Ordering::Acquire) {
                return out;
            }
            let min_sentence = if self.emitted_any {
                self.opts.min_sentence_chars
            } else {
                self.opts.first_chunk_min_chars
            };

            if let Some((split_end, skip_after)) =
                find_split(&self.buf, min_sentence, soft_chars, max_chars, eof)
            {
                let raw = self.buf[..split_end].to_string();
                let next_start = (split_end + skip_after).min(self.buf.len());
                self.buf.drain(..next_start);
                let trimmed_leading = self.buf.trim_start().len();
                let lead_len = self.buf.len() - trimmed_leading;
                if lead_len > 0 {
                    self.buf.drain(..lead_len);
                }

                let piece = raw.trim();
                if piece.chars().any(char::is_alphanumeric) {
                    out.push(piece.to_string());
                    self.emitted_any = true;
                }
            } else if eof {
                let piece = self.buf.trim().to_string();
                self.buf.clear();
                if piece.chars().any(char::is_alphanumeric) {
                    out.push(piece);
                    self.emitted_any = true;
                }
                break;
            } else {
                break;
            }
        }
        out
    }
}

/// Finds the earliest natural split point `(piece_end_byte, bytes_to_skip_after_piece)`.
fn find_split(
    s: &str,
    min_sentence_chars: usize,
    soft_clause_chars: usize,
    max_chars: usize,
    eof: bool,
) -> Option<(usize, usize)> {
    let mut chars_seen = 0usize;
    let mut last_soft: Option<usize> = None;
    let mut last_space: Option<(usize, usize)> = None;
    let mut first_end: Option<usize> = None;

    let mut iter = s.char_indices().peekable();
    while let Some((idx, c)) = iter.next() {
        let after = idx + c.len_utf8();
        chars_seen += 1;

        if c.is_whitespace() {
            last_space = Some((idx, c.len_utf8()));
            // Paragraph break ("\n\n") always flushes what came before.
            if c == '\n' && s[after..].starts_with('\n') {
                return Some((idx, 2));
            }
        }

        // Check sentence terminator: `.`, `!`, `?`, `…`.
        if matches!(c, '.' | '!' | '?' | '…') {
            let next_char = iter.peek().map(|(_, nc)| *nc);
            let at_boundary = match next_char {
                Some(nc) => nc.is_whitespace() || matches!(nc, '"' | '\'' | ')' | ']'),
                None => eof,
            };
            if at_boundary && !is_decimal_or_abbrev(s, idx, c, next_char) {
                // Include trailing closing quote/bracket if present.
                let mut end = after;
                if let Some(&(_, nc)) = iter.peek()
                    && matches!(nc, '"' | '\'' | ')' | ']')
                {
                    end += nc.len_utf8();
                }
                let trimmed_chars = s[..end].trim().chars().count();
                if first_end.is_none() && trimmed_chars > 0 {
                    first_end = Some(end);
                }
                if trimmed_chars >= min_sentence_chars {
                    return Some((end, 0));
                }
            }
        }

        // Soft clause boundaries prevent comma-run-on pauses.
        if matches!(c, ',' | ';' | ':' | '—' | '–') {
            let next_is_break = iter
                .peek()
                .map(|(_, nc)| nc.is_whitespace())
                .unwrap_or(eof);
            if next_is_break && !is_numeric_comma(s, idx, c) {
                last_soft = Some(after);
                if chars_seen >= soft_clause_chars {
                    return Some((after, 0));
                }
            }
        }

        // Single newline in long lines can serve as a soft split once buffer grows.
        if c == '\n' && chars_seen >= min_sentence_chars {
            return Some((idx, 1));
        }

        // Hard cap: split at the latest soft clause, else latest space, else char boundary.
        if chars_seen >= max_chars {
            if let Some(soft) = last_soft
                && soft > 0
            {
                return Some((soft, 0));
            }
            if let Some((sp, sp_len)) = last_space
                && sp > 0
            {
                return Some((sp, sp_len));
            }
            return Some((after, 0));
        }
    }

    // At EOF, flush an earlier valid sentence break even if it was short.
    if eof && let Some(end) = first_end {
        return Some((end, 0));
    }

    None
}

fn is_decimal_or_abbrev(s: &str, dot_idx: usize, c: char, next_char: Option<char>) -> bool {
    if c != '.' {
        return false;
    }
    // Ellipsis ("...") should only terminate on its last dot.
    if next_char == Some('.') {
        return true;
    }
    // Decimal or version number like "3.14" or "v1.2".
    let prev = s[..dot_idx].chars().next_back();
    if prev.is_some_and(|p| p.is_ascii_digit()) && next_char.is_some_and(|n| n.is_ascii_digit()) {
        return true;
    }
    // Common abbreviations ("Dr.", "Mr.", "e.g.", "i.e.").
    let before = &s[..dot_idx];
    let token_start = before
        .rfind(|ch: char| ch.is_whitespace() || matches!(ch, '(' | '[' | '"' | '\''))
        .map(|i| i + before[i..].chars().next().map(char::len_utf8).unwrap_or(1))
        .unwrap_or(0);
    let token = before[token_start..].to_ascii_lowercase();
    if ABBREVIATIONS.contains(&token.as_str()) {
        return true;
    }
    // Single-letter initial like "A." or "J."
    token.len() == 1 && token.chars().all(|ch| ch.is_ascii_alphabetic())
}

fn is_numeric_comma(s: &str, idx: usize, c: char) -> bool {
    if c != ',' {
        return false;
    }
    let prev = s[..idx].chars().next_back();
    let next = s[idx + c.len_utf8()..].chars().next();
    prev.is_some_and(|p| p.is_ascii_digit()) && next.is_some_and(|n| n.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flushes_short_opening_clause_early_for_low_ttfa() {
        let cancel = AtomicBool::new(false);
        let opts = ChunkOptions::default();
        let res = split_speakable_chunks("Sure! Let me inspect those logs for you.", &opts, &cancel);
        assert!(!res.cancelled);
        assert_eq!(res.chunks[0], "Sure!");
        assert_eq!(res.chunks[1], "Let me inspect those logs for you.");
    }

    #[test]
    fn breaks_comma_run_on_clauses_at_soft_boundary() {
        let cancel = AtomicBool::new(false);
        let opts = ChunkOptions {
            soft_clause_chars: 30,
            max_chunk_chars: 120,
            ..Default::default()
        };
        let text = "First I checked the local config file, then I verified the database ledger, and finally I restarted the worker service cleanly";
        let res = split_speakable_chunks(text, &opts, &cancel);
        assert!(!res.cancelled);
        assert!(res.chunks.len() >= 3, "got {:?}", res.chunks);
        assert!(res.chunks.iter().all(|c| c.chars().count() <= 120));
    }

    #[test]
    fn respects_abbreviations_decimals_and_code_blocks() {
        let cancel = AtomicBool::new(false);
        let opts = ChunkOptions::default();
        let text = "Dr. Smith measured 3.14 seconds, e.g. faster than before.\n\n```rust\nfn main() {}\n```\nSee [docs](https://example.com) and https://example.org.";
        let res = split_speakable_chunks(text, &opts, &cancel);
        assert!(!res.cancelled);
        assert!(res.chunks[0].starts_with("Dr. Smith measured 3.14"));
        assert!(res.chunks.iter().any(|c| c.contains("some code here")));
        assert!(res.chunks.iter().any(|c| c.contains("See docs and a link.")));
        assert!(!res.chunks.iter().any(|c| c.contains("fn main")));
    }

    #[test]
    fn streaming_chunker_handles_utf8_and_barge_in_cancel() {
        let cancel = AtomicBool::new(false);
        let mut sc = StreamingChunker::new(ChunkOptions::default());
        let first = sc.push("Okay… ", &cancel);
        assert_eq!(first, vec!["Okay…"]);
        cancel.store(true, Ordering::Release);
        let second = sc.push("This should never be emitted.", &cancel);
        assert!(second.is_empty());
        let (tail, cancelled) = sc.finish(&cancel);
        assert!(tail.is_empty());
        assert!(cancelled);
    }

    #[test]
    fn split_speakable_chunks_cancels_immediately() {
        let cancel = AtomicBool::new(true);
        let res = split_speakable_chunks("Hello world. Second sentence.", &ChunkOptions::default(), &cancel);
        assert!(res.cancelled);
        assert!(res.chunks.is_empty());
    }

    #[test]
    fn hard_wraps_cleanly_on_multibyte_whitespace() {
        let cancel = AtomicBool::new(false);
        let opts = ChunkOptions {
            max_chunk_chars: 20,
            soft_clause_chars: 16,
            strip_markdown: false,
            ..Default::default()
        };
        let text = "alpha\u{00A0}beta\u{2003}gamma\u{3000}delta\u{00A0}epsilon";
        let res = split_speakable_chunks(text, &opts, &cancel);
        assert!(!res.cancelled);
        assert!(res.chunks.len() >= 2, "got {:?}", res.chunks);
        assert!(res.chunks.iter().all(|c| c.chars().count() <= 20));
    }
}
