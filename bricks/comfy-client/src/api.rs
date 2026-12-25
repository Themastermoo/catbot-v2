//! Talking to ComfyUI. Everything it says is checked before it is used.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use comfy_graph::convert;
use serde_json::{Map, Value, json};

const MAX_DOWNLOAD_BYTES: usize = 100 * 1024 * 1024;
/// Most files kept from one job.
const MOST_FILES: usize = 24;

/// What ComfyUI said about its nodes, and when: it's large, so it's kept a few minutes.
type Described = Option<(String, Instant, Arc<Value>)>;

pub(crate) struct Api {
    pub http: reqwest::Client,
    described: Mutex<Described>,
}

/// ComfyUI at an address.
#[derive(Clone, Copy)]
pub(crate) struct At<'a> {
    pub api: &'a Api,
    pub url: &'a str,
}

impl Api {
    pub fn new(http: reqwest::Client) -> Self {
        Self { http, described: Mutex::default() }
    }
}

impl At<'_> {
    pub async fn object_info(self) -> Result<Arc<Value>, String> {
        if let Some((url, at, info)) = self.api.described.lock().unwrap().clone()
            && url == self.url
            && at.elapsed() < Duration::from_secs(300)
        {
            return Ok(info);
        }
        let info = Arc::new(get(self, "/object_info").await?);
        if !info.is_object() {
            return Err("ComfyUI didn't describe its nodes".into());
        }
        *self.api.described.lock().unwrap() = Some((self.url.into(), Instant::now(), Arc::clone(&info)));
        Ok(info)
    }

    /// Puts a picture into ComfyUI's input folder; the name to give LoadImage.
    pub async fn upload(self, name: &str, bytes: &[u8]) -> Result<String, String> {
        let boundary = format!("catbot{}", uuid::Uuid::new_v4().simple());
        let safe: String = name.chars().map(|c| if c.is_control() || c == '"' { '_' } else { c }).collect();
        let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"{safe}\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
        body.extend(bytes);
        body.extend(format!("\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"overwrite\"\r\n\r\ntrue\r\n--{boundary}--\r\n").as_bytes());
        let resp = self
            .api
            .http
            .post(format!("{}/upload/image", self.url))
            .timeout(Duration::from_secs(120))
            .header("content-type", format!("multipart/form-data; boundary={boundary}"))
            .body(body)
            .send()
            .await
            .map_err(|_| not_open(self.url))?;
        let found: Value = resp.json().await.map_err(|_| "ComfyUI didn't take the picture".to_string())?;
        let file = found["name"].as_str().ok_or("ComfyUI didn't take the picture")?;
        Ok(match found["subfolder"].as_str().filter(|s| !s.is_empty()) {
            Some(sub) => format!("{sub}/{file}"),
            None => file.to_string(),
        })
    }
}

fn not_open(url: &str) -> String {
    format!("ComfyUI isn't answering at {url}: is it running?")
}

pub(crate) async fn get(c: At<'_>, path: &str) -> Result<Value, String> {
    let resp = c.api.http.get(format!("{}{path}", c.url)).timeout(Duration::from_secs(60)).send().await.map_err(|_| not_open(c.url))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(Value::Null);
    }
    if !status.is_success() {
        return Err(format!("ComfyUI said {status}: {}", text.chars().take(300).collect::<String>()));
    }
    serde_json::from_str(&text).map_err(|_| "ComfyUI's answer didn't read".to_string())
}

pub(crate) async fn post(c: At<'_>, path: &str, body: &Value) -> Result<Value, String> {
    let resp = c.api.http.post(format!("{}{path}", c.url)).timeout(Duration::from_secs(60)).json(body).send().await.map_err(|_| not_open(c.url))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    let found: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(refusal(&found).unwrap_or_else(|| format!("ComfyUI said {status}: {}", text.chars().take(300).collect::<String>())));
    }
    Ok(found)
}

