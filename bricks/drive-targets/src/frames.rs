//! Dirty-region frame buffer + PNG/RGBA preview metadata for streaming to the Artifact Stage.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, Utc};
use computer_drive::{
    ComputerDriveCoordinator, DisplayGeometry, DriveError, DriveTargetKind, DriveTargetPort,
    frame_changed,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
/// Default cap for inline `data:` URL previews (bytes of encoded PNG before base64).
pub const DEFAULT_MAX_PREVIEW_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameFormat {
    Png,
    Rgba,
    Unknown,
}

impl FrameFormat {
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Rgba => "application/x-catbot-rgba8",
            Self::Unknown => "application/octet-stream",
        }
    }
}

/// Pixel-free (unless `data_url` is populated) metadata describing one captured frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramePreview {
    pub frame_id: Uuid,
    /// Monotonic sequence number within this buffer (starts at 1).
    pub seq: u64,
    pub captured_at: DateTime<Utc>,
    pub target_kind: Option<DriveTargetKind>,
    /// Format of the captured source bytes.
    pub source_format: FrameFormat,
    /// MIME type of `data_url` (always `image/png` when present).
    pub mime_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub byte_len: usize,
    /// `false` when the frame is identical (within threshold) to the previous one.
    pub changed: bool,
    /// Inline `data:image/png;base64,...` preview, only for changed frames under the size cap.
    pub data_url: Option<String>,
}

/// Keeps the previous frame and reports whether new frames are dirty (skip VLM grounding if not).
#[derive(Debug, Clone)]
pub struct DriveFrameBuffer {
    min_changed_bytes: usize,
    max_preview_bytes: usize,
    include_data_url: bool,
    last_frame: Option<Vec<u8>>,
    last_preview: Option<FramePreview>,
    seq: u64,
}

impl Default for DriveFrameBuffer {
    fn default() -> Self {
        Self::new(64)
    }
}

impl DriveFrameBuffer {
    pub fn new(min_changed_bytes: usize) -> Self {
        Self {
            min_changed_bytes: min_changed_bytes.max(1),
            max_preview_bytes: DEFAULT_MAX_PREVIEW_BYTES,
            include_data_url: true,
            last_frame: None,
            last_preview: None,
            seq: 0,
        }
    }

    pub fn with_max_preview_bytes(mut self, max: usize) -> Self {
        self.max_preview_bytes = max;
        self
    }

    /// Disables inline base64 previews (metadata only, e.g. for audit/telemetry streams).
    pub fn without_data_url(mut self) -> Self {
        self.include_data_url = false;
        self
    }

    pub fn last_preview(&self) -> Option<&FramePreview> {
        self.last_preview.as_ref()
    }

    pub fn frames_seen(&self) -> u64 {
        self.seq
    }

    pub fn reset(&mut self) {
        self.last_frame = None;
        self.last_preview = None;
    }

    fn is_dirty(&self, bytes: &[u8]) -> bool {
        match &self.last_frame {
            None => true,
            Some(prev) => frame_changed(prev, bytes, self.min_changed_bytes),
        }
    }

    fn record(
        &mut self,
        bytes: Vec<u8>,
        source_format: FrameFormat,
        dims: Option<(u32, u32)>,
        target_kind: Option<DriveTargetKind>,
        png_for_preview: Option<Vec<u8>>,
    ) -> FramePreview {
        let changed = self.is_dirty(&bytes);
        self.seq += 1;
        let data_url = if changed && self.include_data_url {
            png_for_preview
                .filter(|p| p.len() <= self.max_preview_bytes)
                .map(|p| format!("data:image/png;base64,{}", BASE64.encode(p)))
        } else {
            None
        };
        let preview = FramePreview {
            frame_id: Uuid::new_v4(),
            seq: self.seq,
            captured_at: Utc::now(),
            target_kind,
            source_format,
            mime_type: if data_url.is_some() || source_format == FrameFormat::Png {
                FrameFormat::Png.mime_type().into()
            } else {
                source_format.mime_type().into()
            },
            width: dims.map(|d| d.0),
            height: dims.map(|d| d.1),
            byte_len: bytes.len(),
            changed,
            data_url,
        };
        self.last_frame = Some(bytes);
        self.last_preview = Some(preview.clone());
        preview
    }

