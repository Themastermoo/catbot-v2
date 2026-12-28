//! Pure-Rust ISO 32000 PDF Creator modeled on `storytold/pdfcraft`'s `pdfcraft-create`.
//!
//! Features:
//! - Linear $O(N)$ page tree accumulation (`Pages` builder writing `/Kids` once at `finish()`).
//! - Flate-compressed page content streams (`FlateDecode`).
//! - Proportional Adobe Standard Type1 Helvetica / Times / Courier width metrics for accurate wrap.
//! - WinAnsi encoding with graceful Unicode normalization (smart quotes, em/en dashes, bullets,
//!   arrows, box-drawing, checkmarks, ellipses) so Markdown prose renders cleanly without garbling.
//! - Full Markdown layout engine: title header, H1–H4 headings, inline **bold** / *italic* / `code`,
//!   bullet & numbered lists, shaded Markdown tables, fenced code blocks, blockquotes, rules,
//!   explicit page breaks, and running headers + `Page X of Y` footers.
//! - Optional headless LibreOffice conversion (`soffice --headless --convert-to pdf`) for
//!   `.docx`, `.odt`, `.xlsx`, `.pptx`, `.rtf`, `.html` files when installed.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::Command;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// US Letter in points (612 × 792 pt), matching `pdfcraft_create::LETTER`.
pub const LETTER: (f64, f64) = (612.0, 792.0);
/// ISO A4 in points (595.28 × 841.89 pt).
pub const A4: (f64, f64) = (595.28, 841.89);
/// US Legal in points (612 × 1008 pt).
pub const LEGAL: (f64, f64) = (612.0, 1008.0);

pub const OFFICE_EXTENSIONS: &[&str] = &["docx", "doc", "odt", "rtf", "xlsx", "xls", "ods", "pptx", "ppt", "odp", "html", "htm"];

#[derive(Debug, Error)]
pub enum CreateError {
    #[error("invalid PDF input: {0}")]
    Invalid(String),
    #[error("office conversion failed: {0}")]
    Office(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PageSize {
    #[default]
    Letter,
    A4,
    Legal,
}

impl PageSize {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "a4" => Self::A4,
            "legal" => Self::Legal,
            _ => Self::Letter,
        }
    }

