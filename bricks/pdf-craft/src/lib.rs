//! Pure-Rust PDF Creator & Reader brick (`pdf.craft/v1`) for Catbot V2 bots.
//!
//! Architecture modeled on [`storytold/pdfcraft`](https://github.com/storytold/pdfcraft)
//! (MIT OR Apache-2.0):
//! - `creator`: `Pages` accumulator ($O(N)$ `/Kids` tree), Flate-compressed ISO 32000 content
//!   streams, proportional Type1 font wrapping, rich Markdown typesetting (cover header, headings,
//!   inline bold/italic/code, lists, shaded tables, code fences, blockquotes, running footers),
//!   plus headless LibreOffice conversion for Office/HTML files when installed.
//! - `reader`: Pure-Rust ISO 32000 metadata & Flate content-stream text extractor with automatic
//!   `pdftotext` / `pdfinfo` fallback for CID/ToUnicode fonts, paginated for safe LLM context.
//! - `tools`: `ToolProviderPort` exposing `pdf_create` and `pdf_read` to every Catbot V2 bot,
//!   publishing generated PDFs directly onto the Asset Bus so they appear clickable in chat.

pub mod creator;
pub mod reader;
pub mod tools;

pub use creator::{
    A4, CreateError, LEGAL, LETTER, PageSize, PdfOptions, PdfTheme, RenderedPdf,
    create_pdf_from_markdown, create_pdf_from_office, is_office_extension,
};
pub use reader::{PdfDocumentInfo, PdfReadResult, ReadError, read_pdf_bytes, read_pdf_file};
pub use tools::{KeepPdf, PdfToolProvider};

pub const CONTRACT: &str = "pdf.craft/v1";
