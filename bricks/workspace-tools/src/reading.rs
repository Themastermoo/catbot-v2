//! Reading parts of a file and searching folders, sized for a model's memory.

use std::path::{Path, PathBuf};

use crate::folders::Folders;

/// Most of a file shown at once, and of a command's output.
pub(crate) const MOST_TEXT: usize = 100_000;
pub(crate) const MOST_LINES: usize = 2_000;
/// How much of a long file a read shows when it asks for no part: the start, then the file's
/// headings, so the bot can ask for the part it needs.
const FIRST_LINES: usize = 300;
const MOST_HEADINGS: usize = 60;
/// The most files a search lists, and lines shown for each.
const MOST_FILES: usize = 30;
const LINES_PER_FILE: usize = 3;

/// The part of a file a read asks for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Part {
    /// Nothing in particular.
    Start,
    Lines { offset: usize, limit: usize },
    Section(String),
}

/// The lines of a file a read asked for, numbered.
pub(crate) fn read_part(lines: &[&str], part: &Part) -> Result<String, String> {
    let headings = headings(lines);
    let (start, end, outline) = match part {
        Part::Lines { offset, limit } => {
            let start = (offset - 1).min(lines.len());
            (start, start.saturating_add(*limit).min(lines.len()), false)
        }
        Part::Start if lines.len() > FIRST_LINES && !headings.is_empty() => (0, FIRST_LINES, true),
        Part::Start => (0, lines.len().min(MOST_LINES), false),
        Part::Section(wanted) => {
            let wanted = wanted.to_lowercase();
            let found = headings
                .iter()
                .position(|(_, _, title)| title.to_lowercase() == wanted)
                .or_else(|| headings.iter().position(|(_, _, title)| title.to_lowercase().contains(&wanted)));
            let Some(at) = found else {
                return Err(match headings.is_empty() {
                    true => format!("This file has no headings, so no section \"{wanted}\"; read it by offset and limit."),
                    false => format!("No heading like \"{wanted}\". Its headings:\n{}", outline_of(&headings)),
                });
            };
            let (line, level, _) = headings[at];
            let end = headings[at + 1..].iter().find(|(_, l, _)| *l <= level).map_or(lines.len(), |(next, _, _)| *next);
            (line, end.min(line + MOST_LINES), false)
        }
    };
    let mut out = String::new();
    let mut shown = start;
    for (i, line) in lines[start..end].iter().enumerate() {
        out.push_str(&format!("{:>6}\t{line}\n", start + i + 1));
        shown = start + i + 1;
        if out.len() > MOST_TEXT {
            out.push_str("… (cut short; read on with offset)\n");
            break;
        }
    }
    if outline {
        out.push_str(&format!(
            "({} lines in all. Read the part you need: by section, one of its headings, or read on with offset {}.)\nIts headings:\n{}",
            lines.len(),
            shown + 1,
            outline_of(&headings)
        ));
    } else if shown < lines.len() && !matches!(part, Part::Section(_)) {
        out.push_str(&format!("({} lines in all; read on with offset {})\n", lines.len(), shown + 1));
    }
    Ok(if out.is_empty() { "(empty file)".into() } else { out })
}

/// A file's Markdown headings, outside code blocks: where (from 0), how deep, and their words.
fn headings<'a>(lines: &[&'a str]) -> Vec<(usize, usize, &'a str)> {
    let mut found = Vec::new();
    let mut fenced = false;
    for (n, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.starts_with("    ") {
            continue;
        }
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
            let title = trimmed[level..].trim().trim_end_matches('#').trim();
            if !title.is_empty() {
                found.push((n, level, title));
            }
        }
    }
    found
}

/// Headings as a list a bot can pick a section from.
fn outline_of(headings: &[(usize, usize, &str)]) -> String {
    let mut out: String = headings
        .iter()
        .take(MOST_HEADINGS)
        .map(|(line, level, title)| format!("  line {}: {} {title}\n", line + 1, "#".repeat(*level)))
        .collect();
    if headings.len() > MOST_HEADINGS {
        out.push_str(&format!("  … and {} more headings\n", headings.len() - MOST_HEADINGS));
    }
    out
}

