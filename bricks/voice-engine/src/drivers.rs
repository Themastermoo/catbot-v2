//! Concrete local TTS/STT driver ports and adapters.
//!
//! Adapters probe local binaries/models cleanly without panicking if absent, guard leading `-`
//! in spoken text (V1 sherpa-onnx lesson), enforce subprocess timeouts with `kill_on_drop(true)`,
//! and react immediately to `AtomicBool` barge-in cancellation.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Utc;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use uuid::Uuid;
use voice_port::{PointerHint, VoiceUtterance};

use crate::VoiceEngineError;
use crate::paths::{VoicePaths, resolve_kokoro_voice};
use crate::wav::{is_valid_wav, synthesize_tone_wav};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const DEFAULT_SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(180);
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(2);

/// Abstract text-to-speech driver implemented by local CLI/HTTP adapters and offline fallback.
pub trait TtsDriver: Send + Sync {
    fn engine_id(&self) -> &str;
    fn mime_type(&self) -> &'static str {
        "audio/wav"
    }
    fn is_available(&self) -> bool;
    fn synthesize<'a>(
        &'a self,
        text: &'a str,
        voice_id: &'a str,
        cancel: Arc<AtomicBool>,
    ) -> BoxFuture<'a, Result<Vec<u8>, VoiceEngineError>>;
}

/// Abstract speech-to-text driver implemented by local Whisper CLI/HTTP adapters.
pub trait SttDriver: Send + Sync {
    fn engine_id(&self) -> &str;
    fn is_available(&self) -> bool;
    fn transcribe<'a>(
        &'a self,
        wav_bytes: &'a [u8],
        cancel: Arc<AtomicBool>,
    ) -> BoxFuture<'a, Result<String, VoiceEngineError>>;
}

/// Validates that a `PointerHint` carries finite normalized coordinates in `[0.0, 1.0]`.
pub fn validate_pointer_hint(hint: PointerHint) -> Result<PointerHint, VoiceEngineError> {
    if !hint.norm_x.is_finite()
        || !hint.norm_y.is_finite()
        || !(0.0..=1.0).contains(&hint.norm_x)
        || !(0.0..=1.0).contains(&hint.norm_y)
    {
        return Err(VoiceEngineError::InvalidInput(format!(
            "pointer hint coordinates must be finite and within [0.0, 1.0], got ({}, {})",
            hint.norm_x, hint.norm_y
        )));
    }
    Ok(hint)
}

/// Builds a `VoiceUtterance` for "Show and Tell" voice + pointer steering.
pub fn build_utterance(
    text: impl Into<String>,
    source: impl Into<String>,
    pointer: Option<PointerHint>,
) -> Result<VoiceUtterance, VoiceEngineError> {
    let pointer = pointer.map(validate_pointer_hint).transpose()?;
    let source = source.into();
    if source.trim().is_empty() {
        return Err(VoiceEngineError::InvalidInput(
            "utterance source must not be empty".into(),
        ));
    }
    Ok(VoiceUtterance {
        utterance_id: Uuid::new_v4(),
        text: text.into(),
        source,
        pointer,
        captured_at: Utc::now(),
    })
}

/// Returns `true` when `url` targets a loopback host (`127.0.0.1`, `localhost`, or `[::1]`).
pub fn is_loopback_endpoint(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Pure-Rust deterministic PCM/WAV fallback driver for offline tests and headless CI.
#[derive(Debug, Clone)]
pub struct SyntheticTtsDriver {
    pub sample_rate: u32,
}

impl Default for SyntheticTtsDriver {
    fn default() -> Self {
        Self {
            sample_rate: 24_000,
        }
    }
}

impl TtsDriver for SyntheticTtsDriver {
    fn engine_id(&self) -> &str {
        "synthetic"
    }

    fn is_available(&self) -> bool {
        true
    }

    fn synthesize<'a>(
        &'a self,
        text: &'a str,
        voice_id: &'a str,
        cancel: Arc<AtomicBool>,
    ) -> BoxFuture<'a, Result<Vec<u8>, VoiceEngineError>> {
        let rate = self.sample_rate;
        Box::pin(async move {
            if cancel.load(Ordering::Acquire) {
                return Err(VoiceEngineError::Cancelled);
            }
            if text.trim().is_empty() {
                return Err(VoiceEngineError::InvalidInput(
                    "cannot synthesize empty text".into(),
                ));
            }
            let wav = synthesize_tone_wav(text, rate, voice_id);
            if cancel.load(Ordering::Acquire) {
                return Err(VoiceEngineError::Cancelled);
            }
            Ok(wav)
        })
    }
}