    pub fn dimensions(self, landscape: bool) -> (f64, f64) {
        let (w, h) = match self {
            Self::Letter => LETTER,
            Self::A4 => A4,
            Self::Legal => LEGAL,
        };
        if landscape { (h, w) } else { (w, h) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PdfTheme {
    /// Clean modern sans-serif with slate/teal accents.
    #[default]
    Clean,
    /// Classic publication serif (Times) with deep navy/slate accents.
    Classic,
    /// Minimal high-contrast monochrome print styling.
    Minimal,
}

impl PdfTheme {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "classic" | "serif" | "academic" => Self::Classic,
            "minimal" | "mono" | "plain" => Self::Minimal,
            _ => Self::Clean,
        }
    }

    fn palette(self) -> Palette {
        match self {
            Self::Clean => Palette {
                accent: (0.05, 0.56, 0.52),      // Catbot teal
                heading: (0.09, 0.14, 0.22),     // Deep slate
                body: (0.16, 0.20, 0.27),        // Charcoal
                muted: (0.42, 0.48, 0.56),       // Cool gray
                rule: (0.82, 0.86, 0.90),        // Soft hairline
                tint: (0.95, 0.97, 0.99),        // Light slate wash
                table_head: (0.11, 0.17, 0.26),  // Dark slate header
                table_head_fg: (0.98, 0.99, 1.0),
                code_bg: (0.94, 0.96, 0.98),
                use_serif: false,
            },
            Self::Classic => Palette {
                accent: (0.16, 0.26, 0.45),      // Classic ink navy
                heading: (0.10, 0.14, 0.22),
                body: (0.12, 0.12, 0.14),
                muted: (0.40, 0.42, 0.46),
                rule: (0.78, 0.80, 0.84),
                tint: (0.96, 0.96, 0.98),
                table_head: (0.16, 0.24, 0.38),
                table_head_fg: (1.0, 1.0, 1.0),
                code_bg: (0.95, 0.95, 0.96),
                use_serif: true,
            },
            Self::Minimal => Palette {
                accent: (0.18, 0.18, 0.18),
                heading: (0.05, 0.05, 0.05),
                body: (0.10, 0.10, 0.10),
                muted: (0.42, 0.42, 0.42),
                rule: (0.80, 0.80, 0.80),
                tint: (0.96, 0.96, 0.96),
                table_head: (0.18, 0.18, 0.18),
                table_head_fg: (1.0, 1.0, 1.0),
                code_bg: (0.95, 0.95, 0.95),
                use_serif: false,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct PdfOptions {
    pub title: String,
    pub subtitle: Option<String>,
    pub author: Option<String>,
    pub date: Option<String>,
    pub page_size: PageSize,
    pub landscape: bool,
    pub theme: PdfTheme,
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            title: "Document".into(),
            subtitle: None,
            author: Some("Catbot V2".into()),
            date: Some(chrono::Local::now().format("%Y-%m-%d").to_string()),
            page_size: PageSize::Letter,
            landscape: false,
            theme: PdfTheme::Clean,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenderedPdf {
    pub bytes: Vec<u8>,
    pub page_count: usize,
    pub engine: &'static str,
}

#[derive(Clone, Copy)]
struct Palette {
    accent: (f64, f64, f64),
    heading: (f64, f64, f64),
    body: (f64, f64, f64),
    muted: (f64, f64, f64),
    rule: (f64, f64, f64),
    tint: (f64, f64, f64),
    table_head: (f64, f64, f64),
    table_head_fg: (f64, f64, f64),
    code_bg: (f64, f64, f64),
    use_serif: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FontKey {
    Regular,     // F1: Helvetica or Times-Roman
    Bold,        // F2: Helvetica-Bold or Times-Bold
    Italic,      // F3: Helvetica-Oblique or Times-Italic
    Mono,        // F4: Courier
    MonoBold,    // F5: Courier-Bold
}

impl FontKey {
    fn pdf_name(self) -> &'static str {
        match self {
            Self::Regular => "/F1",
            Self::Bold => "/F2",
            Self::Italic => "/F3",
            Self::Mono => "/F4",
            Self::MonoBold => "/F5",
        }
    }

    fn is_mono(self) -> bool {
        matches!(self, Self::Mono | Self::MonoBold)
    }
}

/// Checks if a file extension should route through headless LibreOffice conversion.
pub fn is_office_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| OFFICE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Converts an Office or HTML document to PDF using headless LibreOffice (`soffice`),
/// modeled on `pdfcraft-create`'s `office.rs`.
pub fn create_pdf_from_office(source: &Path) -> Result<RenderedPdf, CreateError> {
    if !source.is_file() {
        return Err(CreateError::Invalid(format!("file not found: {}", source.display())));
    }
    let bin = ["soffice", "libreoffice"]
        .into_iter()
        .find(|b| Command::new(b).arg("--version").output().map(|o| o.status.success()).unwrap_or(false))
        .ok_or_else(|| CreateError::Office("LibreOffice (soffice) is not installed on this computer.".into()))?;

    let tmp_dir = std::env::temp_dir().join(format!("catbot-pdf-office-{}", uuid::Uuid::new_v4()));
    let profile_dir = tmp_dir.join("profile");
    std::fs::create_dir_all(&profile_dir)?;

    let out = Command::new(bin)
        .arg(format!("-env:UserInstallation=file://{}", profile_dir.display()))
        .arg("--headless")
        .arg("--norestore")
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(&tmp_dir)
        .arg(source)
        .output();

    let result = match out {
        Ok(o) if o.status.success() => {
            let stem = source.file_stem().and_then(|s| s.to_str()).unwrap_or("output");
            let expected = tmp_dir.join(format!("{stem}.pdf"));
            let pdf_path = if expected.is_file() {
                expected
            } else {
                std::fs::read_dir(&tmp_dir)?
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .find(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("pdf")))
                    .ok_or_else(|| CreateError::Office("LibreOffice finished without writing a PDF.".into()))?
            };
            let bytes = std::fs::read(pdf_path)?;
            let page_count = crate::reader::quick_page_count(&bytes).max(1);
            Ok(RenderedPdf { bytes, page_count, engine: "libreoffice" })
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            Err(CreateError::Office(format!("LibreOffice exited with {}: {}", o.status, err.trim())))
        }
        Err(e) => Err(CreateError::Office(format!("failed to start LibreOffice: {e}"))),
    };

    let _ = std::fs::remove_dir_all(&tmp_dir);
    result
}

/// Renders Markdown (or plain text) into a cleanly typeset, Flate-compressed ISO 32000 PDF.
pub fn create_pdf_from_markdown(markdown: &str, opts: &PdfOptions) -> Result<RenderedPdf, CreateError> {
    let cleaned = strip_yaml_frontmatter(markdown);
    if cleaned.trim().is_empty() && opts.title.trim().is_empty() {
        return Err(CreateError::Invalid("Markdown content and title are both empty.".into()));
    }
    let blocks = parse_markdown(cleaned);
    let (page_w, page_h) = opts.page_size.dimensions(opts.landscape);
    let pal = opts.theme.palette();

    let mut composer = Composer::new(page_w, page_h, pal, opts.clone());
    composer.render_document_header(&blocks);
    composer.render_blocks(&blocks);
    let pages = composer.finish_pages();
    let page_count = pages.len();
    let bytes = serialize_pdf(page_w, page_h, &pages, opts, pal.use_serif)?;

    Ok(RenderedPdf {
        bytes,
        page_count,
        engine: "pdf-craft-rust",
    })
}

fn strip_yaml_frontmatter(src: &str) -> &str {
    let trimmed = src.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---\n").or_else(|| trimmed.strip_prefix("---\r\n"))
        && let Some(end) = rest.find("\n---")
    {
        let after = &rest[end + 4..];
        if let Some(after_nl) = after.strip_prefix('\n').or_else(|| after.strip_prefix("\r\n")) {
            return after_nl;
        }
    }
    trimmed
}

// ── Markdown block & inline parser ──────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Block {
    Heading { level: u8, text: String },
    Paragraph(String),
    BulletItem { indent: usize, marker: String, text: String },
    Blockquote(Vec<String>),
    CodeFence { lang: String, lines: Vec<String> },
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
    Rule,
    PageBreak,
}

#[derive(Debug, Clone)]
struct Span {
    text: String,
    font: FontKey,
    code_box: bool,
}

fn parse_markdown(src: &str) -> Vec<Block> {
    let lines: Vec<&str> = src.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Explicit page break
        if trimmed == "\u{000c}" || trimmed.eq_ignore_ascii_case("<!-- pagebreak -->") || trimmed == "\\pagebreak" {
            blocks.push(Block::PageBreak);
            i += 1;
            continue;
        }

        // Fenced code block
        if let Some(fence_rest) = trimmed.strip_prefix("```").or_else(|| trimmed.strip_prefix("~~~")) {
            let fence = if trimmed.starts_with("```") { "```" } else { "~~~" };
            let lang = fence_rest.trim().to_string();
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with(fence) {
                code_lines.push(lines[i].replace('\t', "    "));
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            blocks.push(Block::CodeFence { lang, lines: code_lines });
            continue;
        }

        // Horizontal rule
        if is_horizontal_rule(trimmed) {
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }

        // ATX Heading (# .. ####)
        if let Some((level, text)) = parse_heading(trimmed) {
            blocks.push(Block::Heading { level, text });
            i += 1;
            continue;
        }

        // Markdown Table (header row + separator row with ---)
        if trimmed.contains('|') && i + 1 < lines.len() && is_table_separator(lines[i + 1].trim()) {
            let headers = split_table_row(trimmed);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() {
                let r = lines[i].trim();
                if r.is_empty() || !r.contains('|') {
                    break;
                }
                rows.push(split_table_row(r));
                i += 1;
            }
            blocks.push(Block::Table { headers, rows });
            continue;
        }

        // Blockquote
        if trimmed.starts_with('>') {
            let mut q = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if let Some(rest) = t.strip_prefix('>') {
                    q.push(rest.trim_start().to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::Blockquote(q));
            continue;
        }

        // Bullet or numbered list item
        if let Some((indent, marker, text)) = parse_list_item(raw) {
            let mut full = text;
            i += 1;
            // Absorb wrapped continuation lines belonging to this list item
            while i < lines.len() {
                let next = lines[i];
                let nt = next.trim();
                if nt.is_empty()
                    || parse_list_item(next).is_some()
                    || parse_heading(nt).is_some()
                    || nt.starts_with("```")
                    || nt.starts_with('>')
                    || is_horizontal_rule(nt)
                {
                    break;
                }
                if next.starts_with("  ") || next.starts_with('\t') {
                    full.push(' ');
                    full.push_str(nt);
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::BulletItem { indent, marker, text: full });
            continue;
        }

        // Paragraph (combine consecutive non-structural lines)
        let mut para = Vec::new();
        while i < lines.len() {
            let cur = lines[i];
            let ct = cur.trim();
            if ct.is_empty()
                || parse_heading(ct).is_some()
                || ct.starts_with("```")
                || ct.starts_with("~~~")
                || ct.starts_with('>')
                || is_horizontal_rule(ct)
                || parse_list_item(cur).is_some()
                || (ct.contains('|') && i + 1 < lines.len() && is_table_separator(lines[i + 1].trim()))
            {
                break;
            }
            para.push(ct);
            i += 1;
        }
        if !para.is_empty() {
            blocks.push(Block::Paragraph(para.join(" ")));
        } else {
            i += 1;
        }
    }

    blocks
}

fn is_horizontal_rule(s: &str) -> bool {
    let stripped: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if stripped.len() < 3 {
        return false;
    }
    stripped.chars().all(|c| c == '-')
        || stripped.chars().all(|c| c == '*')
        || stripped.chars().all(|c| c == '_')
}

fn parse_heading(s: &str) -> Option<(u8, String)> {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = s[hashes..].strip_prefix(' ')?;
    let cleaned = rest.trim().trim_end_matches('#').trim();
    if cleaned.is_empty() {
        return None;
    }
    Some((hashes.min(4) as u8, cleaned.to_string()))
}

fn is_table_separator(s: &str) -> bool {
    let cells = split_table_row(s);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim().trim_matches(':');
            t.len() >= 2 && t.chars().all(|ch| ch == '-')
        })
}

fn split_table_row(s: &str) -> Vec<String> {
    let trimmed = s.trim().trim_matches('|');
    trimmed.split('|').map(|c| c.trim().to_string()).collect()
}

fn parse_list_item(raw: &str) -> Option<(usize, String, String)> {
    let spaces = raw.chars().take_while(|&c| c == ' ' || c == '\t').map(|c| if c == '\t' { 4 } else { 1 }).sum::<usize>();
    let t = raw.trim_start();
    // Checkbox lists (- [ ] / - [x])
    if let Some(rest) = t.strip_prefix("- [x] ").or_else(|| t.strip_prefix("- [X] ")) {
        return Some((spaces / 2, "[x]".into(), rest.trim().into()));
    }
    if let Some(rest) = t.strip_prefix("- [ ] ") {
        return Some((spaces / 2, "[ ]".into(), rest.trim().into()));
    }
    // Bullet lists
    if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
        return Some((spaces / 2, "•".into(), rest.trim().into()));
    }
    // Ordered lists (1. / 2) )
    let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits <= 4 {
        let after = &t[digits..];
        if let Some(rest) = after.strip_prefix(". ").or_else(|| after.strip_prefix(") ")) {
            return Some((spaces / 2, format!("{}.", &t[..digits]), rest.trim().into()));
        }
    }
    None
}

/// Parses inline Markdown (`**bold**`, `*italic*`, `` `code` ``, `[label](url)`, `[[wikilink]]`)
/// into styled spans.
fn parse_inline(text: &str, base_font: FontKey) -> Vec<Span> {
    let normalized = strip_links_to_text(text);
    let chars: Vec<char> = normalized.chars().collect();
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut i = 0;

    let flush = |buf: &mut String, font: FontKey, code_box: bool, out: &mut Vec<Span>| {
        if !buf.is_empty() {
            out.push(Span { text: std::mem::take(buf), font, code_box });
        }
    };

    while i < chars.len() {
        // Inline code: `...`
        if chars[i] == '`'
            && let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '`')
        {
            flush(&mut buf, base_font, false, &mut spans);
            let inner: String = chars[i + 1..end].iter().collect();
            if !inner.is_empty() {
                spans.push(Span { text: inner, font: FontKey::Mono, code_box: true });
            }
            i = end + 1;
            continue;
        }
        // Bold: **...** or __...__
        if i + 1 < chars.len()
            && ((chars[i] == '*' && chars[i + 1] == '*') || (chars[i] == '_' && chars[i + 1] == '_'))
        {
            let delim = chars[i];
            if let Some(end) = (i + 2..chars.len().saturating_sub(1)).find(|&j| chars[j] == delim && chars[j + 1] == delim) {
                flush(&mut buf, base_font, false, &mut spans);
                let inner: String = chars[i + 2..end].iter().collect();
                if !inner.is_empty() {
                    spans.push(Span { text: inner, font: FontKey::Bold, code_box: false });
                }
                i = end + 2;
                continue;
            }
        }
        // Italic: *...*
        if chars[i] == '*'
            && i + 1 < chars.len()
            && !chars[i + 1].is_whitespace()
            && let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '*')
        {
            flush(&mut buf, base_font, false, &mut spans);
            let inner: String = chars[i + 1..end].iter().collect();
            if !inner.is_empty() {
                spans.push(Span { text: inner, font: FontKey::Italic, code_box: false });
            }
            i = end + 1;
            continue;
        }
        buf.push(chars[i]);
        i += 1;
    }
    flush(&mut buf, base_font, false, &mut spans);
    if spans.is_empty() {
        spans.push(Span { text: String::new(), font: base_font, code_box: false });
    }
    spans
}

fn strip_links_to_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Obsidian wikilink [[Target|Alias]] or [[Target]]
        if bytes[i..].starts_with(b"[[")
            && let Some(close) = input[i + 2..].find("]]")
        {
            let inner = &input[i + 2..i + 2 + close];
            let shown = inner.split('|').next_back().unwrap_or(inner);
            out.push_str(shown);
            i += close + 4;
            continue;
        }
        // Markdown link [label](url)
        if bytes[i] == b'['
            && let Some(mid) = input[i + 1..].find("](")
        {
            let label = &input[i + 1..i + 1 + mid];
            let url_start = i + 1 + mid + 2;
            if let Some(end) = input[url_start..].find(')') {
                out.push_str(label);
                i = url_start + end + 1;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ── Proportional font metrics & WinAnsi encoding ────────────────────────────────────────────

fn char_width_em(ch: char, font: FontKey) -> f64 {
    if font.is_mono() {
        return 0.60;
    }
    let scale = if font == FontKey::Bold { 1.05 } else { 1.0 };
    let base = match ch {
        ' ' => 0.278,
        '!' | '|' | 'i' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '`' => 0.278,
        'f' | 'j' | 'r' | 't' | '(' | ')' | '[' | ']' | '{' | '}' | '-' | '/' | '\\' => 0.333,
        '"' => 0.355,
        's' | 'c' | 'k' | 'v' | 'x' | 'y' | 'z' | 'J' => 0.500,
        'w' | 'W' | 'm' | 'M' | '@' | '%' | '&' | '—' => 0.833,
        'a'..='z' | '0'..='9' | '?' | '=' | '+' | '*' | '$' => 0.556,
        'A'..='Z' => 0.680,
        '•' | '–' => 0.500,
        _ => 0.560,
    };
    base * scale
}

fn text_width(text: &str, font: FontKey, size: f64) -> f64 {
    text.chars().map(|c| char_width_em(c, font)).sum::<f64>() * size
}

/// Converts a Rust UTF-8 string into a WinAnsi-encoded PDF literal string `(...)`,
/// translating common typographic Unicode characters cleanly instead of dropping them.
fn pdf_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    out.push('(');
    for ch in text.chars() {
        match ch {
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\\' => out.push_str("\\\\"),
            '\r' | '\n' => out.push(' '),
            '\t' => out.push_str("    "),
            // Direct WinAnsi single-byte equivalents (octal escaped for pure ASCII PDF stream)
            '€' => out.push_str("\\200"),
            '…' => out.push_str("\\205"),
            '‘' => out.push_str("\\221"),
            '’' => out.push_str("\\222"),
            '“' => out.push_str("\\223"),
            '”' => out.push_str("\\224"),
            '•' => out.push_str("\\225"),
            '–' => out.push_str("\\226"),
            '—' => out.push_str("\\227"),
            '™' => out.push_str("\\231"),
            '°' => out.push_str("\\260"),
            '±' => out.push_str("\\261"),
            '·' => out.push_str("\\267"),
            '×' => out.push_str("\\327"),
            '÷' => out.push_str("\\367"),
            // Clean ASCII fallbacks for arrows, checkmarks, box-drawing
            '→' | '⇒' => out.push_str("->"),
            '←' | '⇐' => out.push_str("<-"),
            '↔' => out.push_str("<->"),
            '≤' => out.push_str("<="),
            '≥' => out.push_str(">="),
            '≠' => out.push_str("!="),
            '≈' => out.push_str("~="),
            '✓' | '✔' | '✅' => out.push_str("[ok]"),
            '✗' | '✘' | '❌' => out.push_str("[x]"),
            '★' | '☆' => out.push('*'),
            '─' | '━' => out.push('-'),
            '│' | '┃' => out.push('|'),
            '\u{00A0}' => out.push(' '),
            c if (0x20..=0x7E).contains(&(c as u32)) => out.push(c),
            c if (0xA0..=0xFF).contains(&(c as u32)) => {
                let _ = write!(out, "\\{:03o}", c as u32);
            }
            _ => out.push(' '),
        }
    }
    out.push(')');
    out
}

/// Word-wraps styled spans into lines fitting within `max_width` points.
fn wrap_spans(spans: &[Span], size: f64, max_width: f64) -> Vec<Vec<Span>> {
    let mut lines: Vec<Vec<Span>> = Vec::new();
    let mut current: Vec<Span> = Vec::new();
    let mut cur_w = 0.0_f64;

    for sp in spans {
        // Split preserving spaces as word tokens
        let mut word = String::new();
        let flush_token = |tok: &str, lines: &mut Vec<Vec<Span>>, current: &mut Vec<Span>, cur_w: &mut f64| {
            if tok.is_empty() {
                return;
            }
            let pad = if sp.code_box { 4.0 } else { 0.0 };
            let tw = text_width(tok, sp.font, size) + pad;
            if *cur_w > 0.0 && *cur_w + tw > max_width {
                let trimmed = tok.trim_start();
                if !trimmed.is_empty() {
                    lines.push(std::mem::take(current));
                    *cur_w = 0.0;
                    let trimmed_w = text_width(trimmed, sp.font, size) + pad;
                    current.push(Span { text: trimmed.to_string(), font: sp.font, code_box: sp.code_box });
                    *cur_w = trimmed_w;
                }
                return;
            }
            // Hard-break an individual super-long token (e.g. a long URL or file path)
            if *cur_w == 0.0 && tw > max_width {
                let mut chunk = String::new();
                let mut cw = 0.0;
                for ch in tok.chars() {
                    let w = char_width_em(ch, sp.font) * size;
                    if cw > 0.0 && cw + w > max_width {
                        lines.push(vec![Span { text: std::mem::take(&mut chunk), font: sp.font, code_box: sp.code_box }]);
                        cw = 0.0;
                    }
                    chunk.push(ch);
                    cw += w;
                }
                if !chunk.is_empty() {
                    current.push(Span { text: chunk, font: sp.font, code_box: sp.code_box });
                    *cur_w = cw;
                }
                return;
            }
            if let Some(last) = current.last_mut()
                && last.font == sp.font
                && last.code_box == sp.code_box
            {
                last.text.push_str(tok);
            } else {
                current.push(Span { text: tok.to_string(), font: sp.font, code_box: sp.code_box });
            }
            *cur_w += tw;
        };

        for ch in sp.text.chars() {
            if ch.is_whitespace() {
                word.push(' ');
                flush_token(&word, &mut lines, &mut current, &mut cur_w);
                word.clear();
            } else {
                word.push(ch);
            }
        }
        flush_token(&word, &mut lines, &mut current, &mut cur_w);
    }

    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }
    lines
}

fn wrap_plain(text: &str, font: FontKey, size: f64, max_width: f64) -> Vec<String> {
    let sp = [Span { text: text.to_string(), font, code_box: false }];
    wrap_spans(&sp, size, max_width)
        .into_iter()
        .map(|l| l.into_iter().map(|s| s.text).collect::<String>().trim_end().to_string())
        .collect()
}

// ── Page composer ───────────────────────────────────────────────────────────────────────────

struct Composer {
    w: f64,
    h: f64,
    margin_x: f64,
    margin_top: f64,
    margin_bottom: f64,
    y: f64,
    pal: Palette,
    opts: PdfOptions,
    pages: Vec<String>,
    buf: String,
    has_cover_header: bool,
}

impl Composer {
    fn new(w: f64, h: f64, pal: Palette, opts: PdfOptions) -> Self {
        let margin_x = 52.0;
        let margin_top = 56.0;
        let margin_bottom = 52.0;
        Self {
            w,
            h,
            margin_x,
            margin_top,
            margin_bottom,
            y: h - margin_top,
            pal,
            opts,
            pages: Vec::new(),
            buf: String::with_capacity(4096),
            has_cover_header: false,
        }
    }

