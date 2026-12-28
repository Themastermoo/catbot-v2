//! V1-compatible local voice directory layout and non-panicking binary/model probing.
//!
//! Default root matches Catbot V1 (`~/.local/share/catbot/voice`, respecting `XDG_DATA_HOME`).
//!
//! Expected layout:
//! - `sherpa/sherpa-onnx-offline` (Whisper STT runner)
//! - `sherpa/sherpa-onnx-offline-tts` (Kokoro/Piper TTS runner)
//! - `models/kokoro/{model.onnx, voices.bin, tokens.txt, lexicon-us-en.txt}`
//! - `models/rust-kokoro/{config.json, kokoro-v1_0.pth, voices/*.pt}`
//! - `models/piper/{model.onnx, tokens.txt, lexicon-en-us.txt}`
//! - `models/whisper-{base.en,small.en,turbo}/{encoder.onnx, decoder.onnx, tokens.txt}`

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const KOKORO_DEFAULT_VOICE: &str = "3";
pub const PIPER_DEFAULT_VOICE: &str = "0";

/// V1 Kokoro voice catalog: `(speaker_id, human_label, voice_file_stem)`.
pub const KOKORO_VOICES: [(&str, &str, &str); 28] = [
    ("0", "Alloy (US, woman)", "af_alloy"),
    ("1", "Aoede (US, woman)", "af_aoede"),
    ("2", "Bella (US, woman)", "af_bella"),
    ("3", "Heart (US, woman)", "af_heart"),
    ("4", "Jessica (US, woman)", "af_jessica"),
    ("5", "Kore (US, woman)", "af_kore"),
    ("6", "Nicole (US, woman)", "af_nicole"),
    ("7", "Nova (US, woman)", "af_nova"),
    ("8", "River (US, woman)", "af_river"),
    ("9", "Sarah (US, woman)", "af_sarah"),
    ("10", "Sky (US, woman)", "af_sky"),
    ("11", "Adam (US, man)", "am_adam"),
    ("12", "Echo (US, man)", "am_echo"),
    ("13", "Eric (US, man)", "am_eric"),
    ("14", "Fenrir (US, man)", "am_fenrir"),
    ("15", "Liam (US, man)", "am_liam"),
    ("16", "Michael (US, man)", "am_michael"),
    ("17", "Onyx (US, man)", "am_onyx"),
    ("18", "Puck (US, man)", "am_puck"),
    ("19", "Santa (US, man)", "am_santa"),
    ("20", "Alice (UK, woman)", "bf_alice"),
    ("21", "Emma (UK, woman)", "bf_emma"),
    ("22", "Isabella (UK, woman)", "bf_isabella"),
    ("23", "Lily (UK, woman)", "bf_lily"),
    ("24", "Daniel (UK, man)", "bm_daniel"),
    ("25", "Fable (UK, man)", "bm_fable"),
    ("26", "George (UK, man)", "bm_george"),
    ("27", "Lewis (UK, man)", "bm_lewis"),
];

const KOKORO_FILES: [&str; 4] = [
    "model.onnx",
    "voices.bin",
    "tokens.txt",
    "lexicon-us-en.txt",
];
const PIPER_FILES: [&str; 3] = ["model.onnx", "tokens.txt", "lexicon-en-us.txt"];
const WHISPER_ONNX_FILES: [&str; 3] = ["encoder.onnx", "decoder.onnx", "tokens.txt"];

/// Resolves a Kokoro speaker id (`"3"`) or voice name (`"af_heart"`) to `(sid, stem)`.
/// Falls back to `("3", "af_heart")` if unrecognized.
pub fn resolve_kokoro_voice(voice_id: &str) -> (&'static str, &'static str) {
    let trimmed = voice_id.trim();
    KOKORO_VOICES
        .iter()
        .find(|(id, _, stem)| *id == trimmed || *stem == trimmed)
        .map(|(id, _, stem)| (*id, *stem))
        .unwrap_or((KOKORO_DEFAULT_VOICE, "af_heart"))
}