    /// Pushes an encoded PNG frame (dirty check on encoded bytes; identical pixels ⇒ identical PNG).
    pub fn push_png(&mut self, png: Vec<u8>, target_kind: Option<DriveTargetKind>) -> FramePreview {
        let dims = png_dimensions(&png);
        let preview = is_png(&png).then(|| png.clone());
        self.record(png, FrameFormat::Png, dims, target_kind, preview)
    }

    /// Pushes a raw RGBA8 frame (`width * height * 4` bytes); previews are PNG-encoded on change.
    pub fn push_rgba(
        &mut self,
        rgba: Vec<u8>,
        width: u32,
        height: u32,
        target_kind: Option<DriveTargetKind>,
    ) -> Result<FramePreview, DriveError> {
        let expected = rgba_len(width, height)?;
        if rgba.len() != expected {
            return Err(DriveError::Actuator(format!(
                "RGBA frame is {} bytes, expected {expected} for {width}x{height}",
                rgba.len()
            )));
        }
        let changed = self.is_dirty(&rgba);
        let png = if changed && self.include_data_url && expected <= self.max_preview_bytes {
            Some(encode_rgba_png(width, height, &rgba)?)
        } else {
            None
        };
        Ok(self.record(
            rgba,
            FrameFormat::Rgba,
            Some((width, height)),
            target_kind,
            png,
        ))
    }

    /// Auto-detects PNG vs. raw RGBA (sized from `geom`'s physical extent) vs. unknown bytes.
    pub fn push_auto(
        &mut self,
        bytes: Vec<u8>,
        geom: Option<&DisplayGeometry>,
        target_kind: Option<DriveTargetKind>,
    ) -> FramePreview {
        if is_png(&bytes) {
            return self.push_png(bytes, target_kind);
        }
        if let Some((w, h)) = geom.map(physical_extent)
            && rgba_len(w, h).is_ok_and(|n| n == bytes.len())
            && let Ok(p) = self.push_rgba(bytes.clone(), w, h, target_kind)
        {
            return p;
        }
        self.record(bytes, FrameFormat::Unknown, None, target_kind, None)
    }

    /// Captures through [`ComputerDriveCoordinator::safe_capture`] (kill switch + `blocked_apps`
    /// enforced — never bypassed) and records the resulting frame.
    pub fn capture_via(
        &mut self,
        coordinator: &ComputerDriveCoordinator,
        target: &dyn DriveTargetPort,
    ) -> Result<FramePreview, DriveError> {
        let bytes = coordinator.safe_capture(target)?;
        let geom = target.display_geometry();
        Ok(self.push_auto(bytes, Some(&geom), Some(target.kind())))
    }
}

/// Physical pixel extent `(width, height)` of a display (`logical * scale`, rounded).
pub fn physical_extent(geom: &DisplayGeometry) -> (u32, u32) {
    let scale = if geom.scale_factor.is_finite() && geom.scale_factor > 0.0 {
        geom.scale_factor
    } else {
        1.0
    };
    (
        (f64::from(geom.logical_width) * scale).round() as u32,
        (f64::from(geom.logical_height) * scale).round() as u32,
    )
}

fn rgba_len(width: u32, height: u32) -> Result<usize, DriveError> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .filter(|n| *n > 0)
        .ok_or_else(|| DriveError::Actuator(format!("invalid RGBA dimensions {width}x{height}")))
}

pub fn is_png(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[..8] == PNG_SIGNATURE
}

/// Reads `(width, height)` from a PNG IHDR chunk without decoding pixels.
pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !is_png(bytes) || bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((w, h))
}

