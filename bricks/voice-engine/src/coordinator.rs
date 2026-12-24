//! `VoiceEngineCoordinator`: active playback state, instant barge-in `interrupt()`, per-bot
//! voice selection, and Show-and-Tell utterance capture implementing `voice.stream/v1`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use sql_ledger::SqlLedger;
use tokio::sync::Notify;
use voice_port::{PointerHint, TtsRequest, VadState, VoiceError, VoiceStreamPort, VoiceUtterance};

use crate::VoiceEngineError;
use crate::chunker::{ChunkOptions, split_speakable_chunks};
use crate::drivers::{SttDriver, SyntheticTtsDriver, TtsDriver, build_utterance, validate_pointer_hint};
use crate::paths::{KOKORO_DEFAULT_VOICE, PIPER_DEFAULT_VOICE};
use crate::store::VoiceStore;

/// Active speech synthesis / playback state tracked by `VoiceEngineCoordinator`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    Idle,
    Synthesizing {
        generation: u64,
        chunks_total: usize,
        chunks_done: usize,
    },
    Speaking {
        generation: u64,
        chunks_total: usize,
        chunks_done: usize,
    },
    Interrupted {
        generation: u64,
    },
}

/// One synthesized clause/sentence chunk ready for streaming playback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpokenChunk {
    pub index: usize,
    pub text: String,
    pub audio: Vec<u8>,
    pub mime_type: &'static str,
    pub generation: u64,
}

/// Coordinates TTS synthesis, STT transcription, VAD state, per-bot voices, and barge-in.
pub struct VoiceEngineCoordinator {
    vad_state: AtomicU8,
    generation: AtomicU64,
    current_cancel: Mutex<Arc<AtomicBool>>,
    cancel_notify: Arc<Notify>,
    playback_state: Mutex<PlaybackState>,
    bot_voices: RwLock<HashMap<(String, String), String>>,
    default_voice: RwLock<String>,
    chunk_options: RwLock<ChunkOptions>,
    tts: Arc<dyn TtsDriver>,
    stt: Arc<dyn SttDriver>,
}

impl VoiceEngineCoordinator {
    pub fn new(tts: Arc<dyn TtsDriver>, stt: Arc<dyn SttDriver>) -> Self {
        Self {
            vad_state: AtomicU8::new(vad_to_u8(VadState::Silence)),
            generation: AtomicU64::new(0),
            current_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            cancel_notify: Arc::new(Notify::new()),
            playback_state: Mutex::new(PlaybackState::Idle),
            bot_voices: RwLock::new(HashMap::new()),
            default_voice: RwLock::new(KOKORO_DEFAULT_VOICE.to_string()),
            chunk_options: RwLock::new(ChunkOptions::default()),
            tts,
            stt,
        }
    }

    /// Convenience constructor using the deterministic pure-Rust PCM/WAV TTS driver.
    pub fn with_synthetic_tts(stt: Arc<dyn SttDriver>) -> Self {
        Self::new(Arc::new(SyntheticTtsDriver::default()), stt)
    }

    /// Loads global voice settings and all per-bot voice profiles from `SqlLedger`.
    pub fn sync_from_ledger(&self, ledger: &SqlLedger) -> Result<(), VoiceEngineError> {
        let settings = VoiceStore::load_settings(ledger)?;
        let profiles = VoiceStore::list_all_profiles(ledger)?;
        {
            let mut default = self.default_voice.write().unwrap_or_else(|e| e.into_inner());
            *default = settings.default_voice;
        }
        {
            let mut opts = self.chunk_options.write().unwrap_or_else(|e| e.into_inner());
            opts.first_chunk_min_chars = settings.first_chunk_min_chars;
            opts.soft_clause_chars = settings.soft_clause_chars;
            opts.max_chunk_chars = settings.max_chunk_chars;
        }
        {
            let mut map = self.bot_voices.write().unwrap_or_else(|e| e.into_inner());
            map.clear();
            for profile in profiles {
                map.insert((profile.bot_id, profile.engine), profile.voice_id);
            }
        }
        Ok(())
    }

    pub fn set_chunk_options(&self, opts: ChunkOptions) {
        let mut guard = self.chunk_options.write().unwrap_or_else(|e| e.into_inner());
        *guard = opts;
    }

