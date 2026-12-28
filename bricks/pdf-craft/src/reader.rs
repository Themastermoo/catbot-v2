//! PDF Reader & Text Extractor modeled on `storytold/pdfcraft`'s `pdfcraft-cos` + `pdfcraft-content`.
//!
//! Reads ISO 32000 metadata (`/Title`, `/Author`, `/Subject`, `/Creator`, `/Producer`), counts
//! pages, and extracts text from FlateDecode and uncompressed content streams in pure Rust, with
//! seamless `pdftotext`/`pdfinfo` upgrade for complex CID/ToUnicode/XObject PDFs when installed.

use std::io::Read as _;
use std::path::Path;
use std::process::Command;

use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAX_READ_BYTES: u64 = 40 * 1024 * 1024;
const MAX_OUTPUT_CHARS: usize = 60_000;

#[derive(Debug, Error)]
pub enum ReadError {
    #[error("not a valid PDF file: {0}")]
    InvalidPdf(String),
    #[error("file too large to read ({0} bytes; limit is 40 MiB)")]
    TooLarge(u64),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PdfDocumentInfo {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub page_count: usize,
    pub size_bytes: u64,
    pub engine: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfReadResult {
    pub info: PdfDocumentInfo,
    pub start_page: usize,
    pub end_page: usize,
    pub text: String,
    pub truncated: bool,
}

/// Fast page counter for ISO 32000 PDF bytes (counts `/Type /Page` entries, excluding `/Pages`).
pub fn quick_page_count(bytes: &[u8]) -> usize {
    let text = String::from_utf8_lossy(bytes);
    let mut count = 0usize;
    let mut rest = text.as_ref();
    while let Some(pos) = rest.find("/Type") {
        let after = rest[pos + 5..].trim_start();
        if let Some(after_page) = after.strip_prefix("/Page") {
            let next_byte = after_page.as_bytes().first().copied().unwrap_or(b' ');
            if !next_byte.is_ascii_alphanumeric() {
                count += 1;
            }
        }
        rest = &rest[pos + 5..];
    }
    count
}

/// Reads metadata and extracted text from a PDF file on disk, scoped to `[start_page..=end_page]`.
pub fn read_pdf_file(path: &Path, start_page: usize, end_page: usize) -> Result<PdfReadResult, ReadError> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_READ_BYTES {
        return Err(ReadError::TooLarge(meta.len()));
    }
    let bytes = std::fs::read(path)?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(ReadError::InvalidPdf(format!("{} does not start with %PDF-", path.display())));
    }

    // Prefer poppler's pdftotext/pdfinfo when installed for flawless CMap/CID/ToUnicode extraction,
    // falling back cleanly to our pure-Rust Flate + operator reader.
    if let Some(poppler) = try_read_with_poppler(path, meta.len(), start_page, end_page) {
        return Ok(poppler);
    }

    read_pdf_bytes(&bytes, start_page, end_page)
}

/// Pure-Rust PDF metadata and content-stream text reader.
pub fn read_pdf_bytes(bytes: &[u8], start_page: usize, end_page: usize) -> Result<PdfReadResult, ReadError> {
    if !bytes.starts_with(b"%PDF-") {
        return Err(ReadError::InvalidPdf("missing %PDF- header".into()));
    }
    let lossy = String::from_utf8_lossy(bytes);
    let pages_text = extract_streams_text(bytes);
    let detected_pages = quick_page_count(bytes).max(pages_text.len()).max(1);

    let start = start_page.max(1).min(detected_pages);
    let end = end_page.max(start).min(detected_pages);

    let info = PdfDocumentInfo {
        title: find_info_string(&lossy, "/Title"),
        author: find_info_string(&lossy, "/Author"),
        subject: find_info_string(&lossy, "/Subject"),
        creator: find_info_string(&lossy, "/Creator"),
        producer: find_info_string(&lossy, "/Producer"),
        page_count: detected_pages,
        size_bytes: bytes.len() as u64,
        engine: "pdf-craft-rust".into(),
    };

    let mut combined = String::new();
    for (idx, chunk) in pages_text.iter().enumerate() {
        let pno = idx + 1;
        if pno < start || pno > end {
            continue;
        }
        if !combined.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str(&format!("--- Page {pno} ---\n"));
        combined.push_str(chunk.trim());
    }
    let (text, truncated) = clip_output(combined);
    Ok(PdfReadResult {
        info,
        start_page: start,
        end_page: end,
        text,
        truncated,
    })
}

