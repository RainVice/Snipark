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

    pub fn from_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let left = x0.min(x1);
        let top = y0.min(y1);
        let right = x0.max(x1);
        let bottom = y0.max(y1);
        Self {
            x: left,
            y: top,
            width: right.saturating_sub(left).max(0) as u32,
            height: bottom.saturating_sub(top).max(0) as u32,
        }
    }

    pub fn contains_point(self, x: i32, y: i32) -> bool {
        !self.is_empty() && x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some(Self {
                x: x0,
                y: y0,
                width: (x1 - x0) as u32,
                height: (y1 - y0) as u32,
            })
        }
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self {
            x: x0,
            y: y0,
            width: (x1 - x0).max(0) as u32,
            height: (y1 - y0).max(0) as u32,
        }
    }

    pub fn clamp_within(self, bounds: Self) -> Self {
        if bounds.is_empty() {
            return Self::new(bounds.x, bounds.y, 0, 0);
        }
        let x0 = self.x.clamp(bounds.x, bounds.right());
        let y0 = self.y.clamp(bounds.y, bounds.bottom());
        let x1 = self.right().clamp(x0, bounds.right());
        let y1 = self.bottom().clamp(y0, bounds.bottom());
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

/// Composites an arbitrary OS virtual-screen `target` rectangle across one or more monitors
/// (supporting negative monitor coordinates, mixed DPIs, and cross-bezel selections).
/// Fast-paths single-monitor crops without extra copies.
pub fn composite_virtual_pixel_rect(
    displays: &[(PixelRect, std::sync::Arc<PixelBuffer>)],
    target: PixelRect,
) -> Result<PixelBuffer, CaptureError> {
    if target.is_empty() {
        return Err(CaptureError::InvalidImage(
            "virtual capture rectangle is empty".into(),
        ));
    }
    let total_bytes = (target.width as usize)
        .checked_mul(target.height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| {
            CaptureError::BudgetExceeded("virtual capture dimensions overflow".into())
        })?;
    if total_bytes > 256 * 1024 * 1024 {
        return Err(CaptureError::BudgetExceeded(
            "virtual capture exceeds 256 MiB budget".into(),
        ));
    }

    for (disp_rect, buf) in displays {
        if target.x >= disp_rect.x
            && target.y >= disp_rect.y
            && target.right() <= disp_rect.right()
            && target.bottom() <= disp_rect.bottom()
        {
            let local = PixelRect::new(
                target.x - disp_rect.x,
                target.y - disp_rect.y,
                target.width,
                target.height,
            );
            return buf.crop(local);
        }
    }

    let mut out = vec![0u8; total_bytes];
    let dst_stride = (target.width as usize) * 4;
    let mut touched = false;

    for (disp_rect, buf) in displays {
        let Some(ov) = target.intersection(*disp_rect) else {
            continue;
        };
        let src_x0 = (ov.x - disp_rect.x).max(0) as usize;
        let src_y0 = (ov.y - disp_rect.y).max(0) as usize;
        let dst_x0 = (ov.x - target.x).max(0) as usize;
        let dst_y0 = (ov.y - target.y).max(0) as usize;
        let copy_w = (ov.width as usize).min(buf.width as usize - src_x0.min(buf.width as usize));
        let copy_h =
            (ov.height as usize).min(buf.height as usize - src_y0.min(buf.height as usize));
        if copy_w == 0 || copy_h == 0 {
            continue;
        }
        let src_stride = (buf.width as usize) * 4;
        let row_bytes = copy_w * 4;
        for row in 0..copy_h {
            let si = (src_y0 + row) * src_stride + src_x0 * 4;
            let di = (dst_y0 + row) * dst_stride + dst_x0 * 4;
            out[di..di + row_bytes].copy_from_slice(&buf.rgba[si..si + row_bytes]);
        }
        touched = true;
    }

    if !touched {
        return Err(CaptureError::InvalidImage(
            "virtual capture rectangle does not intersect any display".into(),
        ));
    }

    Ok(PixelBuffer {
        width: target.width,
        height: target.height,
        rgba: out,
    })
}

/// Samples a single RGBA pixel across all displays in OS virtual physical coordinates.
pub fn sample_virtual_rgba(
    displays: &[(PixelRect, std::sync::Arc<PixelBuffer>)],
    x: i32,
    y: i32,
) -> Option<[u8; 4]> {
    for (disp_rect, buf) in displays {
        if disp_rect.contains_point(x, y) {
            return Some(buf.sample_rgba(x - disp_rect.x, y - disp_rect.y));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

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

    #[test]
    fn composites_cross_monitor_rect_with_negative_coords_and_mixed_heights() {
        let left_rect = PixelRect::new(-100, 0, 100, 60);
        let right_rect = PixelRect::new(0, -20, 120, 100);
        let left_buf = Arc::new(PixelBuffer::solid(100, 60, 220, 40, 40, 255));
        let right_buf = Arc::new(PixelBuffer::solid(120, 100, 40, 80, 220, 255));
        let displays = vec![(left_rect, left_buf), (right_rect, right_buf)];

        let target = PixelRect::new(-30, -10, 70, 60);
        let stitched = composite_virtual_pixel_rect(&displays, target).unwrap();
        assert_eq!(stitched.width, 70);
        assert_eq!(stitched.height, 60);

        assert_eq!(stitched.sample_rgba(5, 5), [0, 0, 0, 0]);
        assert_eq!(stitched.sample_rgba(15, 30), [220, 40, 40, 255]);
        assert_eq!(stitched.sample_rgba(29, 30), [220, 40, 40, 255]);
        assert_eq!(stitched.sample_rgba(30, 30), [40, 80, 220, 255]);
        assert_eq!(stitched.sample_rgba(40, 5), [40, 80, 220, 255]);
    }
}