/// Why ComfyUI refused a workflow, in words: its own message and each node's complaints.
pub(crate) fn refusal(found: &Value) -> Option<String> {
    let top = found["error"]["message"].as_str()?;
    let mut said = vec![top.to_string()];
    for (id, node) in found["node_errors"].as_object().into_iter().flatten() {
        for e in node["errors"].as_array().into_iter().flatten() {
            let detail = e["details"].as_str().filter(|d| !d.is_empty()).or(e["message"].as_str()).unwrap_or_default();
            said.push(format!("node {id} ({}): {detail}", node["class_type"].as_str().unwrap_or("?")));
        }
    }
    Some(said.join("; "))
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// The person's saved workflows, by name ("portrait", "tests/quick").
pub(crate) async fn workflow_names(c: At<'_>) -> Result<Vec<String>, String> {
    let found = get(c, "/userdata?dir=workflows&recurse=true&split=false&full_info=false").await?;
    let mut names: Vec<String> = found
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().or(v["path"].as_str()))
        .filter(|p| p.ends_with(".json"))
        .map(|p| p.trim_end_matches(".json").to_string())
        .collect();
    names.sort();
    Ok(names)
}

/// A saved workflow, as it's saved.
async fn saved_workflow(c: At<'_>, name: &str) -> Result<Value, String> {
    if name.contains("..") || name.starts_with('/') {
        return Err("that isn't a workflow's name".into());
    }
    let found = get(c, &format!("/userdata/{}", encode(&format!("workflows/{name}.json")))).await?;
    if found.is_null() {
        return Err(format!("ComfyUI has no saved workflow called {name:?} (comfy_workflows lists them)"));
    }
    Ok(found)
}

/// A saved workflow in the form ComfyUI runs.
pub(crate) async fn runnable(c: At<'_>, name: &str) -> Result<Value, String> {
    let saved = saved_workflow(c, name).await?;
    let info = c.object_info().await?;
    convert::to_run_form(&saved, &info).map_err(|e| format!("{name} can't be run as it's saved: {e}"))
}

/// Queues a workflow; its job id.
pub(crate) async fn queue(c: At<'_>, graph: &Value) -> Result<String, String> {
    let made = post(c, "/prompt", &json!({ "prompt": graph, "client_id": "catbot" })).await?;
    if let Some(why) = refusal(&made) {
        return Err(why);
    }
    made["prompt_id"].as_str().map(str::to_string).ok_or_else(|| "ComfyUI didn't queue it".into())
}

/// A file ComfyUI made.
#[derive(Clone, Debug)]
pub(crate) struct Made {
    pub filename: String,
    subfolder: String,
    kind: String,
}

