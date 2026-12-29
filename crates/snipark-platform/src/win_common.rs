//! Shared Win32 DWM, GDI DIB capture, DPI lookup, clipboard global memory, and HWND validation
//! primitives used by both `windows_impl` and `windows_capture`.

use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{HGLOBAL, HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ, HMONITOR,
    MONITOR_DEFAULTTONEAREST, MonitorFromPoint, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::DataExchange::{
    GetClipboardData, IsClipboardFormatAvailable, RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IsIconic, IsWindow, IsWindowVisible, USER_DEFAULT_SCREEN_DPI,
};
use windows::core::PCWSTR;

pub(crate) fn hwnd_from_raw(raw: RawWindowHandle) -> Option<HWND> {
    let RawWindowHandle::Win32(handle) = raw else {
        return None;
    };
    Some(HWND(handle.hwnd.get() as *mut core::ffi::c_void))
}

pub(crate) fn sanitize_scale(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

pub(crate) fn is_live_visible_window(hwnd: HWND) -> Option<RECT> {
    let mut rc = RECT::default();
    // SAFETY: Validates live non-minimized visible HWND before reading its virtual-screen bounds.
    let valid = unsafe {
        IsWindow(Some(hwnd)).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && GetWindowRect(hwnd, &mut rc).is_ok()
    };
    valid.then_some(rc)
}

/// # Safety
/// `hwnd` must be a valid live top-level window handle owned by the current process.
pub(crate) unsafe fn set_dwm_attr<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, value: &T) {
    // SAFETY: Caller supplies a live process-owned HWND and properly typed DWM attribute value.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attr,
            std::ptr::from_ref(value).cast(),
            std::mem::size_of_val(value) as u32,
        )
    };
}

/// # Safety
/// `hwnd` must be a valid live top-level borderless overlay/popup HWND owned by this process.
pub(crate) unsafe fn disable_dwm_chrome(hwnd: HWND) {
    // SAFETY: Caller supplies a live process-owned borderless overlay/popup HWND.
    unsafe {
        set_dwm_attr(hwnd, DWMWA_NCRENDERING_POLICY, &DWMNCRP_DISABLED);
        set_dwm_attr(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DONOTROUND);
        set_dwm_attr(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE);
    }
}

pub(crate) fn scale_factor_for_monitor(hmonitor: HMONITOR) -> f32 {
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    // SAFETY: Read-only PerMonitorV2 effective DPI query for `hmonitor`.
    let ok = unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    if ok.is_ok() && dpi_x > 0 {
        dpi_x as f32 / USER_DEFAULT_SCREEN_DPI as f32
    } else {
        1.0
    }
}

pub(crate) fn scale_factor_for_physical_point(pt: POINT) -> f32 {
    // SAFETY: Pure read-only monitor handle lookup for valid physical screen coordinates.
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_invalid() {
        1.0
    } else {
        scale_factor_for_monitor(hmon)
    }
}

/// RAII wrapper managing a screen DC, compatible memory DC, and top-down 32bpp DIB section so
/// every GDI handle is unconditionally released on scope exit.
pub(crate) struct GdiDibCapture {
    screen_dc: HDC,
    mem_dc: HDC,
    hbitmap: HBITMAP,
    old_obj: HGDIOBJ,
    bits_ptr: *const u8,
    pub(crate) width: usize,
    pub(crate) height: usize,
}