/// What a search found in one file.
struct Found {
    path: PathBuf,
    named: bool,
    lines: Vec<(usize, String)>,
    count: usize,
}

/// Files whose name or lines hold `text` (lower case): each with a note's summary and its first
/// few matching lines, files named for it first (stage 37.9). A pointer to what to read, not the
/// reading itself.
pub(crate) fn search(folders: &Folders, dir: &Path, text: &str) -> String {
    let hider = folders.hider();
    let real = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut found: Vec<Found> = Vec::new();
    let mut more = false;
    let mut stack = vec![dir.to_path_buf()];
    let mut files = 0usize;
    'walk: while let Some(here) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&here) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
        for entry in entries {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') || name == "node_modules" || name == "target" {
                continue;
            }
            let Ok(ft) = entry.file_type() else { continue };
            // Never traverse symlinks: prevents escaping workspace roots and symlink cycles.
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if hider.hides(&real.join(path.strip_prefix(dir).unwrap_or(&path))) {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            files += 1;
            if files > 20_000 {
                break 'walk;
            }
            let named = name.to_string_lossy().to_lowercase().contains(text);
            let mut here = Found { path: path.clone(), named, lines: Vec::new(), count: 0 };
            if entry.metadata().is_ok_and(|m| m.len() <= 2_000_000)
                && let Ok(content) = std::fs::read_to_string(&path)
            {
                for (n, line) in content.lines().enumerate() {
                    if line.to_lowercase().contains(text) {
                        here.count += 1;
                        if here.lines.len() < LINES_PER_FILE {
                            let short: String = line.trim().chars().take(160).collect();
                            here.lines.push((n + 1, short));
                        }
                    }
                }
            }
            if here.named || here.count > 0 {
                if found.len() >= MOST_FILES {
                    more = true;
                    break 'walk;
                }
                found.push(here);
            }
        }
    }
    if found.is_empty() {
        return "No matches.".into();
    }
    found.sort_by_key(|f| !f.named);
    let mut out = String::new();
    for f in &found {
        let what = match (f.named, f.count) {
            (true, 0) => "name matches".to_string(),
            (true, n) => format!("name matches, {n} line{}", if n == 1 { "" } else { "s" }),
            (false, n) => format!("{n} line{}", if n == 1 { "" } else { "s" }),
        };
        out.push_str(&format!("{} ({what})", f.path.display()));
        if f.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"))
            && let Some(summary) = summary(&f.path)
        {
            out.push_str(&format!(" — {summary}"));
        }
        out.push('\n');
        for (n, line) in &f.lines {
            out.push_str(&format!("  {n}: {line}\n"));
        }
        if f.count > f.lines.len() {
            out.push_str(&format!("  … {} more\n", f.count - f.lines.len()));
        }
    }
    if more {
        out.push_str(&format!("… more files match than these {MOST_FILES}; narrow the search (more words, or a folder).\n"));
    }
    out
}

/// The `summary:` (or `description:`) line of a note's frontmatter, cut to 160 characters.
fn summary(path: &Path) -> Option<String> {
    let mut head = Vec::new();
    use std::io::Read as _;
    std::fs::File::open(path).ok()?.take(4096).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    let head = head.strip_prefix('\u{feff}').unwrap_or(&head);
    let rest = head.strip_prefix("---\n").or_else(|| head.strip_prefix("---\r\n"))?;
    let front = rest.split("\n---").next().unwrap_or(rest);
    let mut found = None;
    for line in front.lines() {
        for key in ["summary:", "description:"] {
            if let Some(value) = line.strip_prefix(key) {
                let value = value.trim().trim_matches(|c| c == '"' || c == '\'').trim();
                if !value.is_empty() && (key == "summary:" || found.is_none()) {
                    found = Some(value.to_string());
                }
            }
        }
    }
    found.map(|s| cut(&s, 160))
}

/// `text` cut to `most` characters, at a word where it can be, with an ellipsis.
fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_string();
    }
    let short: String = text.chars().take(most).collect();
    let short = match short.rfind(' ') {
        Some(at) if at > most / 2 => &short[..at],
        _ => short.as_str(),
    };
    format!("{}…", short.trim_end_matches([' ', ',', ';', '.', '—', '-']))
}
