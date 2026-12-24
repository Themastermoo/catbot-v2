//! Local streaming voice pipeline engine (`voice.stream/v1`, `voice.engine/v1`).
//!
//! Provides:
//! - The `voice` SQLite WAL block (`voice_settings`, `voice_profiles`) managed via `sql-ledger`.
//! - A streaming sentence/clause chunker (`split_speakable_chunks`, `StreamingChunker`) that
//!   fixes V1's first-token latency and comma-run-on pause issues while honoring instant
//!   `AtomicBool` barge-in cancellation.
//! - V1-compatible local model/binary probing under `~/.local/share/catbot/voice` and `PATH`
//!   (`VoicePaths`, `VoiceInventory`) without panicking when engines are absent.
//! - Concrete TTS/STT adapters (`PiperCliAdapter`, `KokoroHttpOrCliAdapter`,
//!   `WhisperSttAdapter`, and deterministic pure-Rust `SyntheticTtsDriver`).
//! - `VoiceEngineCoordinator` implementing `voice_port::VoiceStreamPort` with per-bot voice
//!   selection, lock-free barge-in `interrupt()`, and Show-and-Tell `PointerHint` utterance
//!   capture.

pub mod chunker;
pub mod coordinator;
pub mod drivers;
pub mod paths;
pub mod store;
pub mod wav;

use thiserror::Error;

pub const STREAM_CONTRACT: &str = voice_port::CONTRACT;
pub const ENGINE_CONTRACT: &str = "voice.engine/v1";
pub const SQL_BLOCK_ID: &str = "voice";

pub use chunker::{
    ChunkOptions, ChunkStreamResult, StreamingChunker, sanitize_for_speech, split_speakable_chunks,
};
pub use coordinator::{PlaybackState, SpokenChunk, VoiceEngineCoordinator};
pub use drivers::{
    BoxFuture, KokoroHttpOrCliAdapter, PiperCliAdapter, SttDriver, SyntheticTtsDriver, TtsDriver,
    WhisperSttAdapter, build_utterance, is_loopback_endpoint, validate_pointer_hint,
};
pub use paths::{
    KOKORO_DEFAULT_VOICE, KOKORO_VOICES, PIPER_DEFAULT_VOICE, VoiceInventory, VoicePaths,
    resolve_kokoro_voice,
};
pub use store::{VoiceProfile, VoiceSettings, VoiceStore, migrations};
pub use voice_port::{PointerHint, TtsRequest, VadState, VoiceError, VoiceStreamPort, VoiceUtterance};
pub use wav::{WavHeader, encode_wav_i16, is_valid_wav, parse_wav_header, synthesize_tone_wav};

#[derive(Debug, Error)]
pub enum VoiceEngineError {
    #[error("voice port error: {0}")]
    Port(#[from] VoiceError),
    #[error("sqlite ledger error: {0}")]
    Ledger(#[from] sql_ledger::LedgerError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("voice engine '{0}' is not available")]
    EngineNotLoaded(String),
    #[error("invalid voice input: {0}")]
    InvalidInput(String),
    #[error("invalid wav audio: {0}")]
    BadAudio(String),
    #[error("voice operation cancelled (barge-in)")]
    Cancelled,
    #[error("voice operation timed out: {0}")]
    Timeout(String),
    #[error("speech synthesis failed: {0}")]
    SynthesisFailed(String),
    #[error("speech transcription failed: {0}")]
    TranscriptionFailed(String),
}