/// Snapshot of probed local voice binaries and models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceInventory {
    pub root: PathBuf,
    pub sherpa_offline_bin: Option<PathBuf>,
    pub sherpa_tts_bin: Option<PathBuf>,
    pub piper_cli_bin: Option<PathBuf>,
    pub whisper_cli_bin: Option<PathBuf>,
    pub kokoro_models_ready: bool,
    pub rust_kokoro_ready: bool,
    pub piper_models_ready: bool,
    pub whisper_models_ready: Vec<String>,
}

impl VoiceInventory {
    pub fn kokoro_cli_ready(&self) -> bool {
        self.sherpa_tts_bin.is_some() && self.kokoro_models_ready
    }

    pub fn piper_cli_ready(&self) -> bool {
        (self.sherpa_tts_bin.is_some() && self.piper_models_ready)
            || (self.piper_cli_bin.is_some() && self.piper_models_ready)
    }

    pub fn whisper_cli_ready(&self) -> bool {
        (self.sherpa_offline_bin.is_some() && !self.whisper_models_ready.is_empty())
            || self.whisper_cli_bin.is_some()
    }
}

/// Path resolver for local Catbot voice binaries and model files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePaths {
    root: PathBuf,
}

impl VoicePaths {
    /// Uses `~/.local/share/catbot/voice` on Linux (respecting `XDG_DATA_HOME`),
    /// or `~/Library/Application Support/catbot-v2/voice` on macOS.
    pub fn default_user_dir() -> Self {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            return Self {
                root: PathBuf::from(xdg).join("catbot").join("voice"),
            };
        }
        let home = std::env::var_os("HOME")
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()))
            .map(PathBuf::from);
        if cfg!(target_os = "macos") {
            let root = home
                .map(|h| h.join("Library").join("Application Support").join("catbot-v2").join("voice"))
                .unwrap_or_else(|| PathBuf::from("catbot").join("voice"));
            return Self { root };
        }
        let base = home
            .map(|h| h.join(".local").join("share"))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            root: base.join("catbot").join("voice"),
        }
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn sherpa_dir(&self) -> PathBuf {
        self.root.join("sherpa")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn kokoro_model_dir(&self) -> PathBuf {
        self.models_dir().join("kokoro")
    }

    pub fn rust_kokoro_model_dir(&self) -> PathBuf {
        self.models_dir().join("rust-kokoro")
    }

    pub fn piper_model_dir(&self) -> PathBuf {
        self.models_dir().join("piper")
    }

    pub fn whisper_model_dir(&self, model_id: &str) -> PathBuf {
        self.models_dir().join(format!("whisper-{model_id}"))
    }

    pub fn sherpa_offline_bin(&self) -> Option<PathBuf> {
        let name = bin_name("sherpa-onnx-offline");
        let candidate = self.sherpa_dir().join(&name);
        if candidate.is_file() {
            Some(candidate)
        } else {
            find_in_path(&name)
        }
    }

    pub fn sherpa_tts_bin(&self) -> Option<PathBuf> {
        let name = bin_name("sherpa-onnx-offline-tts");
        let candidate = self.sherpa_dir().join(&name);
        if candidate.is_file() {
            Some(candidate)
        } else {
            find_in_path(&name)
        }
    }

    pub fn piper_cli_bin(&self) -> Option<PathBuf> {
        let name = bin_name("piper");
        let candidate = self.root.join("piper").join(&name);
        if candidate.is_file() {
            Some(candidate)
        } else {
            find_in_path(&name)
        }
    }

    pub fn whisper_cli_bin(&self) -> Option<PathBuf> {
        let name = bin_name("whisper-cli");
        let candidate = self.root.join("whisper").join(&name);
        if candidate.is_file() {
            Some(candidate)
        } else {
            find_in_path(&name)
        }
    }

    pub fn kokoro_models_ready(&self) -> bool {
        let dir = self.kokoro_model_dir();
        KOKORO_FILES.iter().all(|f| dir.join(f).is_file())
    }

    pub fn rust_kokoro_ready(&self) -> bool {
        let dir = self.rust_kokoro_model_dir();
        dir.join("config.json").is_file()
            && dir.join("kokoro-v1_0.pth").is_file()
            && dir.join("voices").is_dir()
    }

    pub fn piper_models_ready(&self) -> bool {
        let dir = self.piper_model_dir();
        PIPER_FILES.iter().all(|f| dir.join(f).is_file())
    }

    pub fn whisper_model_ready(&self, model_id: &str) -> bool {
        let dir = self.whisper_model_dir(model_id);
        WHISPER_ONNX_FILES.iter().all(|f| dir.join(f).is_file())
    }

    /// Discovers installed Whisper ONNX model IDs (e.g. `base.en`, `small.en`, `turbo`).
    pub fn ready_whisper_models(&self) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(self.models_dir()) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(model_id) = name.strip_prefix("whisper-") else {
                continue;
            };
            if WHISPER_ONNX_FILES.iter().all(|f| path.join(f).is_file()) {
                out.push(model_id.to_string());
            }
        }
        out.sort();
        out
    }

    /// Probes all local voice binaries and models without panicking if missing.
    pub fn probe_inventory(&self) -> VoiceInventory {
        VoiceInventory {
            root: self.root.clone(),
            sherpa_offline_bin: self.sherpa_offline_bin(),
            sherpa_tts_bin: self.sherpa_tts_bin(),
            piper_cli_bin: self.piper_cli_bin(),
            whisper_cli_bin: self.whisper_cli_bin(),
            kokoro_models_ready: self.kokoro_models_ready(),
            rust_kokoro_ready: self.rust_kokoro_ready(),
            piper_models_ready: self.piper_models_ready(),
            whisper_models_ready: self.ready_whisper_models(),
        }
    }
}

