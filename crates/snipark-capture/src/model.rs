use std::io::Cursor;

use image::{ImageFormat, RgbaImage};
use snipark_domain::{CaptureSaveFormat, Rect};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("screen recording permission is denied")]
    PermissionDenied,
    #[error("screen capture is unsupported on this platform: {0}")]
    Unsupported(String),
    #[error("invalid image buffer: {0}")]
    InvalidImage(String),
    #[error("capture memory or dimension budget exceeded: {0}")]
    BudgetExceeded(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("capture cancelled")]
    Cancelled,
    #[error("capture failed: {0}")]
    Internal(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionState {
    Granted,
    Denied,
    NotDetermined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureMode {
    #[default]
    Region,
    Window,
    Fullscreen,
    Scrolling,
}

/// Physical pixel rectangle using top-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    pub fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn clamp_to(self, max_w: u32, max_h: u32) -> Self {
        let x0 = self.x.clamp(0, max_w as i32);
        let y0 = self.y.clamp(0, max_h as i32);
        let x1 = self.right().clamp(x0, max_w as i32);
        let y1 = self.bottom().clamp(y0, max_h as i32);
        Self {
            x: x0,
            y: y0,
            width: (x1 - x0).max(0) as u32,
            height: (y1 - y0).max(0) as u32,
        }
    }
}

/// Owned top-down straight RGBA8 pixel buffer decoupled from GPUI, clipboard, and OS handles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelBuffer {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl PixelBuffer {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, CaptureError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| CaptureError::BudgetExceeded("pixel dimensions overflow".into()))?;
        if rgba.len() != expected {
            return Err(CaptureError::InvalidImage(format!(
                "expected {expected} bytes for {width}x{height}, got {}",
                rgba.len()
            )));
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn solid(width: u32, height: u32, r: u8, g: u8, b: u8, a: u8) -> Self {
        let count = (width as usize).saturating_mul(height as usize);
        let mut rgba = Vec::with_capacity(count.saturating_mul(4));
        for _ in 0..count {
            rgba.extend_from_slice(&[r, g, b, a]);
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }

    pub fn from_encoded_bytes(bytes: &[u8]) -> Result<Self, CaptureError> {
        let decoded = image::load_from_memory(bytes)
            .map_err(|e| CaptureError::InvalidImage(e.to_string()))?
            .to_rgba8();
        let (width, height) = decoded.dimensions();
        Ok(Self {
            width,
            height,
            rgba: decoded.into_raw(),
        })
    }

    pub fn encode(&self, format: CaptureSaveFormat) -> Result<Vec<u8>, CaptureError> {
        let img = RgbaImage::from_raw(self.width, self.height, self.rgba.clone())
            .ok_or_else(|| CaptureError::InvalidImage("buffer size mismatch".into()))?;
        let img_fmt = match format {
            CaptureSaveFormat::Png => ImageFormat::Png,
            CaptureSaveFormat::Bmp => ImageFormat::Bmp,
            CaptureSaveFormat::Tiff => ImageFormat::Tiff,
        };
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, img_fmt)
            .map_err(|e| CaptureError::InvalidImage(e.to_string()))?;
        Ok(out.into_inner())
    }

    pub fn to_png(&self) -> Result<Vec<u8>, CaptureError> {
        self.encode(CaptureSaveFormat::Png)
    }

    pub fn crop(&self, rect: PixelRect) -> Result<Self, CaptureError> {
        let clamped = rect.clamp_to(self.width, self.height);
        if clamped.is_empty() {
            return Err(CaptureError::InvalidImage("crop rectangle is empty".into()));
        }
        let stride = (self.width as usize) * 4;
        let row_bytes = (clamped.width as usize) * 4;
        let mut out = Vec::with_capacity(row_bytes.saturating_mul(clamped.height as usize));
        let start_x = (clamped.x as usize) * 4;
        for y in clamped.y..clamped.bottom() {
            let row_start = (y as usize) * stride + start_x;
            out.extend_from_slice(&self.rgba[row_start..row_start + row_bytes]);
        }
        Ok(Self {
            width: clamped.width,
            height: clamped.height,
            rgba: out,
        })
    }

    /// Converts RGBA8 -> straight BGRA8 for GPUI `RenderImage` / Win32 DIB / CoreGraphics.
    pub fn to_bgra8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rgba.len());
        for px in self.rgba.as_chunks::<4>().0 {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        out
    }

    /// Creates a `PixelBuffer` from straight BGRA8 bytes.
    pub fn from_bgra8(width: u32, height: u32, bgra: &[u8]) -> Result<Self, CaptureError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| CaptureError::BudgetExceeded("pixel dimensions overflow".into()))?;
        if bgra.len() != expected {
            return Err(CaptureError::InvalidImage(format!(
                "expected {expected} BGRA bytes, got {}",
                bgra.len()
            )));
        }
        let mut rgba = Vec::with_capacity(expected);
        for px in bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    #[inline]
    pub fn sample_rgba(&self, x: i32, y: i32) -> [u8; 4] {
        if self.width == 0 || self.height == 0 {
            return [0, 0, 0, 255];
        }
        let cx = x.clamp(0, (self.width - 1) as i32) as usize;
        let cy = y.clamp(0, (self.height - 1) as i32) as usize;
        let idx = (cy * self.width as usize + cx) * 4;
        [
            self.rgba[idx],
            self.rgba[idx + 1],
            self.rgba[idx + 2],
            self.rgba[idx + 3],
        ]
    }

    pub fn sample_hex(&self, x: i32, y: i32) -> String {
        let [r, g, b, _] = self.sample_rgba(x, y);
        format!("#{r:02X}{g:02X}{b:02X}")
    }

    pub fn sample_rgb_label(&self, x: i32, y: i32) -> String {
        let [r, g, b, _] = self.sample_rgba(x, y);
        format!("{r}, {g}, {b}")
    }

    /// Downscales the buffer with area averaging to fit within `max_dim` on its longest edge.
    pub fn downscale_fit(&self, max_dim: u32) -> Self {
        let longest = self.width.max(self.height);
        if max_dim == 0 || longest <= max_dim || self.width == 0 || self.height == 0 {
            return self.clone();
        }
        let ratio = max_dim as f32 / longest as f32;
        let dst_w = ((self.width as f32 * ratio).round() as u32).max(1);
        let dst_h = ((self.height as f32 * ratio).round() as u32).max(1);
        let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
        for dy in 0..dst_h {
            let sy = ((dy as f32 + 0.5) * self.height as f32 / dst_h as f32)
                .floor()
                .min((self.height - 1) as f32) as usize;
            for dx in 0..dst_w {
                let sx = ((dx as f32 + 0.5) * self.width as f32 / dst_w as f32)
                    .floor()
                    .min((self.width - 1) as f32) as usize;
                let si = (sy * self.width as usize + sx) * 4;
                let di = (dy as usize * dst_w as usize + dx as usize) * 4;
                out[di..di + 4].copy_from_slice(&self.rgba[si..si + 4]);
            }
        }
        Self {
            width: dst_w,
            height: dst_h,
            rgba: out,
        }
    }
}

