//! Pure-Rust PCM/WAV encoding, header validation, and deterministic offline tone fallback.

use crate::VoiceEngineError;

/// Parsed RIFF/WAVE PCM header metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavHeader {
    pub audio_format: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub byte_rate: u32,
    pub block_align: u16,
    pub bits_per_sample: u16,
    pub data_offset: usize,
    pub data_len: u32,
}

impl WavHeader {
    /// Duration of the PCM payload in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        if self.byte_rate == 0 {
            return 0;
        }
        (u64::from(self.data_len) * 1000) / u64::from(self.byte_rate)
    }
}

/// Encodes interleaved 16-bit signed linear PCM samples into a canonical 44-byte RIFF/WAVE buffer.
pub fn encode_wav_i16(
    samples: &[i16],
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<u8>, VoiceEngineError> {
    if sample_rate == 0 {
        return Err(VoiceEngineError::InvalidInput(
            "sample_rate must be > 0".into(),
        ));
    }
    if channels == 0 {
        return Err(VoiceEngineError::InvalidInput(
            "channels must be > 0".into(),
        ));
    }
    if !samples.len().is_multiple_of(usize::from(channels)) {
        return Err(VoiceEngineError::InvalidInput(
            "sample count must be a multiple of channel count".into(),
        ));
    }

    let data_bytes_usize = samples
        .len()
        .checked_mul(2)
        .ok_or_else(|| VoiceEngineError::InvalidInput("pcm payload too large".into()))?;
    let data_bytes = u32::try_from(data_bytes_usize)
        .map_err(|_| VoiceEngineError::InvalidInput("pcm payload exceeds WAV u32 limit".into()))?;
    let riff_chunk_size = 36u32
        .checked_add(data_bytes)
        .ok_or_else(|| VoiceEngineError::InvalidInput("WAV chunk size overflow".into()))?;
    let block_align = channels
        .checked_mul(2)
        .ok_or_else(|| VoiceEngineError::InvalidInput("block_align overflow".into()))?;
    let byte_rate = sample_rate
        .checked_mul(u32::from(block_align))
        .ok_or_else(|| VoiceEngineError::InvalidInput("byte_rate overflow".into()))?;

    let mut out = Vec::with_capacity(44 + data_bytes_usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_chunk_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk length
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format tag
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(out)
}

/// Validates and parses a RIFF/WAVE header, walking optional extra chunks before `data`.
pub fn parse_wav_header(bytes: &[u8]) -> Result<WavHeader, VoiceEngineError> {
    if bytes.len() < 44 {
        return Err(VoiceEngineError::BadAudio(
            "buffer shorter than 44-byte WAV header".into(),
        ));
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(VoiceEngineError::BadAudio(
            "missing RIFF/WAVE magic bytes".into(),
        ));
    }

    let mut pos = 12usize;
    let mut fmt: Option<(u16, u16, u32, u32, u16, u16)> = None;
    let mut data: Option<(usize, u32)> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]);
        let payload_start = pos + 8;
        let payload_len = usize::try_from(chunk_len)
            .map_err(|_| VoiceEngineError::BadAudio("WAV chunk length overflow".into()))?;
        let payload_end = payload_start
            .checked_add(payload_len)
            .ok_or_else(|| VoiceEngineError::BadAudio("WAV chunk end overflow".into()))?;
        if payload_end > bytes.len() {
            return Err(VoiceEngineError::BadAudio(
                "WAV chunk extends past end of buffer".into(),
            ));
        }

        if chunk_id == b"fmt " {
            if payload_len < 16 {
                return Err(VoiceEngineError::BadAudio("fmt chunk too short".into()));
            }
            let audio_format = u16::from_le_bytes([bytes[payload_start], bytes[payload_start + 1]]);
            let channels = u16::from_le_bytes([bytes[payload_start + 2], bytes[payload_start + 3]]);
            let sample_rate = u32::from_le_bytes([
                bytes[payload_start + 4],
                bytes[payload_start + 5],
                bytes[payload_start + 6],
                bytes[payload_start + 7],
            ]);
            let byte_rate = u32::from_le_bytes([
                bytes[payload_start + 8],
                bytes[payload_start + 9],
                bytes[payload_start + 10],
                bytes[payload_start + 11],
            ]);
            let block_align =
                u16::from_le_bytes([bytes[payload_start + 12], bytes[payload_start + 13]]);
            let bits_per_sample =
                u16::from_le_bytes([bytes[payload_start + 14], bytes[payload_start + 15]]);
            fmt = Some((
                audio_format,
                channels,
                sample_rate,
                byte_rate,
                block_align,
                bits_per_sample,
            ));
        } else if chunk_id == b"data" {
            data = Some((payload_start, chunk_len));
            break;
        }

        // RIFF chunks are word-aligned (padded to even byte boundary).
        let pad = payload_len & 1;
        pos = payload_end.saturating_add(pad);
    }

    let (audio_format, channels, sample_rate, byte_rate, block_align, bits_per_sample) =
        fmt.ok_or_else(|| VoiceEngineError::BadAudio("missing WAV fmt chunk".into()))?;
    let (data_offset, data_len) =
        data.ok_or_else(|| VoiceEngineError::BadAudio("missing WAV data chunk".into()))?;

    if channels == 0 || sample_rate == 0 || bits_per_sample == 0 {
        return Err(VoiceEngineError::BadAudio(
            "invalid zero parameter in WAV fmt chunk".into(),
        ));
    }

    Ok(WavHeader {
        audio_format,
        channels,
        sample_rate,
        byte_rate,
        block_align,
        bits_per_sample,
        data_offset,
        data_len,
    })
}