    pub fn chunk_options(&self) -> ChunkOptions {
        self.chunk_options
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Assigns an in-memory per-bot voice selection for the specified engine.
    pub fn select_bot_voice(
        &self,
        bot_id: impl Into<String>,
        engine: impl Into<String>,
        voice_id: impl Into<String>,
    ) {
        let mut map = self.bot_voices.write().unwrap_or_else(|e| e.into_inner());
        map.insert((bot_id.into(), engine.into()), voice_id.into());
    }

    /// Resolves which voice ID should speak for `bot_id` on `engine`.
    pub fn resolve_voice(
        &self,
        bot_id: Option<&str>,
        engine: &str,
        explicit_voice: Option<&str>,
    ) -> String {
        if let Some(v) = explicit_voice.map(str::trim).filter(|s| !s.is_empty()) {
            return v.to_string();
        }
        if let Some(id) = bot_id {
            let map = self.bot_voices.read().unwrap_or_else(|e| e.into_inner());
            if let Some(voice) = map.get(&(id.to_string(), engine.to_string())) {
                return voice.clone();
            }
        }
        let default = self
            .default_voice
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !default.is_empty() {
            default
        } else if engine == "piper" {
            PIPER_DEFAULT_VOICE.to_string()
        } else {
            KOKORO_DEFAULT_VOICE.to_string()
        }
    }

    pub fn set_vad_state(&self, state: VadState) {
        self.vad_state.store(vad_to_u8(state), Ordering::Release);
    }

    pub fn playback_state(&self) -> PlaybackState {
        self.playback_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn active_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn active_cancel_token(&self) -> Arc<AtomicBool> {
        self.current_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Immediately cancels active synthesis/playback (barge-in cut-in).
    ///
    /// Returns the new monotonic barge-in generation ID.
    pub fn interrupt(&self) -> u64 {
        let token = {
            let guard = self.current_cancel.lock().unwrap_or_else(|e| e.into_inner());
            guard.clone()
        };
        token.store(true, Ordering::Release);
        let generation_id = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut state = self.playback_state.lock().unwrap_or_else(|e| e.into_inner());
            *state = PlaybackState::Interrupted {
                generation: generation_id,
            };
        }
        self.cancel_notify.notify_waiters();
        generation_id
    }

    fn begin_playback(&self, interrupt_existing: bool) -> (u64, Arc<AtomicBool>) {
        let fresh = Arc::new(AtomicBool::new(false));
        let previous = {
            let mut guard = self.current_cancel.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *guard, fresh.clone())
        };
        if interrupt_existing {
            previous.store(true, Ordering::Release);
            self.cancel_notify.notify_waiters();
        }
        let generation_id = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        (generation_id, fresh)
    }

    /// Streams synthesized chunks for `text`, delivering each chunk immediately to `on_chunk`.
    ///
    /// Honors per-generation `AtomicBool` barge-in cancellation before and after every chunk.
    pub async fn speak_streamed<F>(
        &self,
        text: &str,
        bot_id: Option<&str>,
        voice_id: Option<&str>,
        interrupt_existing: bool,
        mut on_chunk: F,
    ) -> Result<Vec<SpokenChunk>, VoiceEngineError>
    where
        F: FnMut(&SpokenChunk) + Send,
    {
        if !self.tts.is_available() {
            return Err(VoiceEngineError::EngineNotLoaded(
                self.tts.engine_id().to_string(),
            ));
        }

        let (generation_id, cancel) = self.begin_playback(interrupt_existing);
        let opts = self.chunk_options();
        let split = split_speakable_chunks(text, &opts, &cancel);
        if split.cancelled {
            return Err(VoiceEngineError::Cancelled);
        }

        let total = split.chunks.len();
        if total == 0 {
            let mut state = self.playback_state.lock().unwrap_or_else(|e| e.into_inner());
            *state = PlaybackState::Idle;
            return Ok(Vec::new());
        }

        let resolved_voice = self.resolve_voice(bot_id, self.tts.engine_id(), voice_id);
        {
            let mut state = self.playback_state.lock().unwrap_or_else(|e| e.into_inner());
            *state = PlaybackState::Synthesizing {
                generation: generation_id,
                chunks_total: total,
                chunks_done: 0,
            };
        }

        let mut produced = Vec::with_capacity(total);
        for (idx, chunk_text) in split.chunks.into_iter().enumerate() {
            if cancel.load(Ordering::Acquire) {
                return Err(VoiceEngineError::Cancelled);
            }
            let audio = self
                .tts
                .synthesize(&chunk_text, &resolved_voice, cancel.clone())
                .await?;
            if cancel.load(Ordering::Acquire) {
                return Err(VoiceEngineError::Cancelled);
            }
            let spoken = SpokenChunk {
                index: idx,
                text: chunk_text,
                audio,
                mime_type: self.tts.mime_type(),
                generation: generation_id,
            };
            {
                let mut state = self.playback_state.lock().unwrap_or_else(|e| e.into_inner());
                *state = PlaybackState::Speaking {
                    generation: generation_id,
                    chunks_total: total,
                    chunks_done: idx + 1,
                };
            }
            on_chunk(&spoken);
            produced.push(spoken);
        }

        {
            let mut state = self.playback_state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                *state,
                PlaybackState::Speaking { generation, .. }
                    | PlaybackState::Synthesizing { generation, .. }
                    if generation == generation_id
            ) {
                *state = PlaybackState::Idle;
            }
        }
        Ok(produced)
    }

