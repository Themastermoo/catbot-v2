//! HTTP routes for the `📄 PDFs` Fences box (`POST /rpc/v1/pdfs/create`, `import`, `info`,
//! `page/{n}` PNG renderer via `pdftoppm`, and `text` extraction via `pdf-craft`).

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use asset_bus::AssetKind;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use pdf_craft::{
    PageSize, PdfOptions, PdfTheme, create_pdf_from_markdown, create_pdf_from_office,
    is_office_extension, read_pdf_bytes, read_pdf_file,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::assembly::AssembledHost;

const MAX_IMPORT_BYTES: usize = 100 * 1024 * 1024;

pub fn home() -> Router<Arc<AssembledHost>> {
    shared_routes().route("/rpc/v1/pdfs/{id}/open", post(open_pdf_native))
}

pub fn remote() -> Router<Arc<AssembledHost>> {
    shared_routes()
}

fn shared_routes() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/pdfs", get(list_pdfs))
        .route("/rpc/v1/pdfs/create", post(create_pdf))
        .route(
            "/rpc/v1/pdfs/import",
            post(import_pdf).layer(DefaultBodyLimit::max(140 * 1024 * 1024)),
        )
        .route("/rpc/v1/pdfs/{id}", delete(delete_pdf))
        .route("/rpc/v1/pdfs/{id}/info", get(pdf_info))
        .route("/rpc/v1/pdfs/{id}/page/{page}", get(pdf_page_png))
        .route("/rpc/v1/pdfs/{id}/text", get(pdf_text))
}

async fn delete_pdf(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let rec = host
        .connector_host
        .delete_asset(id)
        .map_err(|e| err_json(StatusCode::NOT_FOUND, e.to_string()))?;
    host.publish("assets.changed", "pdf-craft", json!({ "deleted": id, "filename": rec.filename }));
    Ok(Json(json!({ "ok": true, "deleted": id, "filename": rec.filename })))
}

async fn list_pdfs(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    Json(json!({ "pdfs": host.connector_host.list_pdf_assets(500) }))
}

#[derive(Deserialize)]
struct CreatePdfReq {
    title: Option<String>,
    markdown: Option<String>,
    source_path: Option<String>,
    subtitle: Option<String>,
    author: Option<String>,
    page_size: Option<String>,
    #[serde(default)]
    landscape: bool,
    theme: Option<String>,
}

async fn create_pdf(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<CreatePdfReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let markdown = req.markdown.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let source_path = req.source_path.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if markdown.is_none() && source_path.is_none() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Provide Markdown text or a source file path." })),
        ));
    }

    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            source_path.and_then(|p| {
                PathBuf::from(p)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
            })
        })
        .unwrap_or_else(|| "Document".into());

    let opts = PdfOptions {
        title: title.clone(),
        subtitle: req.subtitle.filter(|s| !s.trim().is_empty()),
        author: req.author.filter(|s| !s.trim().is_empty()).or_else(|| Some("Catbot V2".into())),
        date: Some(chrono::Local::now().format("%Y-%m-%d").to_string()),
        page_size: req.page_size.as_deref().map(PageSize::parse).unwrap_or_default(),
        landscape: req.landscape,
        theme: req.theme.as_deref().map(PdfTheme::parse).unwrap_or_default(),
    };

    let rendered = if let Some(sp) = source_path {
        let p = PathBuf::from(sp);
        if is_office_extension(&p) {
            tokio::task::spawn_blocking(move || create_pdf_from_office(&p))
                .await
                .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
                .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?
        } else {
            let text = tokio::fs::read_to_string(&p)
                .await
                .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("Could not read {}: {e}", p.display())))?;
            tokio::task::spawn_blocking(move || create_pdf_from_markdown(&text, &opts))
                .await
                .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
                .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?
        }
    } else {
        let md = markdown.unwrap_or_default().to_string();
        tokio::task::spawn_blocking(move || create_pdf_from_markdown(&md, &opts))
            .await
            .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?
    };

    let filename = safe_pdf_name(&title);
    let rec = host
        .connector_host
        .store_asset_bytes(
            "pdf-craft".into(),
            AssetKind::Document,
            filename.clone(),
            "application/pdf".into(),
            &rendered.bytes,
            None,
        )
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    host.publish("assets.changed", "pdf-craft", json!({ "asset_id": rec.asset_id, "filename": filename }));

    Ok(Json(json!({
        "ok": true,
        "asset_id": rec.asset_id,
        "filename": rec.filename,
        "page_count": rendered.page_count,
        "size_bytes": rec.size_bytes,
        "engine": rendered.engine,
    })))
}