impl GdiDibCapture {
    pub(crate) fn capture(phys_x: i32, phys_y: i32, phys_w: i32, phys_h: i32) -> Option<Self> {
        if phys_w <= 0 || phys_h <= 0 {
            return None;
        }
        // SAFETY: Acquires virtual-screen DC, creates a top-down 32bpp DIB section, blits the
        // requested physical rect, and guarantees cleanup via `Drop` or immediate early release.
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return None;
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return None;
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: phys_w,
                    biHeight: -phys_h, // Top-down row order
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            let hbitmap = match CreateDIBSection(
                Some(mem_dc),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            ) {
                Ok(b) if !b.is_invalid() && !bits_ptr.is_null() => b,
                Ok(b) => {
                    if !b.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(b.0));
                    }
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return None;
                }
                Err(_) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return None;
                }
            };

            let old_obj = SelectObject(mem_dc, HGDIOBJ(hbitmap.0));
            let guard = Self {
                screen_dc,
                mem_dc,
                hbitmap,
                old_obj,
                bits_ptr: bits_ptr.cast::<u8>(),
                width: phys_w as usize,
                height: phys_h as usize,
            };

            BitBlt(
                guard.mem_dc,
                0,
                0,
                phys_w,
                phys_h,
                Some(guard.screen_dc),
                phys_x,
                phys_y,
                SRCCOPY,
            )
            .ok()?;

            Some(guard)
        }
    }

    pub(crate) fn pixels(&self) -> Option<&[u8]> {
        let byte_len = self.width.checked_mul(self.height)?.checked_mul(4)?;
        // SAFETY: `bits_ptr` points to a live 32bpp DIB backing buffer of `width * height * 4`
        // bytes owned by `self.hbitmap` for the full lifetime of `&self`.
        Some(unsafe { std::slice::from_raw_parts(self.bits_ptr, byte_len) })
    }
}

impl Drop for GdiDibCapture {
    fn drop(&mut self) {
        // SAFETY: Releases all GDI handles exclusively owned by this `GdiDibCapture`.
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(HGDIOBJ(self.hbitmap.0));
            let _ = DeleteDC(self.mem_dc);
            let _ = ReleaseDC(None, self.screen_dc);
        }
    }
}

/// # Safety
/// Caller must hold an active `OpenClipboard` lock on the current thread.
pub(crate) unsafe fn read_global_bytes(fmt: u32, max_bytes: usize) -> Option<Vec<u8>> {
    // SAFETY: Caller holds the open clipboard lock on the current thread.
    let handle = unsafe { GetClipboardData(fmt) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    // SAFETY: `hglobal` is a valid clipboard global memory handle while clipboard is open.
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 || size > max_bytes {
        return None;
    }
    // SAFETY: Locks `hglobal` for read access and unlocks unconditionally below.
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` is locked for `size` bytes until `GlobalUnlock` immediately below.
    let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) };
    let out = slice.to_vec();
    // SAFETY: Paired with successful `GlobalLock` above.
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(out)
}

/// # Safety
/// Caller must hold an active `OpenClipboard` lock and pass a valid NUL-terminated UTF-16 `name`.
pub(crate) unsafe fn read_registered_utf8_format(name: PCWSTR, max_bytes: usize) -> Option<String> {
    // SAFETY: Caller holds the open clipboard lock; `name` is a valid NUL-terminated UTF-16 literal.
    let raw = unsafe {
        let fmt = RegisterClipboardFormatW(name);
        if fmt == 0 || IsClipboardFormatAvailable(fmt).is_err() {
            return None;
        }
        read_global_bytes(fmt, max_bytes)?
    };
    let trimmed = raw
        .iter()
        .position(|&b| b == 0)
        .map_or(raw.as_slice(), |end| &raw[..end]);
    std::str::from_utf8(trimmed)
        .ok()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(crate) fn wrap_dib_as_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    let bit_count = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]);
    let palette_entries = if clr_used > 0 {
        clr_used
    } else if bit_count <= 8 {
        1u32 << bit_count
    } else {
        0
    };
    let mask_bytes = if header_size == 40 && compression == 3 {
        12u32
    } else {
        0
    };
    let pixel_offset = 14u32
        .checked_add(header_size)?
        .checked_add(palette_entries.checked_mul(4)?)?
        .checked_add(mask_bytes)?;
    let file_size = 14u32.checked_add(dib.len() as u32)?;
    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}
