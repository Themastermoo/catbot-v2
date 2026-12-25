//! Talking to Composio.

use std::time::Duration;

use reqwest::Method;
use serde_json::Value;

pub(crate) struct Api {
    pub http: reqwest::Client,
    pub base: String,
}

/// Names that go into a path: Composio's own are letters, digits, `_` and `-`.
pub(crate) fn plain(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 200 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(format!("{name:?} isn't a name Composio uses"));
    }
    Ok(name.into())
}

impl Api {
    pub async fn call(&self, key: &str, method: Method, path: &str, query: &[(&str, &str)], body: Option<Value>) -> Result<Value, String> {
        let mut req = self.http.request(method, format!("{}{path}", self.base)).query(query).timeout(Duration::from_secs(120)).header("x-api-key", key);
        if let Some(body) = body {
            req = req.json(&body);
        }
        let resp = req.send().await.map_err(|e| format!("couldn't reach Composio: {}", e.without_url()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let found: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if matches!(status.as_u16(), 401 | 403) {
            return Err("Composio didn't accept the key (it's the project key from API Keys, starting ak_)".into());
        }
        if !status.is_success() {
            let said = found["error"]["message"].as_str().or(found["message"].as_str()).map(str::to_string).unwrap_or_else(|| text.chars().take(200).collect());
            return Err(format!("Composio said {status}: {said}"));
        }
        Ok(found)
    }

    /// Every page of a list.
    pub async fn all(&self, key: &str, path: &str, query: &[(&str, &str)]) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..10 {
            let mut query = query.to_vec();
            if let Some(c) = &cursor {
                query.push(("cursor", c));
            }
            let page = self.call(key, Method::GET, path, &query, None).await?;
            out.extend(page["items"].as_array().cloned().unwrap_or_default());
            cursor = page["next_cursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }
}