/// Local Piper TTS adapter supporting V1's `sherpa-onnx-offline-tts` layout and standalone `piper`.
#[derive(Debug, Clone)]
pub struct PiperCliAdapter {
    paths: VoicePaths,
    timeout: Duration,
}

impl PiperCliAdapter {
    pub fn new(paths: VoicePaths) -> Self {
        Self {
            paths,
            timeout: DEFAULT_SUBPROCESS_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn paths(&self) -> &VoicePaths {
        &self.paths
    }
}

impl TtsDriver for PiperCliAdapter {
    fn engine_id(&self) -> &str {
        "piper"
    }

    fn is_available(&self) -> bool {
        self.paths.probe_inventory().piper_cli_ready()
    }

    fn synthesize<'a>(
        &'a self,
        text: &'a str,
        voice_id: &'a str,
        cancel: Arc<AtomicBool>,
    ) -> BoxFuture<'a, Result<Vec<u8>, VoiceEngineError>> {
        Box::pin(async move {
            if cancel.load(Ordering::Acquire) {
                return Err(VoiceEngineError::Cancelled);
            }
            if text.trim().is_empty() {
                return Err(VoiceEngineError::InvalidInput(
                    "cannot synthesize empty text".into(),
                ));
            }
            let inv = self.paths.probe_inventory();
            if !inv.piper_models_ready {
                return Err(VoiceEngineError::EngineNotLoaded("piper".into()));
            }
            let models = self.paths.piper_model_dir();
            let out_wav = scratch_file(&self.paths, "wav")?;
            let _guard = TempFileGuard(out_wav.clone());

            let (stdout_or_err, wav_bytes) = if let Some(sherpa_bin) = inv.sherpa_tts_bin {
                let sid = if voice_id.trim().is_empty() {
                    "0"
                } else {
                    voice_id.trim()
                };
                let args = vec![
                    format!("--vits-model={}", models.join("model.onnx").display()),
                    format!("--vits-tokens={}", models.join("tokens.txt").display()),
                    format!(
                        "--vits-lexicon={}",
                        models.join("lexicon-en-us.txt").display()
                    ),
                    format!("--sid={sid}"),
                    format!("--num-threads={}", default_tts_threads()),
                    format!("--output-filename={}", out_wav.display()),
                    guard_leading_dash(text),
                ];
                let res = run_cancellable(&sherpa_bin, &args, None, self.timeout, &cancel).await;
                let bytes = tokio::fs::read(&out_wav).await;
                (res, bytes)
            } else if let Some(piper_bin) = inv.piper_cli_bin {
                let args = vec![
                    "--model".to_string(),
                    models.join("model.onnx").display().to_string(),
                    "--output_file".to_string(),
                    out_wav.display().to_string(),
                ];
                let res = run_cancellable(
                    &piper_bin,
                    &args,
                    Some(text.as_bytes()),
                    self.timeout,
                    &cancel,
                )
                .await;
                let bytes = tokio::fs::read(&out_wav).await;
                (res, bytes)
            } else {
                return Err(VoiceEngineError::EngineNotLoaded("piper".into()));
            };

            let (_, stderr) = stdout_or_err?;
            match wav_bytes {
                Ok(bytes) if is_valid_wav(&bytes) => Ok(bytes),
                _ => Err(VoiceEngineError::SynthesisFailed(format!(
                    "piper produced invalid WAV output. {}",
                    last_line(&stderr)
                ))),
            }
        })
    }
}