/// Snapshot of a single monitor captured before opening that monitor's independent overlay window.
#[derive(Debug, Clone)]
pub struct DisplaySnapshot {
    pub id: String,
    /// Full monitor bounds (not just work area) in unified virtual-screen logical DIPs.
    pub logical_bounds: Rect,
    /// Exact full monitor rectangle in OS virtual-screen physical pixels.
    pub physical_bounds: PixelRect,
    pub scale_factor: f32,
    pub is_primary: bool,
    pub image: PixelBuffer,
}

/// Candidate window or UI element rectangle for automatic snapping during capture (`G02`).
#[derive(Debug, Clone)]
pub struct WindowSnapRect {
    pub window_id: u64,
    /// Enclosing top-level OS window ID when this candidate is a child HWND or UI element (`depth > 0`).
    pub parent_window_id: Option<u64>,
    /// Hierarchy depth: `0` = top-level OS window, `>= 1` = child window / accessibility element.
    pub depth: u16,
    /// Window or element rectangle in unified virtual-screen logical DIPs.
    pub logical_bounds: Rect,
    /// Exact virtual-screen physical pixel bounds when provided by the OS (Windows Win32/DWM/UIA),
    /// eliminating mixed-DPI coordinate drift across monitors.
    pub physical_bounds: Option<PixelRect>,
    /// Lower value means closer to the user (topmost first).
    pub z_order: i32,
    pub title: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_buffer_crop_encode_and_bgra_roundtrip() {
        let mut buf = PixelBuffer::solid(4, 3, 10, 20, 30, 255);
        // Set pixel (2, 1) to pure coral red
        let idx = (4 + 2) * 4;
        buf.rgba[idx..idx + 4].copy_from_slice(&[0xEF, 0x44, 0x44, 0xFF]);

        assert_eq!(buf.sample_hex(2, 1), "#EF4444");
        assert_eq!(buf.sample_rgb_label(2, 1), "239, 68, 68");

        let cropped = buf.crop(PixelRect::new(2, 1, 10, 10)).unwrap();
        assert_eq!(cropped.width, 2);
        assert_eq!(cropped.height, 2);
        assert_eq!(cropped.sample_hex(0, 0), "#EF4444");

        let bgra = cropped.to_bgra8();
        let restored = PixelBuffer::from_bgra8(cropped.width, cropped.height, &bgra).unwrap();
        assert_eq!(restored, cropped);

        let png = cropped.to_png().unwrap();
        let decoded = PixelBuffer::from_encoded_bytes(&png).unwrap();
        assert_eq!(decoded, cropped);
    }
}
