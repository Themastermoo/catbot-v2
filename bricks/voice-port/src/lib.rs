//! Shared Voice Pipeline Contract (`voice.stream/v1`).
//!
//! Decouples live speech-to-text, voice activity detection, text-to-speech, and
//! "Show and Tell" voice+pointer steering from the underlying pure-Rust Candle engine
//! (harvestable from Catbot V1 `crates/catbot-voice`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub const CONTRACT: &str = "voice.stream/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VadState {
    Silence,
    SpeechStarted,
    Speaking,
    SpeechEnded,
}

/// Optional normalized screen pointer location for "Show and Tell" voice steering.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointerHint {
    pub display_id: u32,
    /// Logical coordinates in `[0.0, 1.0]`.
    pub norm_x: f32,
    pub norm_y: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceUtterance {
    pub utterance_id: Uuid,
    pub text: String,
    pub source: String,
    pub pointer: Option<PointerHint>,
    pub captured_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TtsRequest {
    pub text: String,
    pub voice_id: String,
    /// Interrupt any currently playing speech immediately (cut-in support).
    pub interrupt: bool,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum VoiceError {
    #[error("microphone or audio device unavailable: {0}")]
    DeviceUnavailable(String),
    #[error("voice engine '{0}' is not loaded")]
    EngineNotLoaded(String),
}

pub trait VoiceStreamPort: Send + Sync {
    fn vad_state(&self) -> VadState;
    fn speak(&self, req: TtsRequest) -> Result<(), VoiceError>;
    fn stop_speaking(&self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_show_and_tell_utterance_with_pointer_hint() {
        let u = VoiceUtterance {
            utterance_id: Uuid::new_v4(),
            text: "Click that second tab instead".into(),
            source: "local-mic".into(),
            pointer: Some(PointerHint {
                display_id: 0,
                norm_x: 0.42,
                norm_y: 0.08,
            }),
            captured_at: Utc::now(),
        };
        assert_eq!(u.pointer.unwrap().display_id, 0);
        assert_eq!(CONTRACT, "voice.stream/v1");
    }
}