/// Kokoro TTS adapter supporting a local HTTP endpoint or V1's `sherpa-onnx-offline-tts` CLI.
#[derive(Debug, Clone)]
pub struct KokoroHttpOrCliAdapter {
    paths: VoicePaths,
    endpoint: Option<String>,
    client: reqwest::Client,
    timeout: Duration,
}

impl KokoroHttpOrCliAdapter {
    pub fn new(paths: VoicePaths, endpoint: Option<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(DEFAULT_SUBPROCESS_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            paths,
            endpoint,
            client,
            timeout: DEFAULT_SUBPROCESS_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn endpoint(&self) -> Option<&str> {
        self.endpoint.as_deref()
    }

    async fn synthesize_http(
        &self,
        endpoint: &str,
        text: &str,
        voice_id: &str,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, VoiceEngineError> {
        if cancel.load(Ordering::Acquire) {
            return Err(VoiceEngineError::Cancelled);
        }
        let (_, stem) = resolve_kokoro_voice(voice_id);
        let url = format!("{}/audio/speech", endpoint.trim_end_matches('/'));
        let payload = json!({
            "model": "kokoro",
            "voice": stem,
            "input": text,
            "response_format": "wav",
        });
        let req = self
            .client
            .post(url)
            .timeout(self.timeout)
            .json(&payload)
            .send();

        let resp = await_cancellable(req, cancel).await??;
        let status = resp.status();
        let bytes = await_cancellable(resp.bytes(), cancel).await??;
        if !status.is_success() {
            return Err(VoiceEngineError::SynthesisFailed(format!(
                "kokoro http endpoint returned status {status}"
            )));
        }
        Ok(bytes.to_vec())
    }
}

impl TtsDriver for KokoroHttpOrCliAdapter {
    fn engine_id(&self) -> &str {
        "kokoro"
    }

    fn is_available(&self) -> bool {
        self.endpoint
            .as_deref()
            .is_some_and(|u| u.starts_with("http://") || u.starts_with("https://"))
            || self.paths.probe_inventory().kokoro_cli_ready()
    }

    fn synthesize<'a>(
        &'a self,
        text: &'a str,
        voice_id: &'a str,
        cancel: Arc<AtomicBool>,
    ) -> BoxFuture<'a, Result<Vec<u8>, VoiceEngineError>> {
        Box::pin(async move {
            if cancel.load(Ordering::Acquire) {
                return Err(VoiceEngineError::Cancelled);
            }
            if text.trim().is_empty() {
                return Err(VoiceEngineError::InvalidInput(
                    "cannot synthesize empty text".into(),
                ));
            }
            if let Some(ep) = self.endpoint.as_deref()
                && (ep.starts_with("http://") || ep.starts_with("https://"))
            {
                return self.synthesize_http(ep, text, voice_id, &cancel).await;
            }

            let inv = self.paths.probe_inventory();
            if !inv.kokoro_cli_ready() {
                return Err(VoiceEngineError::EngineNotLoaded("kokoro".into()));
            }
            let Some(sherpa_bin) = inv.sherpa_tts_bin else {
                return Err(VoiceEngineError::EngineNotLoaded("kokoro".into()));
            };
            let models = self.paths.kokoro_model_dir();
            let (sid, _) = resolve_kokoro_voice(voice_id);
            let out_wav = scratch_file(&self.paths, "wav")?;
            let _guard = TempFileGuard(out_wav.clone());
            let args = vec![
                format!("--kokoro-model={}", models.join("model.onnx").display()),
                format!("--kokoro-voices={}", models.join("voices.bin").display()),
                format!("--kokoro-tokens={}", models.join("tokens.txt").display()),
                format!(
                    "--kokoro-lexicon={}",
                    models.join("lexicon-us-en.txt").display()
                ),
                format!("--sid={sid}"),
                format!("--num-threads={}", default_tts_threads()),
                format!("--output-filename={}", out_wav.display()),
                guard_leading_dash(text),
            ];
            let res = run_cancellable(&sherpa_bin, &args, None, self.timeout, &cancel).await;
            let bytes = tokio::fs::read(&out_wav).await;
            let (_, stderr) = res?;
            match bytes {
                Ok(data) if is_valid_wav(&data) => Ok(data),
                _ => Err(VoiceEngineError::SynthesisFailed(format!(
                    "kokoro produced invalid WAV output. {}",
                    last_line(&stderr)
                ))),
            }
        })
    }
}

/// Whisper STT adapter probing loopback HTTP STT or local `sherpa-onnx-offline` / `whisper-cli`.
#[derive(Debug, Clone)]
pub struct WhisperSttAdapter {
    paths: VoicePaths,
    model_id: String,
    endpoint: Option<String>,
    client: reqwest::Client,
    timeout: Duration,
}

impl WhisperSttAdapter {
    pub fn new(paths: VoicePaths, model_id: impl Into<String>, endpoint: Option<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(DEFAULT_SUBPROCESS_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            paths,
            model_id: model_id.into(),
            endpoint,
            client,
            timeout: DEFAULT_SUBPROCESS_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Transcribes WAV audio and wraps it into a `VoiceUtterance` with optional Show-and-Tell pointer.
    pub async fn transcribe_utterance(
        &self,
        wav_bytes: &[u8],
        source: impl Into<String>,
        pointer: Option<PointerHint>,
        cancel: Arc<AtomicBool>,
    ) -> Result<VoiceUtterance, VoiceEngineError> {
        let validated_pointer = pointer.map(validate_pointer_hint).transpose()?;
        let text = self.transcribe(wav_bytes, cancel).await?;
        build_utterance(text, source, validated_pointer)
    }

    async fn transcribe_http(
        &self,
        endpoint: &str,
        wav_bytes: &[u8],
        cancel: &AtomicBool,
    ) -> Result<String, VoiceEngineError> {
        if cancel.load(Ordering::Acquire) {
            return Err(VoiceEngineError::Cancelled);
        }
        let url = format!("{}/transcribe", endpoint.trim_end_matches('/'));
        let req = self
            .client
            .post(url)
            .timeout(self.timeout)
            .header("content-type", "audio/wav")
            .body(wav_bytes.to_vec())
            .send();
        let resp = await_cancellable(req, cancel).await??;
        let status = resp.status();
        let body = await_cancellable(resp.bytes(), cancel).await??;
        if !status.is_success() {
            return Err(VoiceEngineError::TranscriptionFailed(format!(
                "whisper http endpoint returned status {status}"
            )));
        }
        let parsed: Value = serde_json::from_slice(&body)?;
        parsed["text"]
            .as_str()
            .map(|s| s.trim().to_string())
            .ok_or_else(|| {
                VoiceEngineError::TranscriptionFailed(
                    "whisper http response missing 'text' field".into(),
                )
            })
    }
}

impl SttDriver for WhisperSttAdapter {
    fn engine_id(&self) -> &str {
        "whisper"
    }

    fn is_available(&self) -> bool {
        self.endpoint
            .as_deref()
            .is_some_and(is_loopback_endpoint)
            || self.paths.probe_inventory().whisper_cli_ready()
    }

    fn transcribe<'a>(
        &'a self,
        wav_bytes: &'a [u8],
        cancel: Arc<AtomicBool>,
    ) -> BoxFuture<'a, Result<String, VoiceEngineError>> {
        let wav_owned = wav_bytes.to_vec();
        Box::pin(async move {
            if cancel.load(Ordering::Acquire) {
                return Err(VoiceEngineError::Cancelled);
            }
            if !is_valid_wav(&wav_owned) {
                return Err(VoiceEngineError::BadAudio(
                    "whisper expects a valid RIFF/WAVE recording".into(),
                ));
            }
            if let Some(ep) = self.endpoint.as_deref() {
                if !is_loopback_endpoint(ep) {
                    return Err(VoiceEngineError::InvalidInput(
                        "whisper HTTP STT endpoint must be loopback (127.0.0.1, localhost, or [::1])".into(),
                    ));
                }
                return self.transcribe_http(ep, &wav_owned, &cancel).await;
            }

            let inv = self.paths.probe_inventory();
            let chosen_model = if self.paths.whisper_model_ready(&self.model_id) {
                Some(self.model_id.clone())
            } else {
                inv.whisper_models_ready.first().cloned()
            };

            let backend = match (inv.sherpa_offline_bin, chosen_model) {
                (Some(sherpa_bin), Some(model)) => Some((sherpa_bin, Some(model))),
                _ => inv.whisper_cli_bin.map(|bin| (bin, None)),
            };
            let Some((bin, sherpa_model)) = backend else {
                return Err(VoiceEngineError::EngineNotLoaded("whisper".into()));
            };

            let wav_file = scratch_file(&self.paths, "wav")?;
            let _guard = TempFileGuard(wav_file.clone());
            tokio::fs::write(&wav_file, &wav_owned).await?;

            if let Some(model) = sherpa_model {
                let model_dir = self.paths.whisper_model_dir(&model);
                let args = vec![
                    format!(
                        "--whisper-encoder={}",
                        model_dir.join("encoder.onnx").display()
                    ),
                    format!(
                        "--whisper-decoder={}",
                        model_dir.join("decoder.onnx").display()
                    ),
                    format!("--tokens={}", model_dir.join("tokens.txt").display()),
                    format!("--num-threads={}", default_stt_threads()),
                    wav_file.display().to_string(),
                ];
                let (stdout, stderr) =
                    run_cancellable(&bin, &args, None, self.timeout, &cancel).await?;
                return parse_sherpa_transcript(&stdout).ok_or_else(|| {
                    VoiceEngineError::TranscriptionFailed(format!(
                        "whisper returned no transcript. {}",
                        last_line(&stderr)
                    ))
                });
            }

            let args = vec!["-f".to_string(), wav_file.display().to_string()];
            let (stdout, _) = run_cancellable(&bin, &args, None, self.timeout, &cancel).await?;
            let text = stdout.trim().to_string();
            if text.is_empty() {
                return Err(VoiceEngineError::TranscriptionFailed(
                    "whisper-cli produced empty stdout".into(),
                ));
            }
            Ok(text)
        })
    }
}

fn parse_sherpa_transcript(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find_map(|v| v["text"].as_str().map(|s| s.trim().to_string()))
}

fn guard_leading_dash(text: &str) -> String {
    if text.starts_with('-') {
        format!(" {text}")
    } else {
        text.to_string()
    }
}

fn default_tts_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(1, 4))
        .unwrap_or(2)
}