/// Returns `true` when `bytes` begins with a structurally valid RIFF/WAVE header.
pub fn is_valid_wav(bytes: &[u8]) -> bool {
    parse_wav_header(bytes).is_ok()
}

/// Pure-Rust deterministic PCM/WAV generator fallback for offline testing.
///
/// Produces a smooth, click-free mono 16-bit sine tone whose base frequency is derived from
/// `voice_id` and whose duration scales deterministically with `text` length (bounded to
/// `60ms..=2000ms`).
pub fn synthesize_tone_wav(text: &str, sample_rate: u32, voice_id: &str) -> Vec<u8> {
    let rate = sample_rate.max(8_000);
    let voice_hash = voice_id
        .bytes()
        .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(u32::from(b)));
    // Range ~180 Hz .. 435 Hz so distinct voice IDs yield distinct deterministic pitches.
    let base_freq_hz = 180.0_f64 + f64::from(voice_hash % 256);

    let char_count = text.chars().count();
    let duration_ms = (char_count as u64).saturating_mul(22).clamp(60, 2_000);
    let total_samples = ((u64::from(rate) * duration_ms) / 1000) as usize;
    let fade_samples = (total_samples / 10).clamp(1, (rate as usize) / 50);

    let mut samples = Vec::with_capacity(total_samples);
    let amplitude = 0.25_f64 * f64::from(i16::MAX);
    let tau = std::f64::consts::TAU;

    for i in 0..total_samples {
        let t = (i as f64) / f64::from(rate);
        let env = if i < fade_samples {
            (i as f64) / (fade_samples as f64)
        } else if i >= total_samples - fade_samples {
            ((total_samples - 1 - i) as f64) / (fade_samples as f64)
        } else {
            1.0
        };
        let value = (tau * base_freq_hz * t).sin() * amplitude * env;
        samples.push(value.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16);
    }

    // `rate >= 8_000`, `channels == 1`, `total_samples <= 2s * rate` cannot fail for valid inputs.
    encode_wav_i16(&samples, rate, 1).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_parses_canonical_wav_header() {
        let samples = vec![0i16, 1000, -1000, 16000, -16000, 0];
        let wav = encode_wav_i16(&samples, 16_000, 1).unwrap();
        assert_eq!(wav.len(), 44 + samples.len() * 2);
        let hdr = parse_wav_header(&wav).unwrap();
        assert_eq!(hdr.audio_format, 1);
        assert_eq!(hdr.channels, 1);
        assert_eq!(hdr.sample_rate, 16_000);
        assert_eq!(hdr.byte_rate, 32_000);
        assert_eq!(hdr.block_align, 2);
        assert_eq!(hdr.bits_per_sample, 16);
        assert_eq!(hdr.data_offset, 44);
        assert_eq!(hdr.data_len, 12);
    }

    #[test]
    fn tone_generator_is_deterministic_and_voice_sensitive() {
        let a1 = synthesize_tone_wav("Hello world", 24_000, "af_heart");
        let a2 = synthesize_tone_wav("Hello world", 24_000, "af_heart");
        let b = synthesize_tone_wav("Hello world", 24_000, "am_adam");
        assert_eq!(a1, a2);
        assert_ne!(a1, b);
        let hdr = parse_wav_header(&a1).unwrap();
        assert_eq!(hdr.sample_rate, 24_000);
        assert_eq!(hdr.channels, 1);
        assert!(hdr.duration_ms() >= 60);
    }

    #[test]
    fn rejects_corrupt_or_truncated_wav() {
        assert!(!is_valid_wav(b"not a wav"));
        let mut wav = encode_wav_i16(&[0; 16], 16_000, 1).unwrap();
        wav.truncate(50);
        assert!(parse_wav_header(&wav).is_err());
    }
}