    fn content_width(&self) -> f64 {
        self.w - 2.0 * self.margin_x
    }

    fn ensure_space(&mut self, needed: f64) {
        if self.y - needed < self.margin_bottom {
            self.new_page();
        }
    }

    fn new_page(&mut self) {
        let finished = std::mem::take(&mut self.buf);
        self.pages.push(finished);
        self.y = self.h - self.margin_top;
    }

    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64, rgb: (f64, f64, f64)) {
        let _ = writeln!(self.buf, "{:.3} {:.3} {:.3} rg {:.2} {:.2} {:.2} {:.2} re f", rgb.0, rgb.1, rgb.2, x, y, w, h);
    }

    fn stroke_rect(&mut self, x: f64, y: f64, w: f64, h: f64, rgb: (f64, f64, f64), width: f64) {
        let _ = writeln!(
            self.buf,
            "{:.2} w {:.3} {:.3} {:.3} RG {:.2} {:.2} {:.2} {:.2} re S",
            width, rgb.0, rgb.1, rgb.2, x, y, w, h
        );
    }

    fn draw_line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, rgb: (f64, f64, f64), width: f64) {
        let _ = writeln!(
            self.buf,
            "{:.2} w {:.3} {:.3} {:.3} RG {:.2} {:.2} m {:.2} {:.2} l S",
            width, rgb.0, rgb.1, rgb.2, x1, y1, x2, y2
        );
    }

    fn draw_text(&mut self, x: f64, baseline_y: f64, text: &str, font: FontKey, size: f64, rgb: (f64, f64, f64)) {
        if text.is_empty() {
            return;
        }
        let _ = writeln!(
            self.buf,
            "BT {} {:.2} Tf {:.3} {:.3} {:.3} rg 1 0 0 1 {:.2} {:.2} Tm {} Tj ET",
            font.pdf_name(),
            size,
            rgb.0,
            rgb.1,
            rgb.2,
            x,
            baseline_y,
            pdf_literal(text)
        );
    }

    fn draw_span_line(&mut self, x_start: f64, baseline_y: f64, line: &[Span], size: f64, color: (f64, f64, f64)) {
        let mut x = x_start;
        for sp in line {
            if sp.text.is_empty() {
                continue;
            }
            let w = text_width(&sp.text, sp.font, size);
            if sp.code_box {
                self.fill_rect(x - 1.5, baseline_y - 2.5, w + 3.0, size + 2.5, self.pal.code_bg);
                self.draw_text(x, baseline_y, &sp.text, sp.font, size * 0.92, self.pal.heading);
                x += w + 3.0;
            } else {
                self.draw_text(x, baseline_y, &sp.text, sp.font, size, color);
                x += w;
            }
        }
    }

    fn render_document_header(&mut self, blocks: &[Block]) {
        let title = self.opts.title.trim().to_string();
        if title.is_empty() {
            return;
        }
        // Skip duplicate top banner if the markdown already opens with the exact same H1 and no subtitle
        let first_is_same_h1 = matches!(blocks.first(), Some(Block::Heading { level: 1, text }) if text.trim().eq_ignore_ascii_case(&title));
        if first_is_same_h1 && self.opts.subtitle.is_none() {
            // Still draw accent bar at very top of page 1
            self.fill_rect(self.margin_x, self.h - 32.0, 44.0, 3.0, self.pal.accent);
            self.has_cover_header = true;
            return;
        }

        self.has_cover_header = true;
        // Accent bar
        self.fill_rect(self.margin_x, self.y + 8.0, 48.0, 3.5, self.pal.accent);
        self.y -= 10.0;

        let cw = self.content_width();
        let title_lines = wrap_plain(&title, FontKey::Bold, 22.0, cw);
        for line in title_lines {
            self.draw_text(self.margin_x, self.y - 16.0, &line, FontKey::Bold, 22.0, self.pal.heading);
            self.y -= 27.0;
        }
        if let Some(sub) = self.opts.subtitle.clone().filter(|s| !s.trim().is_empty()) {
            for line in wrap_plain(sub.trim(), FontKey::Italic, 11.5, cw) {
                self.draw_text(self.margin_x, self.y - 10.0, &line, FontKey::Italic, 11.5, self.pal.muted);
                self.y -= 15.5;
            }
        }
        let mut meta_parts = Vec::new();
        if let Some(a) = self.opts.author.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            meta_parts.push(a.to_string());
        }
        if let Some(d) = self.opts.date.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            meta_parts.push(d.to_string());
        }
        if !meta_parts.is_empty() {
            let meta = meta_parts.join("  •  ");
            self.draw_text(self.margin_x, self.y - 10.0, &meta, FontKey::Regular, 9.5, self.pal.muted);
            self.y -= 16.0;
        }
        self.y -= 4.0;
        self.draw_line(self.margin_x, self.y, self.w - self.margin_x, self.y, self.pal.rule, 0.8);
        self.y -= 16.0;
    }

    fn render_blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            match block {
                Block::PageBreak => {
                    if !self.buf.is_empty() {
                        self.new_page();
                    }
                }
                Block::Rule => {
                    self.ensure_space(18.0);
                    self.y -= 6.0;
                    self.draw_line(self.margin_x, self.y, self.w - self.margin_x, self.y, self.pal.rule, 0.75);
                    self.y -= 12.0;
                }
                Block::Heading { level, text } => {
                    let (size, lead, space_before, space_after, rule) = match level {
                        1 => (17.5, 22.0, 14.0, 8.0, true),
                        2 => (14.0, 18.5, 13.0, 6.0, true),
                        3 => (11.8, 15.5, 10.0, 4.0, false),
                        _ => (10.5, 14.0, 8.0, 3.0, false),
                    };
                    let cw = self.content_width();
                    let clean = strip_links_to_text(text).replace("**", "").replace('`', "");
                    let lines = wrap_plain(&clean, FontKey::Bold, size, cw);
                    // Keep heading together with at least 2 body lines below it
                    self.ensure_space(space_before + lines.len() as f64 * lead + 34.0);
                    if self.y < self.h - self.margin_top - 4.0 {
                        self.y -= space_before;
                    }
                    let color = if *level == 1 { self.pal.heading } else if *level == 2 { self.pal.accent } else { self.pal.heading };
                    for line in lines {
                        self.draw_text(self.margin_x, self.y - size * 0.82, &line, FontKey::Bold, size, color);
                        self.y -= lead;
                    }
                    if rule {
                        self.draw_line(self.margin_x, self.y + 2.0, self.w - self.margin_x, self.y + 2.0, self.pal.rule, 0.5);
                        self.y -= 3.0;
                    }
                    self.y -= space_after;
                }
                Block::Paragraph(text) => {
                    let size = 10.2;
                    let lead = 14.8;
                    let spans = parse_inline(text, FontKey::Regular);
                    let wrapped = wrap_spans(&spans, size, self.content_width());
                    for line in wrapped {
                        self.ensure_space(lead);
                        self.draw_span_line(self.margin_x, self.y - size * 0.82, &line, size, self.pal.body);
                        self.y -= lead;
                    }
                    self.y -= 6.5;
                }
                Block::BulletItem { indent, marker, text } => {
                    let size = 10.1;
                    let lead = 14.4;
                    let x_marker = self.margin_x + 8.0 + (*indent as f64 * 14.0);
                    let x_text = x_marker + (marker.len() as f64 * 5.2).max(12.0);
                    let avail = (self.w - self.margin_x - x_text).max(120.0);
                    let spans = parse_inline(text, FontKey::Regular);
                    let wrapped = wrap_spans(&spans, size, avail);
                    for (idx, line) in wrapped.iter().enumerate() {
                        self.ensure_space(lead);
                        if idx == 0 {
                            self.draw_text(x_marker, self.y - size * 0.82, marker, FontKey::Bold, size, self.pal.accent);
                        }
                        self.draw_span_line(x_text, self.y - size * 0.82, line, size, self.pal.body);
                        self.y -= lead;
                    }
                    self.y -= 2.5;
                }
                Block::Blockquote(qlines) => {
                    let size = 9.8;
                    let lead = 14.2;
                    let pad = 10.0;
                    let joined = qlines.join(" ");
                    let spans = parse_inline(&joined, FontKey::Italic);
                    let wrapped = wrap_spans(&spans, size, self.content_width() - pad * 2.0 - 4.0);
                    let box_h = wrapped.len() as f64 * lead + 12.0;
                    self.ensure_space(box_h + 6.0);
                    let top_y = self.y;
                    self.fill_rect(self.margin_x, top_y - box_h, self.content_width(), box_h, self.pal.tint);
                    self.fill_rect(self.margin_x, top_y - box_h, 3.0, box_h, self.pal.accent);
                    self.y -= 6.0;
                    for line in wrapped {
                        self.draw_span_line(self.margin_x + pad + 2.0, self.y - size * 0.82, &line, size, self.pal.muted);
                        self.y -= lead;
                    }
                    self.y = top_y - box_h - 8.0;
                }
                Block::CodeFence { lang, lines } => {
                    let size = 8.4;
                    let lead = 11.4;
                    let cw = self.content_width();
                    let inner_w = cw - 16.0;
                    let mut wrapped_lines = Vec::new();
                    for raw in lines {
                        if raw.is_empty() {
                            wrapped_lines.push(String::new());
                        } else {
                            wrapped_lines.extend(wrap_plain(raw, FontKey::Mono, size, inner_w));
                        }
                    }
                    // Render in page-fitting chunks so giant code blocks still paginate cleanly
                    let mut idx = 0;
                    let mut first_chunk = true;
                    while idx < wrapped_lines.len() {
                        let header_h = if first_chunk && !lang.is_empty() { 14.0 } else { 0.0 };
                        let avail_h = (self.y - self.margin_bottom - 14.0 - header_h).max(lead * 2.0);
                        let max_rows = ((avail_h / lead).floor() as usize).max(1);
                        let take = (wrapped_lines.len() - idx).min(max_rows);
                        let chunk = &wrapped_lines[idx..idx + take];
                        let box_h = header_h + chunk.len() as f64 * lead + 12.0;
                        if self.y - box_h < self.margin_bottom {
                            self.new_page();
                            continue;
                        }
                        let top_y = self.y;
                        self.fill_rect(self.margin_x, top_y - box_h, cw, box_h, self.pal.code_bg);
                        self.stroke_rect(self.margin_x, top_y - box_h, cw, box_h, self.pal.rule, 0.5);
                        self.y -= 6.0;
                        if first_chunk && !lang.is_empty() {
                            self.draw_text(self.margin_x + 8.0, self.y - 8.0, &lang.to_ascii_uppercase(), FontKey::MonoBold, 7.5, self.pal.muted);
                            self.y -= header_h;
                        }
                        for line in chunk {
                            self.draw_text(self.margin_x + 8.0, self.y - size * 0.85, line, FontKey::Mono, size, self.pal.heading);
                            self.y -= lead;
                        }
                        self.y = top_y - box_h - 8.0;
                        idx += take;
                        first_chunk = false;
                    }
                }
                Block::Table { headers, rows } => {
                    self.render_table(headers, rows);
                }
            }
        }
    }

    fn render_table(&mut self, headers: &[String], rows: &[Vec<String>]) {
        let cols = headers.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
        if cols == 0 {
            return;
        }
        let cw = self.content_width();
        let col_w = cw / cols as f64;
        let pad_x = 6.0;
        let pad_y = 5.0;
        let size = 9.0;
        let lead = 12.4;

        let draw_row = |composer: &mut Self, cells: &[String], is_header: bool, shaded: bool| {
            let wrapped: Vec<Vec<String>> = (0..cols)
                .map(|c| {
                    let txt = cells.get(c).map(String::as_str).unwrap_or("");
                    let clean = strip_links_to_text(txt).replace("**", "").replace('`', "");
                    wrap_plain(&clean, if is_header { FontKey::Bold } else { FontKey::Regular }, size, (col_w - 2.0 * pad_x).max(24.0))
                })
                .collect();
            let max_lines = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
            let row_h = max_lines as f64 * lead + 2.0 * pad_y;
            composer.ensure_space(row_h + 2.0);
            let top_y = composer.y;
            if is_header {
                composer.fill_rect(composer.margin_x, top_y - row_h, cw, row_h, composer.pal.table_head);
            } else if shaded {
                composer.fill_rect(composer.margin_x, top_y - row_h, cw, row_h, composer.pal.tint);
            }
            composer.stroke_rect(composer.margin_x, top_y - row_h, cw, row_h, composer.pal.rule, 0.45);
            for (c, cell_lines) in wrapped.iter().enumerate() {
                let x = composer.margin_x + c as f64 * col_w;
                if c > 0 {
                    composer.draw_line(x, top_y, x, top_y - row_h, composer.pal.rule, 0.45);
                }
                let mut cy = top_y - pad_y;
                for line in cell_lines {
                    let fg = if is_header { composer.pal.table_head_fg } else { composer.pal.body };
                    let fk = if is_header { FontKey::Bold } else { FontKey::Regular };
                    composer.draw_text(x + pad_x, cy - size * 0.82, line, fk, size, fg);
                    cy -= lead;
                }
            }
            composer.y = top_y - row_h;
        };

        draw_row(self, headers, true, false);
        for (idx, row) in rows.iter().enumerate() {
            draw_row(self, row, false, idx % 2 == 1);
        }
        self.y -= 10.0;
    }

    fn finish_pages(mut self) -> Vec<String> {
        if !self.buf.is_empty() || self.pages.is_empty() {
            self.pages.push(std::mem::take(&mut self.buf));
        }
        let total = self.pages.len();
        let title = self.opts.title.trim().to_string();
        for (i, page) in self.pages.iter_mut().enumerate() {
            let num = i + 1;
            let mut chrome = String::new();
            // Running header on pages 2+ (or page 1 if no cover header)
            if (!self.has_cover_header || num > 1) && !title.is_empty() {
                let _ = writeln!(
                    chrome,
                    "BT /F1 8.0 Tf {:.3} {:.3} {:.3} rg 1 0 0 1 {:.2} {:.2} Tm {} Tj ET",
                    self.pal.muted.0,
                    self.pal.muted.1,
                    self.pal.muted.2,
                    self.margin_x,
                    self.h - 28.0,
                    pdf_literal(&title)
                );
                let _ = writeln!(
                    chrome,
                    "0.4 w {:.3} {:.3} {:.3} RG {:.2} {:.2} m {:.2} {:.2} l S",
                    self.pal.rule.0,
                    self.pal.rule.1,
                    self.pal.rule.2,
                    self.margin_x,
                    self.h - 34.0,
                    self.w - self.margin_x,
                    self.h - 34.0
                );
            }
            // Footer line + Page X of Y
            let _ = writeln!(
                chrome,
                "0.4 w {:.3} {:.3} {:.3} RG {:.2} {:.2} m {:.2} {:.2} l S",
                self.pal.rule.0,
                self.pal.rule.1,
                self.pal.rule.2,
                self.margin_x,
                34.0,
                self.w - self.margin_x,
                34.0
            );
            let footer_right = format!("Page {num} of {total}");
            let rw = text_width(&footer_right, FontKey::Regular, 8.2);
            let _ = writeln!(
                chrome,
                "BT /F1 8.2 Tf {:.3} {:.3} {:.3} rg 1 0 0 1 {:.2} 22.0 Tm {} Tj ET",
                self.pal.muted.0,
                self.pal.muted.1,
                self.pal.muted.2,
                self.w - self.margin_x - rw,
                pdf_literal(&footer_right)
            );
            if let Some(a) = self.opts.author.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let _ = writeln!(
                    chrome,
                    "BT /F1 8.2 Tf {:.3} {:.3} {:.3} rg 1 0 0 1 {:.2} 22.0 Tm {} Tj ET",
                    self.pal.muted.0,
                    self.pal.muted.1,
                    self.pal.muted.2,
                    self.margin_x,
                    pdf_literal(a)
                );
            }
            page.push_str(&chrome);
        }
        self.pages
    }
}