/// Waits for a job: the files it made, or why it failed.
pub(crate) async fn finished(c: At<'_>, job: &str, longest: Duration) -> Result<Vec<Made>, String> {
    let started = Instant::now();
    let mut transient_errors = 0u32;
    let mut last_queue_check = Instant::now();
    loop {
        let history = match get(c, &format!("/history/{job}")).await {
            Ok(h) => {
                transient_errors = 0;
                h
            }
            Err(why) => {
                transient_errors += 1;
                if transient_errors >= 3 || started.elapsed() > longest {
                    return Err(why);
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
        };
        let entry = &history[job];
        let status = &entry["status"];
        if status["status_str"] == "error" {
            let why = status["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|m| m[0] == "execution_error")
                .map(|m| format!("{} ({}): {}", m[1]["node_type"].as_str().unwrap_or("a node"), m[1]["node_id"].as_str().unwrap_or("?"), m[1]["exception_message"].as_str().unwrap_or("it failed").trim()))
                .unwrap_or_else(|| "it failed".into());
            return Err(format!("ComfyUI couldn't finish it: {why}"));
        }
        if status["completed"] == true || status["status_str"] == "success" {
            let mut made = Vec::new();
            for out in entry["outputs"].as_object().into_iter().flat_map(|o| o.values()) {
                for list in out.as_object().into_iter().flat_map(|o| o.values()) {
                    for f in list.as_array().into_iter().flatten() {
                        if let Some(filename) = f["filename"].as_str() {
                            made.push(Made { filename: filename.into(), subfolder: f["subfolder"].as_str().unwrap_or_default().into(), kind: f["type"].as_str().unwrap_or("output").into() });
                        }
                    }
                }
            }
            // Previews only when nothing was saved.
            if made.iter().any(|m| m.kind == "output") {
                made.retain(|m| m.kind == "output");
            }
            made.truncate(MOST_FILES);
            return Ok(made);
        }
        // If the job disappeared from ComfyUI (e.g. cancelled externally or crashed without history),
        // notice instead of polling for the full hour.
        if entry.is_null() && started.elapsed() > Duration::from_secs(60) && last_queue_check.elapsed() > Duration::from_secs(30) {
            last_queue_check = Instant::now();
            if let Ok(q) = get(c, "/queue").await {
                let in_queue = q["queue_running"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .chain(q["queue_pending"].as_array().into_iter().flatten())
                    .any(|item| item[1].as_str() == Some(job));
                if !in_queue {
                    return Err("the job is no longer in ComfyUI's queue or history (it may have been cancelled)".into());
                }
            }
        }
        if started.elapsed() > longest {
            return Err(format!("it's still going after {} minutes; Catbot stopped waiting (it may still finish in ComfyUI)", longest.as_secs() / 60));
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
}

pub(crate) async fn fetch(c: At<'_>, m: &Made) -> Result<Vec<u8>, String> {
    use futures_util::StreamExt;
    let url = format!("{}/view?filename={}&subfolder={}&type={}", c.url, encode(&m.filename), encode(&m.subfolder), encode(&m.kind));
    let resp = c.api.http.get(url).timeout(Duration::from_secs(300)).send().await.map_err(|_| not_open(c.url))?;
    if !resp.status().is_success() {
        return Err(format!("ComfyUI didn't give back {}", m.filename));
    }
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        if out.len().saturating_add(chunk.len()) > MAX_DOWNLOAD_BYTES {
            return Err(format!("{} is too big to save (> {} MB)", m.filename, MAX_DOWNLOAD_BYTES / 1024 / 1024));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub(crate) fn mime_of(name: &str) -> &'static str {
    match name.rsplit('.').next().map(str::to_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("glb") => "model/gltf-binary",
        _ => "application/octet-stream",
    }
}

/// One node type, trimmed for a bot: its inputs' kinds, defaults and (some) choices.
pub(crate) fn node_summary(name: &str, def: &Value) -> Value {
    let mut inputs = Map::new();
    for section in ["required", "optional"] {
        for (input, spec) in def["input"][section].as_object().into_iter().flatten() {
            let mut shown = json!({ "kind": match &spec[0] { Value::Array(_) => json!("COMBO"), other => other.clone() }, "required": section == "required" });
            let choices = spec[0].as_array().or(spec[1]["options"].as_array());
            if let Some(choices) = choices {
                let list: Vec<Value> = choices.iter().take(40).map(|c| if c.is_object() { c["key"].clone() } else { c.clone() }).collect();
                shown["choices"] = json!(list);
                if choices.len() > 40 {
                    shown["moreChoices"] = json!(choices.len() - 40);
                }
            }
            for key in ["default", "min", "max", "tooltip", "forceInput"] {
                if let Some(v) = spec[1].get(key) {
                    shown[key] = v.clone();
                }
            }
            inputs.insert(input.clone(), shown);
        }
    }
    json!({ "name": name, "displayName": def["display_name"], "category": def["category"], "description": def["description"], "inputs": inputs, "outputs": def["output"], "outputNames": def["output_name"], "isOutput": def["output_node"] })
}

/// A workflow in the running form, node by node, with every value whole: a card shows it.
pub(crate) fn outline(graph: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    for (id, node) in graph.as_object().into_iter().flatten() {
        let values: Vec<String> = node["inputs"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| match v.as_array() {
                Some(w) if w.len() == 2 => format!("{k} ← {}", w[0].as_str().unwrap_or("?")),
                _ => {
                    let s = match v {
                        Value::String(s) => format!("{s:?}"),
                        other => other.to_string(),
                    };
                    format!("{k}={s}")
                }
            })
            .collect();
        lines.push(format!("{id} {}: {}", node["class_type"].as_str().unwrap_or("?"), values.join(", ")));
    }
    lines
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_refusals_read() {
        assert_eq!(encode("workflows/my flow.json"), "workflows%2Fmy%20flow.json");
        let said = refusal(&json!({ "error": { "message": "Prompt outputs failed validation" }, "node_errors": { "3": { "class_type": "KSampler", "errors": [{ "message": "Required input is missing", "details": "model" }] } } })).unwrap();
        assert_eq!(said, "Prompt outputs failed validation; node 3 (KSampler): model");
        assert_eq!(mime_of("a.PNG"), "image/png");
    }
}