    /// Captures a Show-and-Tell `VoiceUtterance` from a WAV recording and optional `PointerHint`.
    pub async fn capture_utterance(
        &self,
        wav_bytes: &[u8],
        source: impl Into<String>,
        pointer: Option<PointerHint>,
    ) -> Result<VoiceUtterance, VoiceEngineError> {
        let validated_pointer = pointer.map(validate_pointer_hint).transpose()?;
        if !self.stt.is_available() {
            return Err(VoiceEngineError::EngineNotLoaded(
                self.stt.engine_id().to_string(),
            ));
        }

        // Use a dedicated token so a prior TTS barge-in interrupt() never poisons STT capture.
        let cancel = Arc::new(AtomicBool::new(false));
        self.set_vad_state(VadState::SpeechStarted);
        self.set_vad_state(VadState::Speaking);
        let result = self.stt.transcribe(wav_bytes, cancel).await;
        self.set_vad_state(VadState::SpeechEnded);
        self.set_vad_state(VadState::Silence);

        let text = result?;
        build_utterance(text, source, validated_pointer)
    }
}

impl VoiceStreamPort for VoiceEngineCoordinator {
    fn vad_state(&self) -> VadState {
        u8_to_vad(self.vad_state.load(Ordering::Acquire))
    }

    fn speak(&self, req: TtsRequest) -> Result<(), VoiceError> {
        if !self.tts.is_available() {
            return Err(VoiceError::EngineNotLoaded(
                self.tts.engine_id().to_string(),
            ));
        }
        let voice_opt = if req.voice_id.trim().is_empty() {
            None
        } else {
            Some(req.voice_id.as_str())
        };
        let fut = self.speak_streamed(&req.text, None, voice_opt, req.interrupt, |_| {});
        let result = run_future_sync(fut);
        match result {
            Ok(_) | Err(VoiceEngineError::Cancelled) => Ok(()),
            Err(VoiceEngineError::EngineNotLoaded(e)) => Err(VoiceError::EngineNotLoaded(e)),
            Err(other) => Err(VoiceError::DeviceUnavailable(other.to_string())),
        }
    }

    fn stop_speaking(&self) {
        let _ = self.interrupt();
    }
}

fn run_future_sync<F>(fut: F) -> Result<F::Output, VoiceEngineError>
where
    F: std::future::Future + Send,
    F::Output: Send,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            Ok(tokio::task::block_in_place(|| handle.block_on(fut)))
        }
        _ => std::thread::scope(|scope| {
            let join = scope.spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                Ok::<_, std::io::Error>(rt.block_on(fut))
            });
            join.join()
                .map_err(|_| {
                    VoiceEngineError::SynthesisFailed("voice worker thread panicked".into())
                })?
                .map_err(VoiceEngineError::Io)
        }),
    }
}

fn vad_to_u8(state: VadState) -> u8 {
    match state {
        VadState::Silence => 0,
        VadState::SpeechStarted => 1,
        VadState::Speaking => 2,
        VadState::SpeechEnded => 3,
    }
}