fn default_stt_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(1, 8))
        .unwrap_or(2)
}

fn scratch_file(paths: &VoicePaths, ext: &str) -> Result<PathBuf, VoiceEngineError> {
    let dir = paths.tmp_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{}.{ext}", Uuid::new_v4().simple())))
}

fn last_line(text: &str) -> &str {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

async fn await_cancellable<F, T>(fut: F, cancel: &AtomicBool) -> Result<T, VoiceEngineError>
where
    F: Future<Output = T>,
{
    if cancel.load(Ordering::Acquire) {
        return Err(VoiceEngineError::Cancelled);
    }
    tokio::pin!(fut);
    loop {
        tokio::select! {
            biased;
            res = &mut fut => return Ok(res),
            _ = tokio::time::sleep(CANCEL_POLL_INTERVAL) => {
                if cancel.load(Ordering::Acquire) {
                    return Err(VoiceEngineError::Cancelled);
                }
            }
        }
    }
}

async fn run_cancellable(
    program: &Path,
    args: &[String],
    stdin_bytes: Option<&[u8]>,
    limit: Duration,
    cancel: &AtomicBool,
) -> Result<(String, String), VoiceEngineError> {
    if cancel.load(Ordering::Acquire) {
        return Err(VoiceEngineError::Cancelled);
    }
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    if let Some(parent) = program.parent() {
        cmd.current_dir(parent);
    }

    let mut child = cmd.spawn()?;
    if let Some(bytes) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin.write_all(bytes).await?;
        let _ = stdin.shutdown().await;
    }

    let wait_fut = tokio::time::timeout(limit, child.wait_with_output());
    tokio::pin!(wait_fut);
    let output = loop {
        tokio::select! {
            biased;
            res = &mut wait_fut => {
                break res
                    .map_err(|_| VoiceEngineError::Timeout(program.display().to_string()))?
                    .map_err(VoiceEngineError::Io)?;
            }
            _ = tokio::time::sleep(CANCEL_POLL_INTERVAL) => {
                if cancel.load(Ordering::Acquire) {
                    return Err(VoiceEngineError::Cancelled);
                }
            }
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !output.status.success() {
        return Err(VoiceEngineError::SynthesisFailed(format!(
            "{} exited with {}: {}",
            program
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("voice-cli"),
            output.status,
            last_line(&stderr)
        )));
    }
    Ok((stdout, stderr))
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::encode_wav_i16;

    #[test]
    fn validates_pointer_hints_and_loopback_urls() {
        let ok = build_utterance(
            "Click the submit button",
            "local-mic",
            Some(PointerHint {
                display_id: 1,
                norm_x: 0.25,
                norm_y: 0.75,
            }),
        )
        .unwrap();
        assert_eq!(ok.pointer.unwrap().display_id, 1);

        assert!(
            validate_pointer_hint(PointerHint {
                display_id: 0,
                norm_x: 1.5,
                norm_y: 0.2,
            })
            .is_err()
        );
        assert!(
            validate_pointer_hint(PointerHint {
                display_id: 0,
                norm_x: f32::NAN,
                norm_y: 0.2,
            })
            .is_err()
        );

        assert!(is_loopback_endpoint("http://127.0.0.1:8080"));
        assert!(is_loopback_endpoint("http://localhost:8000/v1"));
        assert!(is_loopback_endpoint("http://[::1]:9000"));
        assert!(!is_loopback_endpoint("https://example.com"));
        assert!(!is_loopback_endpoint("ftp://127.0.0.1"));
    }

    #[test]
    fn guards_leading_dash_and_parses_sherpa_json_line() {
        assert_eq!(guard_leading_dash("-5 degrees"), " -5 degrees");
        assert_eq!(guard_leading_dash("hello"), "hello");
        let stdout = "loading model...\n{\"text\":\" Hello Catbot \"}\ndone\n";
        assert_eq!(parse_sherpa_transcript(stdout).as_deref(), Some("Hello Catbot"));
    }

    #[tokio::test]
    async fn missing_local_adapters_fail_cleanly_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let paths = VoicePaths::from_root(dir.path().join("absent"));
        let cancel = Arc::new(AtomicBool::new(false));

        let piper = PiperCliAdapter::new(paths.clone());
        assert!(!piper.is_available());
        assert!(matches!(
            piper.synthesize("hello", "0", cancel.clone()).await,
            Err(VoiceEngineError::EngineNotLoaded(_))
        ));

        let kokoro = KokoroHttpOrCliAdapter::new(paths.clone(), None);
        assert!(!kokoro.is_available());
        assert!(matches!(
            kokoro.synthesize("hello", "3", cancel.clone()).await,
            Err(VoiceEngineError::EngineNotLoaded(_))
        ));

        let whisper = WhisperSttAdapter::new(paths.clone(), "base.en", None);
        let wav = encode_wav_i16(&[0; 32], 16_000, 1).unwrap();
        assert!(matches!(
            whisper.transcribe(&wav, cancel).await,
            Err(VoiceEngineError::EngineNotLoaded(_))
        ));
        assert!(
            !paths.tmp_dir().exists(),
            "missing whisper binary must not create tmp/ or write scratch files"
        );
    }

    #[tokio::test]
    async fn synthetic_driver_produces_valid_wav_and_respects_cancel() {
        let driver = SyntheticTtsDriver::default();
        assert!(driver.is_available());
        let cancel = Arc::new(AtomicBool::new(false));
        let wav = driver.synthesize("Test utterance", "af_heart", cancel).await.unwrap();
        assert!(is_valid_wav(&wav));

        let cancelled = Arc::new(AtomicBool::new(true));
        assert!(matches!(
            driver.synthesize("Test utterance", "af_heart", cancelled).await,
            Err(VoiceEngineError::Cancelled)
        ));
    }
}
