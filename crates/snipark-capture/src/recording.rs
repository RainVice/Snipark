use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use chrono::{DateTime, Local};
use image::codecs::gif::{GifEncoder, Repeat};
use image::imageops::{FilterType, resize};
use image::{Delay, Frame, RgbaImage};
use snipark_domain::{Mp4Quality, RecordingFormat, RecordingScale};

use crate::model::{PixelBuffer, PixelRect};

/// Auto-stop and finalize recording when remaining free disk space drops below 500 MB.
pub const MIN_FREE_DISK_BYTES: u64 = 500 * 1024 * 1024;

/// Bounded RAM budget for queued raw capture frames before dropping oldest frames.
pub const FRAME_QUEUE_BYTE_BUDGET: usize = 64 * 1024 * 1024;

/// Lifetime of click-highlight ripple animation overlaid on recorded frames.
pub const CLICK_RIPPLE_DURATION_MS: u64 = 420;

/// Maximum single GIF frame delay chunk (in ms) so players never stall on huge delays.
const MAX_GIF_CHUNK_MS: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RecordingPhase {
    Preparing = 0,
    Countdown = 1,
    Recording = 2,
    Paused = 3,
    Finalizing = 4,
    Finished = 5,
    Failed = 6,
}

impl RecordingPhase {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Countdown,
            2 => Self::Recording,
            3 => Self::Paused,
            4 => Self::Finalizing,
            5 => Self::Finished,
            6 => Self::Failed,
            _ => Self::Preparing,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingStopReason {
    Completed,
    MaxDuration,
    MaxFileSize,
    LowDiskSpace,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct RecordingSessionConfig {
    pub region: PixelRect,
    pub display_scale: f32,
    pub format: RecordingFormat,
    pub fps: u32,
    pub scale: RecordingScale,
    /// `0` means unlimited edge size (used for GIF).
    pub max_edge: u32,
    pub mp4_quality: Mp4Quality,
    /// `0` means unlimited duration.
    pub max_duration_ms: u64,
    /// `0` means unlimited output bytes (soft/hard guard for GIF).
    pub max_bytes: u64,
    pub min_free_disk_bytes: u64,
    pub record_cursor: bool,
    pub click_highlight: bool,
    pub record_mic: bool,
    pub record_system_audio: bool,
    pub output_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingSummary {
    pub output_path: PathBuf,
    pub format: RecordingFormat,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub bytes: u64,
    pub frames: u64,
    pub dropped_frames: u64,
    pub stop_reason: RecordingStopReason,
}

/// Lock-free atomic state shared between the recording HUD toolbar and background worker thread.
pub struct RecordingControl {
    phase: AtomicU8,
    pub paused: AtomicBool,
    pub mic_muted: AtomicBool,
    pub stop_requested: AtomicBool,
    pub cancel_requested: AtomicBool,
    pub countdown_remaining: AtomicU8,
    pub elapsed_ms: AtomicU64,
    pub frames_written: AtomicU64,
    pub bytes_written: AtomicU64,
    pub dropped_frames: AtomicU64,
}

impl Default for RecordingControl {
    fn default() -> Self {
        Self::new(RecordingPhase::Preparing)
    }
}

impl RecordingControl {
    pub fn new(initial_phase: RecordingPhase) -> Self {
        Self {
            phase: AtomicU8::new(initial_phase as u8),
            paused: AtomicBool::new(false),
            mic_muted: AtomicBool::new(false),
            stop_requested: AtomicBool::new(false),
            cancel_requested: AtomicBool::new(false),
            countdown_remaining: AtomicU8::new(0),
            elapsed_ms: AtomicU64::new(0),
            frames_written: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
            dropped_frames: AtomicU64::new(0),
        }
    }

    pub fn phase(&self) -> RecordingPhase {
        RecordingPhase::from_u8(self.phase.load(Ordering::Acquire))
    }

    pub fn set_phase(&self, phase: RecordingPhase) {
        self.phase.store(phase as u8, Ordering::Release);
    }

    pub fn toggle_pause(&self) -> bool {
        let next = !self.paused.load(Ordering::Acquire);
        self.paused.store(next, Ordering::Release);
        self.set_phase(if next {
            RecordingPhase::Paused
        } else {
            RecordingPhase::Recording
        });
        next
    }
}

/// Computes target encoded `(width, height)` respecting scale, optional max edge cap, and
/// optional even-pixel alignment required by H.264 YUV420 encoders.
pub fn compute_output_dimensions(
    src_w: u32,
    src_h: u32,
    display_scale: f32,
    scale: RecordingScale,
    max_edge: u32,
    align_even: bool,
) -> (u32, u32) {
    let sw = src_w.max(2) as f32;
    let sh = src_h.max(2) as f32;
    let factor = scale.factor(display_scale).clamp(0.1, 1.0);
    let mut w = (sw * factor).round().max(2.0);
    let mut h = (sh * factor).round().max(2.0);

    if max_edge > 0 {
        let longest = w.max(h);
        if longest > max_edge as f32 {
            let cap = max_edge as f32 / longest;
            w = (w * cap).round().max(2.0);
            h = (h * cap).round().max(2.0);
        }
    }

    let mut out_w = w as u32;
    let mut out_h = h as u32;
    if align_even {
        out_w = (out_w & !1).max(2);
        out_h = (out_h & !1).max(2);
    }
    (out_w.max(2), out_h.max(2))
}

/// Estimates target H.264 average bitrate (bps) scaled by resolution, fps, and quality preset.
pub fn estimate_mp4_bitrate_bps(width: u32, height: u32, fps: u32, quality: Mp4Quality) -> u32 {
    let pixels_per_sec = f64::from(width.max(2)) * f64::from(height.max(2)) * f64::from(fps.max(1));
    let bps = pixels_per_sec * f64::from(quality.bits_per_pixel_factor());
    bps.clamp(400_000.0, 28_000_000.0).round() as u32
}

/// Builds a timestamped local recording file path (never stored inside clipboard SQLite DB).
pub fn suggested_recording_path(
    base_dir: &Path,
    format: RecordingFormat,
    now: DateTime<Local>,
) -> PathBuf {
    let stem = format!("Snipark_{}", now.format("%Y%m%d_%H%M%S"));
    base_dir.join(format!("{stem}.{}", format.extension()))
}

/// Formats elapsed milliseconds as `MM:SS` (or `H:MM:SS` when >= 1 hour).
pub fn format_duration_mmss(duration_ms: u64) -> String {
    let total_secs = duration_ms / 1000;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Recorded click ripple event in virtual-screen physical pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClickRipple {
    pub phys_x: i32,
    pub phys_y: i32,
    pub start_ms: u64,
}

/// Draws active click-highlight ripples and an optional high-contrast cursor pointer directly into
/// a captured RGBA `PixelBuffer` so GIF and GDI-fed MP4 captures stay crisp across monitors.
pub fn composite_ripples_and_cursor(
    buf: &mut PixelBuffer,
    region_origin: (i32, i32),
    cursor_phys: Option<(i32, i32)>,
    draw_cursor: bool,
    ripples: &[ClickRipple],
    now_ms: u64,
) {
    let w = buf.width as i32;
    let h = buf.height as i32;

    for ripple in ripples {
        if now_ms < ripple.start_ms {
            continue;
        }
        let age = now_ms - ripple.start_ms;
        if age > CLICK_RIPPLE_DURATION_MS {
            continue;
        }
        let t = age as f32 / CLICK_RIPPLE_DURATION_MS as f32;
        let radius = 8.0 + t * 22.0;
        let alpha = (1.0 - t) * 0.72;
        let cx = ripple.phys_x - region_origin.0;
        let cy = ripple.phys_y - region_origin.1;
        draw_ring_rgba(
            buf,
            RippleRing {
                cx,
                cy,
                radius,
                thickness: 2.8,
                rgb: (59, 130, 246),
                alpha,
            },
        );
        if t < 0.45 {
            let dot_alpha = (1.0 - t / 0.45) * 0.42;
            draw_filled_circle_rgba(buf, cx, cy, 6.0, (250, 204, 21), dot_alpha);
        }
    }

    if draw_cursor && let Some((px_x, px_y)) = cursor_phys {
        let lx = px_x - region_origin.0;
        let ly = px_y - region_origin.1;
        if lx >= -4 && ly >= -4 && lx < w + 4 && ly < h + 4 {
            draw_cursor_arrow(buf, lx, ly);
        }
    }
}

struct RippleRing {
    cx: i32,
    cy: i32,
    radius: f32,
    thickness: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
}

fn blend_px(buf: &mut PixelBuffer, x: i32, y: i32, rgb: (u8, u8, u8), alpha: f32) {
    let w = buf.width as i32;
    let h = buf.height as i32;
    if x < 0 || y < 0 || x >= w || y >= h || alpha <= 0.004 {
        return;
    }
    let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
    if idx + 3 >= buf.rgba.len() {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    buf.rgba[idx] = (f32::from(buf.rgba[idx]) * inv + f32::from(rgb.0) * a).round() as u8;
    buf.rgba[idx + 1] = (f32::from(buf.rgba[idx + 1]) * inv + f32::from(rgb.1) * a).round() as u8;
    buf.rgba[idx + 2] = (f32::from(buf.rgba[idx + 2]) * inv + f32::from(rgb.2) * a).round() as u8;
    buf.rgba[idx + 3] = 255;
}

fn draw_ring_rgba(buf: &mut PixelBuffer, ring: RippleRing) {
    let w = buf.width as i32;
    let h = buf.height as i32;
    let half = ring.thickness * 0.5;
    let bound = (ring.radius + half + 1.5).ceil() as i32;
    let x0 = (ring.cx - bound).max(0);
    let x1 = (ring.cx + bound).min(w - 1);
    let y0 = (ring.cy - bound).max(0);
    let y1 = (ring.cy + bound).min(h - 1);
    for y in y0..=y1 {
        let dy = (y - ring.cy) as f32;
        for x in x0..=x1 {
            let dx = (x - ring.cx) as f32;
            let dist = (dx * dx + dy * dy).sqrt();
            let edge = (dist - ring.radius).abs();
            if edge <= half + 1.0 {
                let cov = (1.0 - (edge - (half - 0.5)).max(0.0)).clamp(0.0, 1.0);
                blend_px(buf, x, y, ring.rgb, ring.alpha * cov);
            }
        }
    }
}

fn draw_filled_circle_rgba(
    buf: &mut PixelBuffer,
    cx: i32,
    cy: i32,
    radius: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    let w = buf.width as i32;
    let h = buf.height as i32;
    let bound = (radius + 1.5).ceil() as i32;
    let x0 = (cx - bound).max(0);
    let x1 = (cx + bound).min(w - 1);
    let y0 = (cy - bound).max(0);
    let y1 = (cy + bound).min(h - 1);
    for y in y0..=y1 {
        let dy = (y - cy) as f32;
        for x in x0..=x1 {
            let dx = (x - cx) as f32;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= radius + 0.8 {
                let cov = (radius + 0.8 - dist).clamp(0.0, 1.0);
                blend_px(buf, x, y, rgb, alpha * cov);
            }
        }
    }
}

/// Crisp classic white-fill, dark-outline arrow cursor bitmap (12×18 logical px).
fn draw_cursor_arrow(buf: &mut PixelBuffer, ox: i32, oy: i32) {
    const BITMAP: [&str; 18] = [
        "X...........",
        "XX..........",
        "XWX.........",
        "XWWX........",
        "XWWWX.......",
        "XWWWWX......",
        "XWWWWWX.....",
        "XWWWWWWX....",
        "XWWWWWWWX...",
        "XWWWWWWWWX..",
        "XWWWWWXXXXX.",
        "XWWXWWX.....",
        "XWX.XWWX....",
        "XX..XWWX....",
        "X....XWWX...",
        ".....XWWX...",
        "......XX....",
        "............",
    ];
    for (dy, row) in BITMAP.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            match ch {
                b'X' => blend_px(buf, ox + dx as i32, oy + dy as i32, (15, 23, 42), 0.96),
                b'W' => blend_px(buf, ox + dx as i32, oy + dy as i32, (255, 255, 255), 0.98),
                _ => {}
            }
        }
    }
}

/// Bounded in-memory queue enforcing `FRAME_QUEUE_BYTE_BUDGET` by dropping oldest frames cleanly.
pub struct RecordingFrameQueue<T> {
    items: VecDeque<(T, usize)>,
    used_bytes: usize,
    budget_bytes: usize,
    dropped_frames: u64,
}

impl<T> RecordingFrameQueue<T> {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            items: VecDeque::new(),
            used_bytes: 0,
            budget_bytes: budget_bytes.max(1),
            dropped_frames: 0,
        }
    }

    pub fn push(&mut self, item: T, item_bytes: usize) {
        if item_bytes > self.budget_bytes {
            self.dropped_frames = self.dropped_frames.saturating_add(1);
            return;
        }
        while self.used_bytes.saturating_add(item_bytes) > self.budget_bytes {
            if let Some((_, old_bytes)) = self.items.pop_front() {
                self.used_bytes = self.used_bytes.saturating_sub(old_bytes);
                self.dropped_frames = self.dropped_frames.saturating_add(1);
            } else {
                break;
            }
        }
        self.used_bytes = self.used_bytes.saturating_add(item_bytes);
        self.items.push_back((item, item_bytes));
    }

    pub fn pop(&mut self) -> Option<T> {
        let (item, bytes) = self.items.pop_front()?;
        self.used_bytes = self.used_bytes.saturating_sub(bytes);
        Some(item)
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Streaming GIF encoder writing directly to a temporary `.part` file on disk, merging identical
/// static frames into extended delays, and enforcing duration & output byte guards cleanly.
pub struct GifStreamEncoder {
    encoder: Option<GifEncoder<BufWriter<File>>>,
    part_path: PathBuf,
    output_path: PathBuf,
    out_w: u32,
    out_h: u32,
    max_duration_ms: u64,
    max_bytes: u64,
    pending_frame: Option<RgbaImage>,
    pending_delay_ms: u64,
    elapsed_ms: u64,
    frames_written: u64,
    finalized: bool,
}

impl GifStreamEncoder {
    pub fn create(
        output_path: PathBuf,
        out_w: u32,
        out_h: u32,
        max_duration_ms: u64,
        max_bytes: u64,
    ) -> Result<Self, String> {
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create recording dir failed: {e}"))?;
        }
        let part_path = part_path_for(&output_path);
        let file = File::create(&part_path)
            .map_err(|e| format!("create temp gif file {} failed: {e}", part_path.display()))?;
        let mut encoder = GifEncoder::new_with_speed(BufWriter::new(file), 10);
        encoder
            .set_repeat(Repeat::Infinite)
            .map_err(|e| format!("set gif repeat failed: {e}"))?;

        Ok(Self {
            encoder: Some(encoder),
            part_path,
            output_path,
            out_w: out_w.max(2),
            out_h: out_h.max(2),
            max_duration_ms,
            max_bytes,
            pending_frame: None,
            pending_delay_ms: 0,
            elapsed_ms: 0,
            frames_written: 0,
            finalized: false,
        })
    }

    pub fn part_bytes(&self) -> u64 {
        fs::metadata(&self.part_path).map(|m| m.len()).unwrap_or(0)
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.elapsed_ms
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    /// Pushes one frame lasting `frame_delay_ms`. Returns `Some(stop_reason)` when a safety limit
    /// (`MaxDuration` or `MaxFileSize`) is hit so the worker finalizes and saves immediately.
    pub fn push_frame(
        &mut self,
        buf: &PixelBuffer,
        frame_delay_ms: u64,
    ) -> Result<Option<RecordingStopReason>, String> {
        let delay = frame_delay_ms.max(20);
        let next_img = if buf.width == self.out_w && buf.height == self.out_h {
            RgbaImage::from_raw(buf.width, buf.height, buf.rgba.clone())
                .ok_or_else(|| "invalid RGBA pixel buffer dimensions".to_string())?
        } else {
            let src = RgbaImage::from_raw(buf.width, buf.height, buf.rgba.clone())
                .ok_or_else(|| "invalid RGBA pixel buffer dimensions".to_string())?;
            resize(&src, self.out_w, self.out_h, FilterType::Triangle)
        };

        if let Some(prev) = self.pending_frame.as_ref() {
            if prev.as_raw() == next_img.as_raw() {
                self.pending_delay_ms = self.pending_delay_ms.saturating_add(delay);
                self.elapsed_ms = self.elapsed_ms.saturating_add(delay);
                if self.max_duration_ms > 0 && self.elapsed_ms >= self.max_duration_ms {
                    return Ok(Some(RecordingStopReason::MaxDuration));
                }
                return Ok(None);
            }
            self.flush_pending()?;
        }

        self.pending_frame = Some(next_img);
        self.pending_delay_ms = delay;
        self.elapsed_ms = self.elapsed_ms.saturating_add(delay);

        if self.max_duration_ms > 0 && self.elapsed_ms >= self.max_duration_ms {
            return Ok(Some(RecordingStopReason::MaxDuration));
        }
        if self.max_bytes > 0 && self.part_bytes() >= self.max_bytes {
            return Ok(Some(RecordingStopReason::MaxFileSize));
        }
        Ok(None)
    }

    fn flush_pending(&mut self) -> Result<(), String> {
        let Some(img) = self.pending_frame.take() else {
            return Ok(());
        };
        let mut remaining = self.pending_delay_ms.max(20);
        self.pending_delay_ms = 0;
        let enc = self
            .encoder
            .as_mut()
            .ok_or_else(|| "gif encoder already closed".to_string())?;
        while remaining > 0 {
            let chunk = remaining.min(MAX_GIF_CHUNK_MS);
            remaining -= chunk;
            let frame = Frame::from_parts(
                img.clone(),
                0,
                0,
                Delay::from_numer_denom_ms(chunk as u32, 1),
            );
            enc.encode_frame(frame)
                .map_err(|e| format!("gif frame encode failed: {e}"))?;
            self.frames_written = self.frames_written.saturating_add(1);
        }
        Ok(())
    }

    pub fn finish(
        mut self,
        dropped_frames: u64,
        stop_reason: RecordingStopReason,
    ) -> Result<RecordingSummary, String> {
        self.flush_pending()?;
        drop(self.encoder.take());
        if self.frames_written == 0 {
            let _ = fs::remove_file(&self.part_path);
            return Err("no frames captured".into());
        }
        if self.output_path.exists() {
            let _ = fs::remove_file(&self.output_path);
        }
        fs::rename(&self.part_path, &self.output_path)
            .map_err(|e| format!("publish gif file failed: {e}"))?;
        let bytes = fs::metadata(&self.output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        self.finalized = true;
        Ok(RecordingSummary {
            output_path: self.output_path.clone(),
            format: RecordingFormat::Gif,
            width: self.out_w,
            height: self.out_h,
            duration_ms: self.elapsed_ms,
            bytes,
            frames: self.frames_written,
            dropped_frames,
            stop_reason,
        })
    }

    pub fn cancel(mut self) {
        drop(self.encoder.take());
        let _ = fs::remove_file(&self.part_path);
        self.finalized = true;
    }
}

impl Drop for GifStreamEncoder {
    fn drop(&mut self) {
        drop(self.encoder.take());
        if !self.finalized {
            let _ = fs::remove_file(&self.part_path);
        }
    }
}

fn part_path_for(output_path: &Path) -> PathBuf {
    let mut name = output_path.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn output_dimensions_scale_cap_and_align_even() {
        assert_eq!(
            compute_output_dimensions(1921, 1081, 1.0, RecordingScale::Native, 0, true),
            (1920, 1080)
        );
        assert_eq!(
            compute_output_dimensions(2560, 1440, 2.0, RecordingScale::Logical, 0, true),
            (1280, 720)
        );
        assert_eq!(
            compute_output_dimensions(3840, 2160, 1.0, RecordingScale::Native, 1280, false),
            (1280, 720)
        );
        assert_eq!(
            compute_output_dimensions(1600, 900, 1.0, RecordingScale::Half, 0, true),
            (800, 450)
        );
    }

    #[test]
    fn bitrate_scales_with_quality_and_stays_bounded() {
        let low = estimate_mp4_bitrate_bps(1280, 720, 30, Mp4Quality::Low);
        let std_q = estimate_mp4_bitrate_bps(1280, 720, 30, Mp4Quality::Standard);
        let high = estimate_mp4_bitrate_bps(1280, 720, 30, Mp4Quality::High);
        assert!(low < std_q && std_q < high);
        assert!(estimate_mp4_bitrate_bps(7680, 4320, 60, Mp4Quality::High) <= 28_000_000);
        assert!(estimate_mp4_bitrate_bps(16, 16, 1, Mp4Quality::Low) >= 400_000);
    }

    #[test]
    fn frame_queue_evicts_oldest_when_over_budget() {
        let mut q = RecordingFrameQueue::new(100);
        q.push(1, 40);
        q.push(2, 40);
        q.push(3, 40);
        assert_eq!(q.dropped_frames(), 1);
        assert_eq!(q.pop(), Some(2));
        assert_eq!(q.pop(), Some(3));
        assert_eq!(q.pop(), None);
        assert_eq!(q.used_bytes(), 0);
    }

    #[test]
    fn composite_ripples_and_cursor_modifies_target_pixels() {
        let mut buf = match PixelBuffer::new(64, 64, vec![200u8; 64 * 64 * 4]) {
            Ok(b) => b,
            Err(e) => panic!("buffer create failed: {e}"),
        };
        let before = buf.rgba.clone();
        composite_ripples_and_cursor(
            &mut buf,
            (100, 100),
            Some((120, 120)),
            true,
            &[ClickRipple {
                phys_x: 132,
                phys_y: 132,
                start_ms: 0,
            }],
            100,
        );
        assert_ne!(buf.rgba, before);
    }

    #[test]
    fn gif_stream_encoder_merges_static_frames_and_respects_duration_limit() {
        let dir = match tempfile::tempdir() {
            Ok(d) => d,
            Err(e) => panic!("tempdir failed: {e}"),
        };
        let out = dir.path().join("clip.gif");
        let mut enc = match GifStreamEncoder::create(out.clone(), 16, 16, 500, 10 * 1024 * 1024) {
            Ok(e) => e,
            Err(e) => panic!("gif create failed: {e}"),
        };
        let red = match PixelBuffer::new(16, 16, [255, 0, 0, 255].repeat(256)) {
            Ok(b) => b,
            Err(e) => panic!("buf failed: {e}"),
        };
        let blue = match PixelBuffer::new(16, 16, [0, 0, 255, 255].repeat(256)) {
            Ok(b) => b,
            Err(e) => panic!("buf failed: {e}"),
        };
        assert_eq!(enc.push_frame(&red, 100), Ok(None));
        assert_eq!(enc.push_frame(&red, 100), Ok(None)); // merged with previous red frame
        assert_eq!(enc.push_frame(&blue, 100), Ok(None));
        assert_eq!(
            enc.push_frame(&blue, 250),
            Ok(Some(RecordingStopReason::MaxDuration))
        );
        let summary = match enc.finish(0, RecordingStopReason::MaxDuration) {
            Ok(s) => s,
            Err(e) => panic!("gif finish failed: {e}"),
        };
        assert_eq!(summary.frames, 2);
        assert_eq!(summary.duration_ms, 550);
        assert!(out.exists());
        let mut header = [0u8; 6];
        let mut f = match File::open(&out) {
            Ok(file) => file,
            Err(e) => panic!("open gif failed: {e}"),
        };
        assert!(f.read_exact(&mut header).is_ok());
        assert!(header == *b"GIF89a" || header == *b"GIF87a");
    }

    #[test]
    fn gif_stream_encoder_cancel_cleans_temp_file() {
        let dir = match tempfile::tempdir() {
            Ok(d) => d,
            Err(e) => panic!("tempdir failed: {e}"),
        };
        let out = dir.path().join("cancelled.gif");
        let part = part_path_for(&out);
        let enc = match GifStreamEncoder::create(out.clone(), 8, 8, 0, 0) {
            Ok(e) => e,
            Err(e) => panic!("gif create failed: {e}"),
        };
        assert!(part.exists());
        enc.cancel();
        assert!(!part.exists());
        assert!(!out.exists());
    }

    #[test]
    fn duration_formatter_handles_minutes_and_hours() {
        assert_eq!(format_duration_mmss(0), "00:00");
        assert_eq!(format_duration_mmss(65_400), "01:05");
        assert_eq!(format_duration_mmss(3_661_000), "1:01:01");
    }
}