fn u8_to_vad(v: u8) -> VadState {
    match v {
        1 => VadState::SpeechStarted,
        2 => VadState::Speaking,
        3 => VadState::SpeechEnded,
        _ => VadState::Silence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::BoxFuture;
    use crate::store::{VoiceProfile, VoiceSettings};
    use crate::wav::{encode_wav_i16, is_valid_wav};
    use std::time::Instant;

    struct MockStt {
        reply: String,
    }

    impl SttDriver for MockStt {
        fn engine_id(&self) -> &str {
            "mock-stt"
        }

        fn is_available(&self) -> bool {
            true
        }

        fn transcribe<'a>(
            &'a self,
            _wav_bytes: &'a [u8],
            cancel: Arc<AtomicBool>,
        ) -> BoxFuture<'a, Result<String, VoiceEngineError>> {
            let reply = self.reply.clone();
            Box::pin(async move {
                if cancel.load(Ordering::Acquire) {
                    return Err(VoiceEngineError::Cancelled);
                }
                Ok(reply)
            })
        }
    }

    struct SlowTts;

    impl TtsDriver for SlowTts {
        fn engine_id(&self) -> &str {
            "slow-tts"
        }

        fn is_available(&self) -> bool {
            true
        }

        fn synthesize<'a>(
            &'a self,
            _text: &'a str,
            _voice_id: &'a str,
            cancel: Arc<AtomicBool>,
        ) -> BoxFuture<'a, Result<Vec<u8>, VoiceEngineError>> {
            Box::pin(async move {
                for _ in 0..200 {
                    if cancel.load(Ordering::Acquire) {
                        return Err(VoiceEngineError::Cancelled);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                }
                Ok(encode_wav_i16(&[0; 32], 16_000, 1).unwrap())
            })
        }
    }

    #[tokio::test]
    async fn streams_chunks_with_per_bot_voice_and_captures_show_and_tell_utterance() {
        let mut ledger = SqlLedger::open_in_memory().unwrap();
        VoiceStore::apply_migrations(&mut ledger).unwrap();
        VoiceStore::save_settings(
            &mut ledger,
            &VoiceSettings {
                reply_engine: "synthetic".into(),
                default_voice: "af_heart".into(),
                ..Default::default()
            },
        )
        .unwrap();
        VoiceStore::set_bot_voice(
            &mut ledger,
            &VoiceProfile::new("planner", "synthetic", "bm_george"),
        )
        .unwrap();

        let coord = Arc::new(VoiceEngineCoordinator::with_synthetic_tts(Arc::new(MockStt {
            reply: "Click that second tab instead".into(),
        })));
        coord.sync_from_ledger(&ledger).unwrap();
        assert_eq!(
            coord.resolve_voice(Some("planner"), "synthetic", None),
            "bm_george"
        );
        assert_eq!(
            coord.resolve_voice(Some("other"), "synthetic", None),
            "af_heart"
        );

        let mut streamed_texts = Vec::new();
        let chunks = coord
            .speak_streamed(
                "Sure! I can open that tab right away.",
                Some("planner"),
                None,
                true,
                |c| {
                    assert!(is_valid_wav(&c.audio));
                    streamed_texts.push(c.text.clone());
                },
            )
            .await
            .unwrap();
        assert_eq!(chunks.len(), 2);
        assert_eq!(streamed_texts[0], "Sure!");
        assert_eq!(coord.playback_state(), PlaybackState::Idle);

        let wav = encode_wav_i16(&[0; 64], 16_000, 1).unwrap();
        let u = coord
            .capture_utterance(
                &wav,
                "local-mic",
                Some(PointerHint {
                    display_id: 0,
                    norm_x: 0.42,
                    norm_y: 0.08,
                }),
            )
            .await
            .unwrap();
        assert_eq!(u.text, "Click that second tab instead");
        assert_eq!(u.source, "local-mic");
        assert_eq!(u.pointer.unwrap().norm_x, 0.42);
        assert_eq!(coord.vad_state(), VadState::Silence);
    }

    #[tokio::test]
    async fn barge_in_interrupt_cancels_active_speech_under_15ms() {
        let coord = Arc::new(VoiceEngineCoordinator::new(
            Arc::new(SlowTts),
            Arc::new(MockStt {
                reply: "stop".into(),
            }),
        ));

        let worker = coord.clone();
        let handle = tokio::spawn(async move {
            worker
                .speak_streamed(
                    "First long sentence here. Second sentence follows.",
                    None,
                    None,
                    true,
                    |_| {},
                )
                .await
        });

        // Wait until synthesis has actively started.
        while !matches!(coord.playback_state(), PlaybackState::Synthesizing { .. }) {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }

        let started = Instant::now();
        coord.interrupt();
        let res = handle.await.unwrap();
        let elapsed = started.elapsed();

        assert!(matches!(res, Err(VoiceEngineError::Cancelled)));
        assert!(
            elapsed < std::time::Duration::from_millis(15),
            "barge-in took {elapsed:?} (must be < 15ms)"
        );
        assert!(matches!(
            coord.playback_state(),
            PlaybackState::Interrupted { .. }
        ));
    }

    #[test]
    fn voice_stream_port_speak_and_stop_work_sync() {
        let coord = VoiceEngineCoordinator::with_synthetic_tts(Arc::new(MockStt {
            reply: "ok".into(),
        }));
        coord
            .speak(TtsRequest {
                text: "Hello from VoiceStreamPort.".into(),
                voice_id: "3".into(),
                interrupt: true,
            })
            .unwrap();
        coord.stop_speaking();
        assert!(matches!(
            coord.playback_state(),
            PlaybackState::Interrupted { .. }
        ));
    }

    #[tokio::test]
    async fn interrupt_does_not_poison_subsequent_capture_utterance() {
        let coord = VoiceEngineCoordinator::with_synthetic_tts(Arc::new(MockStt {
            reply: "Open the terminal pane".into(),
        }));
        coord.interrupt();
        let wav = encode_wav_i16(&[0; 32], 16_000, 1).unwrap();
        let utterance = coord
            .capture_utterance(
                &wav,
                "local-mic",
                Some(PointerHint {
                    display_id: 0,
                    norm_x: 0.5,
                    norm_y: 0.5,
                }),
            )
            .await
            .unwrap();
        assert_eq!(utterance.text, "Open the terminal pane");
        assert_eq!(coord.vad_state(), VadState::Silence);
    }
}