#[derive(Deserialize)]
struct ImportPdfReq {
    filename: String,
    base64: String,
}

async fn import_pdf(
    State(host): State<Arc<AssembledHost>>,
    Json(req): Json<ImportPdfReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(req.base64.trim())
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, format!("Invalid base64 PDF data: {e}")))?;
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(err_json(StatusCode::PAYLOAD_TOO_LARGE, "PDF exceeds 25 MiB limit.".into()));
    }
    if !bytes.starts_with(b"%PDF-") {
        return Err(err_json(StatusCode::BAD_REQUEST, "Uploaded file is not a valid PDF (%PDF- header missing).".into()));
    }
    let page_count = pdf_craft::reader::quick_page_count(&bytes).max(1);
    let filename = safe_pdf_name(&req.filename);
    let rec = host
        .connector_host
        .store_asset_bytes(
            "pdf-upload".into(),
            AssetKind::Document,
            filename.clone(),
            "application/pdf".into(),
            &bytes,
            None,
        )
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    host.publish("assets.changed", "pdf-craft", json!({ "asset_id": rec.asset_id, "filename": filename }));

    Ok(Json(json!({
        "ok": true,
        "asset_id": rec.asset_id,
        "filename": rec.filename,
        "page_count": page_count,
        "size_bytes": rec.size_bytes,
    })))
}

async fn pdf_info(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (rec, bytes) = host
        .connector_host
        .read_asset_bytes(id)
        .map_err(|e| err_json(StatusCode::NOT_FOUND, e.to_string()))?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(err_json(StatusCode::BAD_REQUEST, "Asset is not a PDF.".into()));
    }
    let filename = rec.filename.clone();
    let parsed = tokio::task::spawn_blocking(move || read_pdf_bytes(&bytes, 1, 1))
        .await
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
    let can_render = has_pdftoppm();
    Ok(Json(json!({
        "asset_id": id,
        "filename": filename,
        "title": parsed.info.title,
        "author": parsed.info.author,
        "page_count": parsed.info.page_count.max(1),
        "size_bytes": parsed.info.size_bytes,
        "can_render_pages": can_render,
    })))
}

async fn pdf_page_png(
    Path((id, page)): Path<(Uuid, usize)>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let page = page.max(1);
    let (_rec, bytes) = host
        .connector_host
        .read_asset_bytes(id)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    if !bytes.starts_with(b"%PDF-") {
        return Err((StatusCode::BAD_REQUEST, "Asset is not a PDF.".into()));
    }
    let png = tokio::task::spawn_blocking(move || render_page_png(&bytes, page))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok((
        [
            (header::CONTENT_TYPE, header::HeaderValue::from_static("image/png")),
            (header::CACHE_CONTROL, header::HeaderValue::from_static("private, max-age=300")),
            (header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff")),
        ],
        png,
    ))
}

#[derive(Deserialize)]
struct TextQuery {
    start_page: Option<usize>,
    end_page: Option<usize>,
}

async fn pdf_text(
    Path(id): Path<Uuid>,
    Query(q): Query<TextQuery>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (rec, bytes) = host
        .connector_host
        .read_asset_bytes(id)
        .map_err(|e| err_json(StatusCode::NOT_FOUND, e.to_string()))?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(err_json(StatusCode::BAD_REQUEST, "Asset is not a PDF.".into()));
    }
    let start = q.start_page.unwrap_or(1).max(1);
    let end = q.end_page.unwrap_or(start + 9).max(start);
    let res = tokio::task::spawn_blocking(move || {
        let tmp = std::env::temp_dir().join(format!("catbot-pdf-read-{}.pdf", Uuid::new_v4()));
        if std::fs::write(&tmp, &bytes).is_ok() {
            let out = read_pdf_file(&tmp, start, end);
            let _ = std::fs::remove_file(&tmp);
            out
        } else {
            read_pdf_bytes(&bytes, start, end)
        }
    })
    .await
    .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;

    Ok(Json(json!({
        "asset_id": id,
        "filename": rec.filename,
        "info": res.info,
        "start_page": res.start_page,
        "end_page": res.end_page,
        "text": res.text,
        "truncated": res.truncated,
    })))
}