fn bin_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_missing_root_cleanly_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let paths = VoicePaths::from_root(dir.path().join("does-not-exist"));
        let inv = paths.probe_inventory();
        assert!(!inv.kokoro_models_ready);
        assert!(!inv.piper_models_ready);
        assert!(inv.whisper_models_ready.is_empty());
    }

    #[test]
    fn detects_v1_kokoro_piper_and_whisper_models() {
        let dir = tempfile::tempdir().unwrap();
        let paths = VoicePaths::from_root(dir.path());
        std::fs::create_dir_all(paths.sherpa_dir()).unwrap();
        std::fs::write(paths.sherpa_dir().join(bin_name("sherpa-onnx-offline-tts")), b"stub")
            .unwrap();
        std::fs::create_dir_all(paths.kokoro_model_dir()).unwrap();
        for f in KOKORO_FILES {
            std::fs::write(paths.kokoro_model_dir().join(f), b"x").unwrap();
        }
        std::fs::create_dir_all(paths.piper_model_dir()).unwrap();
        for f in PIPER_FILES {
            std::fs::write(paths.piper_model_dir().join(f), b"x").unwrap();
        }
        let wdir = paths.whisper_model_dir("turbo");
        std::fs::create_dir_all(&wdir).unwrap();
        for f in WHISPER_ONNX_FILES {
            std::fs::write(wdir.join(f), b"x").unwrap();
        }

        let inv = paths.probe_inventory();
        assert!(inv.kokoro_cli_ready());
        assert!(inv.piper_cli_ready());
        assert_eq!(inv.whisper_models_ready, vec!["turbo"]);
    }

    #[test]
    fn resolves_kokoro_voices_by_id_or_name() {
        assert_eq!(resolve_kokoro_voice("3"), ("3", "af_heart"));
        assert_eq!(resolve_kokoro_voice("am_adam"), ("11", "am_adam"));
        assert_eq!(resolve_kokoro_voice("unknown"), ("3", "af_heart"));
    }
}
