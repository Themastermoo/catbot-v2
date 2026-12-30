//! Pure-Rust async client for Firefox's built-in Marionette protocol over loopback TCP.
//!
//! Wire format: `<byte_length>:<utf8_json>` where requests are `[0, msg_id, command, params]`
//! and responses are `[1, msg_id, error_or_null, result_or_null]`.

use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const IO_TIMEOUT: Duration = Duration::from_secs(20);
const NAV_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(Debug, Error)]
pub enum MarionetteError {
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("timed out waiting for Firefox")]
    Timeout,
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("firefox error: {0}")]
    Remote(String),
}

pub struct MarionetteClient {
    stream: TcpStream,
    next_id: u64,
    session_id: String,
    pub protocol_version: u64,
}

impl MarionetteClient {
    /// Connects to a listening Marionette port, reads the greeting, and starts a WebDriver session.
    pub async fn connect(port: u16) -> Result<Self, MarionetteError> {
        let addr = format!("127.0.0.1:{port}");
        let stream = timeout(Duration::from_secs(5), TcpStream::connect(&addr))
            .await
            .map_err(|_| MarionetteError::Timeout)?
            .map_err(|e| MarionetteError::Connect(e.to_string()))?;
        let _ = stream.set_nodelay(true);

        let mut client = Self {
            stream,
            next_id: 1,
            session_id: String::new(),
            protocol_version: 3,
        };

        let greeting = client.read_packet(IO_TIMEOUT).await?;
        if let Some(v) = greeting.get("marionetteProtocol").and_then(Value::as_u64) {
            client.protocol_version = v;
        }

        let session = client
            .call(
                "WebDriver:NewSession",
                json!({
                    "capabilities": {
                        "acceptInsecureCerts": true,
                        "pageLoadStrategy": "eager"
                    }
                }),
                IO_TIMEOUT,
            )
            .await?;

        client.session_id = session
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();

        // Set reasonable script & page load timeouts so bots don't hang forever on sluggish sites.
        let _ = client
            .call(
                "WebDriver:SetTimeouts",
                json!({ "pageLoad": 25_000, "script": 12_000, "implicit": 0 }),
                IO_TIMEOUT,
            )
            .await;

        Ok(client)
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub async fn call(
        &mut self,
        command: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value, MarionetteError> {
        let msg_id = self.next_id;
        self.next_id += 1;

        let payload = serde_json::to_string(&json!([0, msg_id, command, params]))
            .map_err(|e| MarionetteError::Protocol(e.to_string()))?;
        let wire = format!("{}:{payload}", payload.len());

        timeout(limit, self.stream.write_all(wire.as_bytes()))
            .await
            .map_err(|_| MarionetteError::Timeout)??;
        timeout(limit, self.stream.flush())
            .await
            .map_err(|_| MarionetteError::Timeout)??;

        loop {
            let reply = self.read_packet(limit).await?;
            let Some(arr) = reply.as_array() else {
                return Err(MarionetteError::Protocol(format!(
                    "expected array packet, got {reply}"
                )));
            };
            if arr.len() < 4 {
                return Err(MarionetteError::Protocol(format!(
                    "short packet ({} items)",
                    arr.len()
                )));
            }
            let kind = arr[0].as_u64().unwrap_or(0);
            let reply_id = arr[1].as_u64().unwrap_or(0);
            if kind != 1 || reply_id != msg_id {
                continue;
            }
            if !arr[2].is_null() {
                let err_msg = arr[2]
                    .get("message")
                    .and_then(Value::as_str)
                    .or_else(|| arr[2].get("error").and_then(Value::as_str))
                    .map(str::to_string)
                    .unwrap_or_else(|| arr[2].to_string());
                return Err(MarionetteError::Remote(err_msg));
            }
            return Ok(arr[3].clone());
        }
    }

    async fn read_packet(&mut self, limit: Duration) -> Result<Value, MarionetteError> {
        let mut len_buf = Vec::with_capacity(16);
        let mut byte = [0u8; 1];
        loop {
            timeout(limit, self.stream.read_exact(&mut byte))
                .await
                .map_err(|_| MarionetteError::Timeout)??;
            if byte[0] == b':' {
                break;
            }
            if !byte[0].is_ascii_digit() || len_buf.len() > 12 {
                return Err(MarionetteError::Protocol(
                    "invalid packet length prefix".into(),
                ));
            }
            len_buf.push(byte[0]);
        }
        let length: usize = std::str::from_utf8(&len_buf)
            .map_err(|e| MarionetteError::Protocol(e.to_string()))?
            .parse()
            .map_err(|e| MarionetteError::Protocol(format!("bad length: {e}")))?;

        if length > 64 * 1024 * 1024 {
            return Err(MarionetteError::Protocol(format!(
                "packet too large ({length} bytes)"
            )));
        }

        let mut body = vec![0u8; length];
        timeout(limit, self.stream.read_exact(&mut body))
            .await
            .map_err(|_| MarionetteError::Timeout)??;
        serde_json::from_slice(&body).map_err(|e| MarionetteError::Protocol(e.to_string()))
    }

    pub async fn navigate(&mut self, url: &str) -> Result<(), MarionetteError> {
        self.call("WebDriver:Navigate", json!({ "url": url }), NAV_TIMEOUT)
            .await?;
        Ok(())
    }

    pub async fn back(&mut self) -> Result<(), MarionetteError> {
        self.call("WebDriver:Back", json!({}), NAV_TIMEOUT).await?;
        Ok(())
    }

    pub async fn forward(&mut self) -> Result<(), MarionetteError> {
        self.call("WebDriver:Forward", json!({}), NAV_TIMEOUT)
            .await?;
        Ok(())
    }

    pub async fn reload(&mut self) -> Result<(), MarionetteError> {
        self.call("WebDriver:Refresh", json!({}), NAV_TIMEOUT)
            .await?;
        Ok(())
    }

    pub async fn current_url(&mut self) -> Result<String, MarionetteError> {
        let v = self
            .call("WebDriver:GetCurrentURL", json!({}), IO_TIMEOUT)
            .await?;
        Ok(v.get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    pub async fn title(&mut self) -> Result<String, MarionetteError> {
        let v = self
            .call("WebDriver:GetTitle", json!({}), IO_TIMEOUT)
            .await?;
        Ok(v.get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    pub async fn window_handle(&mut self) -> Result<String, MarionetteError> {
        let v = self
            .call("WebDriver:GetWindowHandle", json!({}), IO_TIMEOUT)
            .await?;
        Ok(v.get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    pub async fn window_handles(&mut self) -> Result<Vec<String>, MarionetteError> {
        let v = self
            .call("WebDriver:GetWindowHandles", json!({}), IO_TIMEOUT)
            .await?;
        let arr = v
            .as_array()
            .or_else(|| v.get("value").and_then(Value::as_array));
        Ok(arr
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default())
    }

    pub async fn new_tab(&mut self) -> Result<String, MarionetteError> {
        let v = self
            .call(
                "WebDriver:NewWindow",
                json!({ "type": "tab", "focus": true }),
                IO_TIMEOUT,
            )
            .await?;
        let handle = v
            .get("handle")
            .and_then(Value::as_str)
            .or_else(|| v.get("value").and_then(|x| x.get("handle")).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string();
        if !handle.is_empty() {
            self.switch_to_window(&handle).await?;
        }
        Ok(handle)
    }

    pub async fn switch_to_window(&mut self, handle: &str) -> Result<(), MarionetteError> {
        self.call(
            "WebDriver:SwitchToWindow",
            json!({ "handle": handle, "focus": true }),
            IO_TIMEOUT,
        )
        .await?;
        Ok(())
    }

    pub async fn close_window(&mut self) -> Result<Vec<String>, MarionetteError> {
        let v = self
            .call("WebDriver:CloseWindow", json!({}), IO_TIMEOUT)
            .await?;
        let arr = v
            .as_array()
            .or_else(|| v.get("value").and_then(Value::as_array));
        Ok(arr
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default())
    }

    pub async fn set_window_size(&mut self, width: u32, height: u32) -> Result<(), MarionetteError> {
        let w = width.clamp(360, 2560);
        let h = height.clamp(280, 1800);
        self.call(
            "WebDriver:SetWindowRect",
            json!({ "width": w, "height": h }),
            IO_TIMEOUT,
        )
        .await?;
        Ok(())
    }

    pub async fn take_screenshot(&mut self) -> Result<Vec<u8>, MarionetteError> {
        let v = self
            .call(
                "WebDriver:TakeScreenshot",
                json!({ "full": false, "hash": false }),
                IO_TIMEOUT,
            )
            .await?;
        let b64 = v
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| MarionetteError::Protocol("screenshot missing base64 value".into()))?;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| MarionetteError::Protocol(format!("bad base64 screenshot: {e}")))
    }

    pub async fn execute_script(&mut self, script: &str, args: Vec<Value>) -> Result<Value, MarionetteError> {
        let v = self
            .call(
                "WebDriver:ExecuteScript",
                json!({ "script": script, "args": args }),
                IO_TIMEOUT,
            )
            .await?;
        Ok(v.get("value").cloned().unwrap_or(Value::Null))
    }

    pub async fn pointer_click(
        &mut self,
        x: i32,
        y: i32,
        button: u32,
        double: bool,
    ) -> Result<(), MarionetteError> {
        let mut actions = vec![
            json!({ "type": "pointerMove", "duration": 0, "origin": "viewport", "x": x, "y": y }),
            json!({ "type": "pointerDown", "button": button }),
            json!({ "type": "pointerUp", "button": button }),
        ];
        if double {
            actions.push(json!({ "type": "pause", "duration": 40 }));
            actions.push(json!({ "type": "pointerDown", "button": button }));
            actions.push(json!({ "type": "pointerUp", "button": button }));
        }
        self.call(
            "WebDriver:PerformActions",
            json!({
                "actions": [{
                    "type": "pointer",
                    "id": "catbot_mouse",
                    "parameters": { "pointerType": "mouse" },
                    "actions": actions
                }]
            }),
            IO_TIMEOUT,
        )
        .await?;
        let _ = self.call("WebDriver:ReleaseActions", json!({}), IO_TIMEOUT).await;
        Ok(())
    }

    pub async fn wheel_scroll(
        &mut self,
        x: i32,
        y: i32,
        delta_x: i32,
        delta_y: i32,
    ) -> Result<(), MarionetteError> {
        self.call(
            "WebDriver:PerformActions",
            json!({
                "actions": [{
                    "type": "wheel",
                    "id": "catbot_wheel",
                    "actions": [{
                        "type": "scroll",
                        "origin": "viewport",
                        "x": x.max(0),
                        "y": y.max(0),
                        "deltaX": delta_x,
                        "deltaY": delta_y,
                        "duration": 0
                    }]
                }]
            }),
            IO_TIMEOUT,
        )
        .await?;
        let _ = self.call("WebDriver:ReleaseActions", json!({}), IO_TIMEOUT).await;
        Ok(())
    }

    pub async fn type_text(&mut self, text: &str) -> Result<(), MarionetteError> {
        if text.is_empty() {
            return Ok(());
        }
        let mut actions = Vec::with_capacity(text.chars().count() * 2);
        for ch in text.chars() {
            let s = ch.to_string();
            actions.push(json!({ "type": "keyDown", "value": s }));
            actions.push(json!({ "type": "keyUp", "value": s }));
        }
        self.call(
            "WebDriver:PerformActions",
            json!({
                "actions": [{
                    "type": "key",
                    "id": "catbot_keyboard",
                    "actions": actions
                }]
            }),
            IO_TIMEOUT,
        )
        .await?;
        let _ = self.call("WebDriver:ReleaseActions", json!({}), IO_TIMEOUT).await;
        Ok(())
    }

    pub async fn press_key(
        &mut self,
        key: &str,
        ctrl: bool,
        alt: bool,
        shift: bool,
    ) -> Result<(), MarionetteError> {
        let Some(mapped) = map_webdriver_key(key) else {
            return Ok(());
        };
        let mut actions = Vec::new();
        if ctrl {
            actions.push(json!({ "type": "keyDown", "value": "\u{E009}" }));
        }
        if alt {
            actions.push(json!({ "type": "keyDown", "value": "\u{E00A}" }));
        }
        if shift && mapped.len() > 1 {
            actions.push(json!({ "type": "keyDown", "value": "\u{E008}" }));
        }
        actions.push(json!({ "type": "keyDown", "value": mapped }));
        actions.push(json!({ "type": "keyUp", "value": mapped }));
        if shift && mapped.len() > 1 {
            actions.push(json!({ "type": "keyUp", "value": "\u{E008}" }));
        }
        if alt {
            actions.push(json!({ "type": "keyUp", "value": "\u{E00A}" }));
        }
        if ctrl {
            actions.push(json!({ "type": "keyUp", "value": "\u{E009}" }));
        }
        self.call(
            "WebDriver:PerformActions",
            json!({
                "actions": [{
                    "type": "key",
                    "id": "catbot_keyboard",
                    "actions": actions
                }]
            }),
            IO_TIMEOUT,
        )
        .await?;
        let _ = self.call("WebDriver:ReleaseActions", json!({}), IO_TIMEOUT).await;
        Ok(())
    }

    pub async fn delete_session(&mut self) {
        let _ = self
            .call("WebDriver:DeleteSession", json!({}), Duration::from_secs(3))
            .await;
    }
}

/// Maps DOM `KeyboardEvent.key` names to W3C WebDriver Unicode key values.
pub fn map_webdriver_key(key: &str) -> Option<String> {
    let mapped = match key {
        "Enter" | "Return" => "\u{E007}",
        "Backspace" => "\u{E003}",
        "Tab" => "\u{E004}",
        "Escape" | "Esc" => "\u{E00C}",
        "Space" | " " => " ",
        "PageUp" => "\u{E00E}",
        "PageDown" => "\u{E00F}",
        "End" => "\u{E010}",
        "Home" => "\u{E011}",
        "ArrowLeft" => "\u{E012}",
        "ArrowUp" => "\u{E013}",
        "ArrowRight" => "\u{E014}",
        "ArrowDown" => "\u{E015}",
        "Insert" => "\u{E016}",
        "Delete" => "\u{E017}",
        "F1" => "\u{E031}",
        "F2" => "\u{E032}",
        "F3" => "\u{E033}",
        "F4" => "\u{E034}",
        "F5" => "\u{E035}",
        "F6" => "\u{E036}",
        "F7" => "\u{E037}",
        "F8" => "\u{E038}",
        "F9" => "\u{E039}",
        "F10" => "\u{E03A}",
        "F11" => "\u{E03B}",
        "F12" => "\u{E03C}",
        "Shift" | "Control" | "Alt" | "Meta" | "CapsLock" | "NumLock" | "ScrollLock" => {
            return None;
        }
        other if other.chars().count() == 1 => return Some(other.to_string()),
        _ => return None,
    };
    Some(mapped.to_string())
}

#[cfg(test)]
mod tests {
    use super::map_webdriver_key;

    #[test]
    fn maps_special_and_printable_keys() {
        assert_eq!(map_webdriver_key("Enter").as_deref(), Some("\u{E007}"));
        assert_eq!(map_webdriver_key("Backspace").as_deref(), Some("\u{E003}"));
        assert_eq!(map_webdriver_key("ArrowDown").as_deref(), Some("\u{E015}"));
        assert_eq!(map_webdriver_key("a").as_deref(), Some("a"));
        assert_eq!(map_webdriver_key("Shift"), None);
    }
}