fn try_read_with_poppler(path: &Path, size_bytes: u64, start_page: usize, end_page: usize) -> Option<PdfReadResult> {
    let mut info = PdfDocumentInfo {
        size_bytes,
        engine: "pdftotext".into(),
        ..Default::default()
    };

    if let Ok(out) = Command::new("pdfinfo").arg(path).output()
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some((k, v)) = line.split_once(':') {
                let val = v.trim();
                if val.is_empty() {
                    continue;
                }
                match k.trim() {
                    "Title" => info.title = Some(val.to_string()),
                    "Author" => info.author = Some(val.to_string()),
                    "Subject" => info.subject = Some(val.to_string()),
                    "Creator" => info.creator = Some(val.to_string()),
                    "Producer" => info.producer = Some(val.to_string()),
                    "Pages" => {
                        if let Ok(n) = val.parse::<usize>() {
                            info.page_count = n;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let start = start_page.max(1);
    let end = if info.page_count > 0 {
        end_page.max(start).min(info.page_count)
    } else {
        end_page.max(start)
    };

    let out = Command::new("pdftotext")
        .arg("-f")
        .arg(start.to_string())
        .arg("-l")
        .arg(end.to_string())
        .arg("-layout")
        .arg(path)
        .arg("-")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }

    let raw = String::from_utf8_lossy(&out.stdout).to_string();
    let pages: Vec<&str> = raw.split('\u{000c}').collect();
    if info.page_count == 0 {
        info.page_count = pages.iter().filter(|p| !p.trim().is_empty()).count().max(1);
    }
    let mut formatted = String::new();
    for (idx, chunk) in pages.iter().enumerate() {
        let t = chunk.trim();
        if t.is_empty() {
            continue;
        }
        if !formatted.is_empty() {
            formatted.push_str("\n\n");
        }
        formatted.push_str(&format!("--- Page {} ---\n{t}", start + idx));
    }
    let (text, truncated) = clip_output(formatted);
    let final_end = end.min(info.page_count.max(1));
    Some(PdfReadResult {
        info,
        start_page: start,
        end_page: final_end,
        text,
        truncated,
    })
}

fn clip_output(s: String) -> (String, bool) {
    if s.len() <= MAX_OUTPUT_CHARS {
        return (s, false);
    }
    let mut end = MAX_OUTPUT_CHARS;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    (format!("{}\n\n[… output trimmed to fit context; request a narrower page range …]", &s[..end]), true)
}

fn find_info_string(lossy: &str, key: &str) -> Option<String> {
    let idx = lossy.find(key)?;
    let rest = lossy[idx + key.len()..].trim_start();
    if !rest.starts_with('(') {
        return None;
    }
    let (decoded, _) = decode_pdf_literal(rest.as_bytes(), 0)?;
    let trimmed = decoded.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn extract_streams_text(bytes: &[u8]) -> Vec<String> {
    let mut pages = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = find_subslice(&bytes[pos..], b"stream") {
        let s_pos = pos + rel;
        // Skip "endstream"
        if s_pos >= 3 && &bytes[s_pos - 3..s_pos] == b"end" {
            pos = s_pos + 6;
            continue;
        }
        // Inspect dictionary right before stream for /FlateDecode
        let dict_start = s_pos.saturating_sub(256);
        let header_slice = &bytes[dict_start..s_pos];
        let is_flate = find_subslice(header_slice, b"/FlateDecode").is_some();

        let mut data_start = s_pos + 6;
        if bytes.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if bytes.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let Some(end_rel) = find_subslice(&bytes[data_start..], b"endstream") else {
            break;
        };
        let raw_stream = &bytes[data_start..data_start + end_rel];
        let trimmed = raw_stream
            .strip_suffix(b"\r\n")
            .or_else(|| raw_stream.strip_suffix(b"\n"))
            .unwrap_or(raw_stream);

        let decoded: Option<Vec<u8>> = if is_flate {
            let mut z = ZlibDecoder::new(trimmed);
            let mut out = Vec::new();
            z.read_to_end(&mut out).ok().map(|_| out)
        } else {
            Some(trimmed.to_vec())
        };

        if let Some(content) = decoded {
            let extracted = extract_text_operators(&content);
            if !extracted.trim().is_empty() {
                pages.push(extracted);
            }
        }
        pos = data_start + end_rel + 9;
    }
    pages
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Walks a PDF content stream extracting `Tj` and `TJ` text literals inside `BT ... ET` blocks.
fn extract_text_operators(stream: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    let mut in_text = false;
    while i < stream.len() {
        if !in_text {
            if stream[i..].starts_with(b"BT")
                && (i == 0 || stream[i - 1].is_ascii_whitespace())
                && stream.get(i + 2).is_none_or(u8::is_ascii_whitespace)
            {
                in_text = true;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if stream[i..].starts_with(b"ET")
            && (i == 0 || stream[i - 1].is_ascii_whitespace())
            && stream.get(i + 2).is_none_or(u8::is_ascii_whitespace)
        {
            in_text = false;
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            i += 2;
            continue;
        }
        if stream[i] == b'('
            && let Some((txt, next)) = decode_pdf_literal(stream, i)
        {
            out.push_str(&txt);
            i = next;
            continue;
        }
        i += 1;
    }
    out
}

fn decode_pdf_literal(data: &[u8], start: usize) -> Option<(String, usize)> {
    if data.get(start) != Some(&b'(') {
        return None;
    }
    let mut out = String::new();
    let mut i = start + 1;
    let mut depth = 1usize;
    while i < data.len() {
        match data[i] {
            b'\\' if i + 1 < data.len() => {
                i += 1;
                match data[i] {
                    b'n' => { out.push('\n'); i += 1; }
                    b'r' => { out.push('\r'); i += 1; }
                    b't' => { out.push('\t'); i += 1; }
                    b'(' => { out.push('('); i += 1; }
                    b')' => { out.push(')'); i += 1; }
                    b'\\' => { out.push('\\'); i += 1; }
                    b'0'..=b'7' => {
                        let mut val = (data[i] - b'0') as u32;
                        i += 1;
                        for _ in 0..2 {
                            if i < data.len() && (b'0'..=b'7').contains(&data[i]) {
                                val = (val << 3) | (data[i] - b'0') as u32;
                                i += 1;
                            } else {
                                break;
                            }
                        }
                        out.push(winansi_to_char(val as u8));
                    }
                    other => { out.push(other as char); i += 1; }
                }
            }
            b'(' => { depth += 1; out.push('('); i += 1; }
            b')' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some((out, i));
                }
                out.push(')');
            }
            b => { out.push(winansi_to_char(b)); i += 1; }
        }
    }
    None
}

fn winansi_to_char(b: u8) -> char {
    match b {
        0x80 => '€',
        0x85 => '…',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x99 => '™',
        _ => b as char,
    }
}