fn crc32(chunks: &[&[u8]]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for data in chunks {
        for &b in *data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

/// Dependency-free RGBA8 → PNG encoder (zlib "stored" blocks; preview-grade, not size-optimal).
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, DriveError> {
    let expected = rgba_len(width, height)?;
    if rgba.len() != expected {
        return Err(DriveError::Actuator(format!(
            "RGBA buffer is {} bytes, expected {expected}",
            rgba.len()
        )));
    }
    let row = width as usize * 4;
    let mut raw = Vec::with_capacity(expected + height as usize);
    for line in rgba.chunks_exact(row) {
        raw.push(0); // filter: None
        raw.extend_from_slice(line);
    }

    let mut zlib = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 16);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, block) in blocks.iter().enumerate() {
        let last = i + 1 == blocks.len();
        zlib.push(u8::from(last));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit, RGBA, deflate, adaptive, no interlace

    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(&PNG_SIGNATURE);
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &zlib);
    push_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_encoder_emits_valid_structure_and_dimensions() {
        let rgba: Vec<u8> = (0..(3 * 2 * 4)).map(|i| i as u8).collect();
        let png = encode_rgba_png(3, 2, &rgba).unwrap();
        assert!(is_png(&png));
        assert_eq!(png_dimensions(&png), Some((3, 2)));
        // Canonical IEND chunk CRC.
        assert_eq!(&png[png.len() - 4..], &[0xAE, 0x42, 0x60, 0x82]);
        // Known CRC-32 / Adler-32 test vectors.
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        assert!(encode_rgba_png(3, 2, &rgba[..5]).is_err());
        assert!(encode_rgba_png(0, 2, &[]).is_err());
    }

    #[test]
    fn png_encoder_splits_large_frames_into_stored_blocks() {
        let (w, h) = (200u32, 100u32); // 80_100 raw bytes ⇒ 2 stored blocks
        let rgba = vec![7u8; (w * h * 4) as usize];
        let png = encode_rgba_png(w, h, &rgba).unwrap();
        assert_eq!(png_dimensions(&png), Some((w, h)));
        assert!(png.len() > rgba.len());
    }

    #[test]
    fn frame_buffer_detects_dirty_frames_and_emits_previews() {
        let mut fb = DriveFrameBuffer::new(1);
        let a = vec![0u8; 2 * 2 * 4];
        let p1 = fb
            .push_rgba(a.clone(), 2, 2, Some(DriveTargetKind::VirtualDesktop))
            .unwrap();
        assert!(p1.changed);
        assert_eq!(p1.seq, 1);
        assert_eq!(p1.mime_type, "image/png");
        assert!(
            p1.data_url
                .as_deref()
                .unwrap()
                .starts_with("data:image/png;base64,iVBORw0KGgo")
        );

        let p2 = fb.push_rgba(a.clone(), 2, 2, None).unwrap();
        assert!(!p2.changed);
        assert!(p2.data_url.is_none());

        let mut b = a.clone();
        b[5] = 255;
        let p3 = fb.push_rgba(b, 2, 2, None).unwrap();
        assert!(p3.changed);
        assert_eq!(fb.frames_seen(), 3);
        assert!(fb.push_rgba(vec![1, 2, 3], 2, 2, None).is_err());

        // Serializes cleanly for the Artifact Stage stream.
        let json = serde_json::to_value(&p3).unwrap();
        assert_eq!(json["source_format"], "rgba");
        assert_eq!(json["width"], 2);
    }

    #[test]
    fn frame_buffer_threshold_and_auto_detection() {
        let mut fb = DriveFrameBuffer::new(4).without_data_url();
        let png = encode_rgba_png(1, 1, &[1, 2, 3, 4]).unwrap();
        let p = fb.push_auto(png.clone(), None, Some(DriveTargetKind::LiveDesktop));
        assert_eq!(p.source_format, FrameFormat::Png);
        assert_eq!((p.width, p.height), (Some(1), Some(1)));
        assert!(p.data_url.is_none());

        let geom = DisplayGeometry {
            display_id: 0,
            offset_x: 0,
            offset_y: 0,
            logical_width: 2,
            logical_height: 1,
            scale_factor: 1.5, // 3x2 physical (rounded) => 24 bytes RGBA
        };
        assert_eq!(physical_extent(&geom), (3, 2));
        let raw = vec![9u8; 24];
        assert_eq!(
            fb.push_auto(raw.clone(), Some(&geom), None).source_format,
            FrameFormat::Rgba
        );
        // Below the 4-byte threshold: not dirty.
        let mut tweaked = raw.clone();
        tweaked[0] = 0;
        tweaked[1] = 0;
        assert!(!fb.push_auto(tweaked, Some(&geom), None).changed);
        assert_eq!(
            fb.push_auto(vec![1, 2, 3], Some(&geom), None).source_format,
            FrameFormat::Unknown
        );
        fb.reset();
        assert!(fb.last_preview().is_none());
    }
}