// ── ISO 32000 PDF 1.4 serializer (PdfCraft-style linear Pages + Flate streams) ──────────────

fn serialize_pdf(w: f64, h: f64, pages: &[String], opts: &PdfOptions, use_serif: bool) -> Result<Vec<u8>, CreateError> {
    // Object numbering:
    // 1 = Catalog
    // 2 = Pages tree
    // 3..7 = Fonts F1..F5
    // 8 = Info dict
    // 9.. = Pairs of (Page dict, FlateDecode Content stream)
    let mut objects: Vec<(usize, Vec<u8>)> = Vec::with_capacity(8 + pages.len() * 2);

    let (f1, f2, f3) = if use_serif {
        ("Times-Roman", "Times-Bold", "Times-Italic")
    } else {
        ("Helvetica", "Helvetica-Bold", "Helvetica-Oblique")
    };
    let font_defs = [
        (3, f1),
        (4, f2),
        (5, f3),
        (6, "Courier"),
        (7, "Courier-Bold"),
    ];

    let mut page_refs = Vec::with_capacity(pages.len());
    let mut page_objs = Vec::with_capacity(pages.len() * 2);
    let mut next_id = 9usize;

    for content in pages {
        let page_id = next_id;
        let stream_id = next_id + 1;
        next_id += 2;
        page_refs.push(format!("{page_id} 0 R"));

        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(content.as_bytes())?;
        let compressed = enc.finish()?;

        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.2} {h:.2}] \
             /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R /F4 6 0 R /F5 7 0 R >> >> \
             /Contents {stream_id} 0 R >>"
        );
        page_objs.push((page_id, page_dict.into_bytes()));

        let mut stream_obj = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", compressed.len()).into_bytes();
        stream_obj.extend_from_slice(&compressed);
        stream_obj.extend_from_slice(b"\nendstream");
        page_objs.push((stream_id, stream_obj));
    }

    objects.push((1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()));
    objects.push((
        2,
        format!("<< /Type /Pages /Count {} /Kids [{}] >>", pages.len(), page_refs.join(" ")).into_bytes(),
    ));
    for (id, base) in font_defs {
        objects.push((
            id,
            format!("<< /Type /Font /Subtype /Type1 /BaseFont /{base} /Encoding /WinAnsiEncoding >>").into_bytes(),
        ));
    }

    let info_title = pdf_literal(opts.title.trim());
    let info_author = pdf_literal(opts.author.as_deref().unwrap_or("Catbot V2"));
    let info = format!(
        "<< /Title {info_title} /Author {info_author} \
         /Creator (Catbot V2 pdf-craft) \
         /Producer (Catbot V2 pdf-craft — modeled on storytold/pdfcraft) >>"
    );
    objects.push((8, info.into_bytes()));
    objects.extend(page_objs);
    objects.sort_by_key(|(id, _)| *id);

    let mut out = Vec::with_capacity(8192);
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets = vec![0usize; next_id];
    for (id, body) in &objects {
        offsets[*id] = out.len();
        let _ = writeln!(out, "{id} 0 obj");
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }

    let xref_pos = out.len();
    let _ = writeln!(out, "xref\n0 {next_id}");
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        let _ = writeln!(out, "{off:010} 00000 n ");
    }
    let _ = write!(
        out,
        "trailer\n<< /Size {next_id} /Root 1 0 R /Info 8 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n"
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_valid_multipage_markdown_pdf_with_tables_and_code() {
        let md = r#"---
type: project
summary: test frontmatter
---
# Factory Rust Study

An exploration of a **factory game** that teaches *Rust* using `ownership` and `borrowing`.

> Good design makes ownership visual and physical.

## Core Mechanics

- **Conveyors** move `Owned<Item>` values from belt to belt.
- **Splitters** demonstrate `&T` shared borrows vs `&mut T` exclusive access.

| Concept | Game Mechanic | Difficulty |
| --- | --- | --- |
| Ownership | Single-slot conveyor | Easy |
| Borrowing | Optical sensor tap | Medium |
| Lifetimes | Timed power rail | Hard |

```rust
fn main() {
    let ore = String::from("iron");
    println!("Smelting {ore}");
}
```
"#;
        let opts = PdfOptions {
            title: "Factory Rust Study".into(),
            subtitle: Some("Design & Pedagogy Analysis".into()),
            author: Some("Gamewright".into()),
            date: Some("2026-12-28".into()),
            page_size: PageSize::Letter,
            landscape: false,
            theme: PdfTheme::Clean,
        };
        let rendered = create_pdf_from_markdown(md, &opts).unwrap();
        assert!(rendered.bytes.starts_with(b"%PDF-1.4\n"));
        assert!(rendered.bytes.ends_with(b"%%EOF\n"));
        assert!(rendered.page_count >= 1);

        // Verify our pure-Rust reader can round-trip our generated PDF!
        let read = crate::reader::read_pdf_bytes(&rendered.bytes, 1, 10).unwrap();
        assert_eq!(read.info.page_count, rendered.page_count);
        assert!(read.text.contains("Factory Rust Study"));
        assert!(read.text.contains("Conveyors"));
        assert!(read.text.contains("Ownership"));

        // Verify external file reader (poppler pdftotext/pdfinfo when installed, or Rust fallback)
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("factory-rust.pdf");
        std::fs::write(&path, &rendered.bytes).unwrap();
        let disk = crate::reader::read_pdf_file(&path, 1, 10).unwrap();
        assert_eq!(disk.info.page_count, rendered.page_count);
        assert_eq!(disk.info.title.as_deref(), Some("Factory Rust Study"));
        assert!(disk.text.contains("Factory Rust Study"));
        assert!(disk.text.contains("Conveyors"));
    }
}