async fn open_pdf_native(
    Path(id): Path<Uuid>,
    State(host): State<Arc<AssembledHost>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (rec, bytes) = host
        .connector_host
        .read_asset_bytes(id)
        .map_err(|e| err_json(StatusCode::NOT_FOUND, e.to_string()))?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(err_json(StatusCode::BAD_REQUEST, "Asset is not a PDF.".into()));
    }
    let safe = safe_pdf_name(&rec.filename);
    // Use a non-hidden folder inside $HOME (~/Documents/Catbot PDFs) so sandboxed Snap/Flatpak
    // PDF viewers (e.g. SumatraPDF / PdfCraft snaps, whose /tmp is private and dotfiles are
    // blocked by Snap's `home` interface) can always read the opened file directly.
    let dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join("Documents").join("Catbot PDFs"))
        .unwrap_or_else(|| std::env::temp_dir().join("catbot-v2-pdfs"));
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let path = dir.join(&safe);
    tokio::fs::write(&path, &bytes)
        .await
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let open_path = path.clone();
    tokio::task::spawn_blocking(move || open_file_with_os(&open_path))
        .await
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(json!({ "ok": true, "path": path.to_string_lossy() })))
}

fn open_file_with_os(path: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let res = Command::new("open").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let res = Command::new("cmd").args(["/C", "start", ""]).arg(path).spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let res = Command::new("xdg-open").arg(path).spawn();
    res.map(|_| ()).map_err(|e| format!("Could not launch default PDF viewer: {e}"))
}

fn has_pdftoppm() -> bool {
    Command::new("pdftoppm")
        .arg("-v")
        .output()
        .map(|o| o.status.success() || !o.stderr.is_empty())
        .unwrap_or(false)
}

fn render_page_png(pdf_bytes: &[u8], page: usize) -> Result<Vec<u8>, (StatusCode, String)> {
    let dir = std::env::temp_dir().join(format!("catbot-pdf-page-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let in_pdf = dir.join("doc.pdf");
    let out_prefix = dir.join("page");
    std::fs::write(&in_pdf, pdf_bytes).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let status = Command::new("pdftoppm")
        .arg("-png")
        .arg("-r")
        .arg("144")
        .arg("-f")
        .arg(page.to_string())
        .arg("-l")
        .arg(page.to_string())
        .arg("-singlefile")
        .arg(&in_pdf)
        .arg(&out_prefix)
        .output();

    let result = match status {
        Ok(o) if o.status.success() => {
            let png_path = dir.join("page.png");
            std::fs::read(&png_path).map_err(|e| (StatusCode::NOT_FOUND, format!("Page {page} not found: {e}")))
        }
        Ok(o) => Err((
            StatusCode::BAD_GATEWAY,
            format!("pdftoppm failed: {}", String::from_utf8_lossy(&o.stderr).trim()),
        )),
        Err(e) => Err((StatusCode::SERVICE_UNAVAILABLE, format!("pdftoppm unavailable: {e}"))),
    };
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn safe_pdf_name(raw: &str) -> String {
    let base = PathBuf::from(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("document")
        .to_string();
    let mut cleaned: String = base
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') { c } else { '-' })
        .collect();
    cleaned = cleaned.trim().trim_start_matches('.').to_string();
    if cleaned.is_empty() {
        cleaned = "document".into();
    }
    if !cleaned.to_ascii_lowercase().ends_with(".pdf") {
        cleaned.push_str(".pdf");
    }
    if cleaned.len() > 120 {
        cleaned.truncate(116);
        cleaned.push_str(".pdf");
    }
    cleaned
}

fn err_json(code: StatusCode, msg: String) -> (StatusCode, Json<Value>) {
    (code, Json(json!({ "error": msg })))
}
