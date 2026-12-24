use chrono::{DateTime, Utc};
use snipark_domain::{EntryId, Rect};

use crate::annotation::AnnotationDocument;
use crate::model::PixelBuffer;
use crate::ocr::OcrResult;

pub const MIN_PIN_SCALE: f32 = 0.2;
pub const MAX_PIN_SCALE: f32 = 5.0;
pub const MIN_PIN_OPACITY: f32 = 0.15;
pub const MAX_PIN_OPACITY: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PinId(pub u64);

#[derive(Debug, Clone)]
pub enum PinContent {
    Image(PixelBuffer),
    Text(String),
    Color { hex: String, r: u8, g: u8, b: u8 },
}

#[derive(Debug, Clone)]
pub struct PinItemState {
    pub id: PinId,
    pub content: PinContent,
    /// Logical virtual-screen bounds (base unscaled anchor origin + current display size).
    pub bounds: Rect,
    pub base_size: (f32, f32),
    pub scale: f32,
    pub opacity: f32,
    pub click_through: bool,
    pub annotations: AnnotationDocument,
    pub ocr_result: Option<OcrResult>,
    /// Optional origin reference used solely by the top-level coordinator when attaching OCR back.
    pub source_entry_id: Option<EntryId>,
    pub source_entry_version: Option<u64>,
    pub created_at: DateTime<Utc>,
}

impl PinItemState {
    pub fn zoom_by(&mut self, factor: f32) {
        self.scale = clamp_pin_scale(self.scale * factor);
        self.bounds.size.width = (self.base_size.0 * self.scale).max(48.0);
        self.bounds.size.height = (self.base_size.1 * self.scale).max(32.0);
    }

    pub fn reset_zoom(&mut self) {
        self.scale = 1.0;
        self.bounds.size.width = self.base_size.0;
        self.bounds.size.height = self.base_size.1;
    }

    pub fn adjust_opacity(&mut self, delta: f32) {
        self.opacity = clamp_pin_opacity(self.opacity + delta);
    }
}

pub fn clamp_pin_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return 1.0;
    }
    scale.clamp(MIN_PIN_SCALE, MAX_PIN_SCALE)
}

pub fn clamp_pin_opacity(opacity: f32) -> f32 {
    if !opacity.is_finite() {
        return 1.0;
    }
    opacity.clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY)
}

/// Parses `#RGB`, `#RRGGBB`, or `rgb(r, g, b)` strings so `Ctrl+2` can pin color swatches directly like PixPin.
pub fn parse_color_pin_text(raw: &str) -> Option<(String, u8, u8, u8)> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..1].repeat(2), 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2].repeat(2), 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3].repeat(2), 16).ok()?;
            return Some((format!("#{r:02X}{g:02X}{b:02X}"), r, g, b));
        }
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some((format!("#{r:02X}{g:02X}{b:02X}"), r, g, b));
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(inner) = lower.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() == 3 {
            let r = parts[0].trim().parse::<u8>().ok()?;
            let g = parts[1].trim().parse::<u8>().ok()?;
            let b = parts[2].trim().parse::<u8>().ok()?;
            return Some((format!("#{r:02X}{g:02X}{b:02X}"), r, g, b));
        }
    }
    None
}

pub const MAX_PIN_TEXT_CHARS: usize = 16_000;

/// Normalizes clipboard text for safe PinWindow rendering (`\r\n`/`\r` -> `\n`, removes NUL and
/// non-printable control characters, and caps extreme multi-megabyte pastes so text shaping never stalls).
pub fn sanitize_pin_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_PIN_TEXT_CHARS * 2));
    let mut chars = raw.chars().peekable();
    let mut count = 0usize;
    let mut truncated = false;

    while let Some(ch) = chars.next() {
        let mapped = if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            Some('\n')
        } else if ch == '\n' || ch == '\t' || !ch.is_control() {
            Some(ch)
        } else {
            None
        };

        if let Some(c) = mapped {
            if count >= MAX_PIN_TEXT_CHARS {
                truncated = true;
                break;
            }
            out.push(c);
            count += 1;
        }
    }

    if truncated {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_rgb_color_pins_and_clamps_zoom_opacity() {
        assert_eq!(
            parse_color_pin_text("#f0a"),
            Some(("#FF00AA".into(), 255, 0, 170))
        );
        assert_eq!(
            parse_color_pin_text("  #1854b4 "),
            Some(("#1854B4".into(), 24, 84, 180))
        );
        assert_eq!(
            parse_color_pin_text("rgb(34, 197, 94)"),
            Some(("#22C55E".into(), 34, 197, 94))
        );
        assert_eq!(parse_color_pin_text("not a color"), None);
        assert_eq!(clamp_pin_scale(99.0), MAX_PIN_SCALE);
        assert_eq!(clamp_pin_opacity(0.01), MIN_PIN_OPACITY);
    }

    #[test]
    fn sanitizes_pin_text_crlf_control_chars_and_extreme_length() {
        assert_eq!(
            sanitize_pin_text("line1\r\nline2\r\x00\x07\tline3"),
            "line1\nline2\n\tline3"
        );
        let huge = "中".repeat(MAX_PIN_TEXT_CHARS + 500);
        let clean = sanitize_pin_text(&huge);
        assert_eq!(clean.chars().count(), MAX_PIN_TEXT_CHARS + 1);
        assert!(clean.ends_with('…'));
    }
}
