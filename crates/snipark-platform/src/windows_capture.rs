use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

use raw_window_handle::RawWindowHandle;
use snipark_capture::{
    CaptureError, DisplaySnapshot, PermissionState, PinClipboardContent, PixelBuffer, PixelRect,
    SaveFileDialogPort, ScreenCapturePort, WindowSnapRect,
};
use snipark_domain::{CaptureSaveFormat, Point, Rect};
use windows::Win32::Foundation::{BOOL, COLORREF, HGLOBAL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetMonitorInfoW, HDC,
    HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromPoint, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetCursorPos, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindowVisible, LWA_ALPHA, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetCursorPos, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, SetWindowLongW, SetWindowPos, USER_DEFAULT_SCREEN_DPI,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WHEEL_DELTA, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT,
};
use windows::core::{PCWSTR, PWSTR, w};

pub struct PlatformScreenCapture;

impl ScreenCapturePort for PlatformScreenCapture {
    fn permission_state(&self) -> PermissionState {
        PermissionState::Granted
    }

    fn open_permission_settings(&self) {}

    fn capture_all_displays(
        &self,
        exclude_window_tokens: &[usize],
    ) -> Result<Vec<DisplaySnapshot>, CaptureError> {
        let mut monitors: Vec<MonitorInfo> = Vec::new();
        // SAFETY: `monitors` outlives the synchronous `EnumDisplayMonitors` callback.
        unsafe {
            let ptr = (&mut monitors as *mut Vec<MonitorInfo>) as isize;
            let _ = EnumDisplayMonitors(None, None, Some(capture_monitor_enum_proc), LPARAM(ptr));
        }
        if monitors.is_empty() {
            return Err(CaptureError::Internal("no active monitors found".into()));
        }

        // Temporarily exclude requested Snipark windows from capture when requested.
        let mut restore_hwnds = Vec::new();
        for &tok in exclude_window_tokens {
            if tok != 0 {
                let hwnd = HWND(tok as *mut core::ffi::c_void);
                // SAFETY: Validating and temporarily applying WDA_EXCLUDEFROMCAPTURE to our own HWND.
                if unsafe { IsWindowVisible(hwnd).as_bool() }
                    && unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok() }
                {
                    restore_hwnds.push(hwnd);
                }
            }
        }

        let mut snapshots = Vec::with_capacity(monitors.len());
        let mut cursor_pt = POINT::default();
        // SAFETY: Read-only cursor query to prioritize the active monitor at index 0.
        let active_mon = unsafe {
            if GetCursorPos(&mut cursor_pt).is_ok() {
                MonitorFromPoint(cursor_pt, MONITOR_DEFAULTTONEAREST)
            } else {
                HMONITOR::default()
            }
        };

        for m in monitors {
            let w = (m.phys_rect.right - m.phys_rect.left).max(1) as u32;
            let h = (m.phys_rect.bottom - m.phys_rect.top).max(1) as u32;
            let image = capture_physical_rect_exact(m.phys_rect.left, m.phys_rect.top, w, h)?;
            let scale = m.scale_factor;
            snapshots.push(DisplaySnapshot {
                id: format!("hmonitor:{}", m.hmonitor.0 as usize),
                logical_bounds: Rect::new(
                    m.phys_rect.left as f32 / scale,
                    m.phys_rect.top as f32 / scale,
                    w as f32 / scale,
                    h as f32 / scale,
                ),
                scale_factor: scale,
                is_primary: m.is_primary,
                image,
            });
        }

        for hwnd in restore_hwnds {
            // SAFETY: Restores default display affinity on our own HWND.
            unsafe {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
            }
        }

        if !active_mon.is_invalid() {
            let target_id = format!("hmonitor:{}", active_mon.0 as usize);
            if let Some(idx) = snapshots.iter().position(|d| d.id == target_id)
                && idx != 0
            {
                snapshots.swap(0, idx);
            }
        }

        Ok(snapshots)
    }

    fn capture_screen_pixel_rect(&self, rect: PixelRect) -> Result<PixelBuffer, CaptureError> {
        if rect.is_empty() {
            return Err(CaptureError::InvalidImage("empty pixel rect".into()));
        }
        capture_physical_rect_exact(rect.x, rect.y, rect.width, rect.height)
    }

    fn list_visible_windows(&self, exclude_pid: u32) -> Vec<WindowSnapRect> {
        struct EnumCtx {
            exclude_pid: u32,
            z_order: i32,
            windows: Vec<WindowSnapRect>,
        }
        let mut ctx = EnumCtx {
            exclude_pid,
            z_order: 0,
            windows: Vec::new(),
        };

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` points to stack-local `EnumCtx` for the duration of `EnumWindows`.
            let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx) };
            // SAFETY: Read-only Win32 window state checks.
            let visible = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
            if !visible {
                return BOOL(1);
            }
            let mut pid = 0u32;
            // SAFETY: Writes process ID for live visible HWND.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid == ctx.exclude_pid {
                return BOOL(1);
            }
            let mut cloaked: u32 = 0;
            // SAFETY: Read-only DWM cloaked attribute query.
            let _ = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED,
                    (&mut cloaked as *mut u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                )
            };
            if cloaked != 0 {
                return BOOL(1);
            }
            let mut rc = RECT::default();
            // SAFETY: Prefers DWM extended frame bounds (without drop-shadow padding).
            let ok = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_EXTENDED_FRAME_BOUNDS,
                    (&mut rc as *mut RECT).cast(),
                    std::mem::size_of::<RECT>() as u32,
                )
                .is_ok()
                    || GetWindowRect(hwnd, &mut rc).is_ok()
            };
            if !ok || rc.right - rc.left < 16 || rc.bottom - rc.top < 16 {
                return BOOL(1);
            }
            let mid = POINT {
                x: (rc.left + rc.right) / 2,
                y: (rc.top + rc.bottom) / 2,
            };
            // SAFETY: Read-only monitor DPI lookup.
            let scale = unsafe { scale_for_point(mid) };
            ctx.windows.push(WindowSnapRect {
                window_id: hwnd.0 as usize as u64,
                logical_bounds: Rect::new(
                    rc.left as f32 / scale,
                    rc.top as f32 / scale,
                    (rc.right - rc.left) as f32 / scale,
                    (rc.bottom - rc.top) as f32 / scale,
                ),
                z_order: ctx.z_order,
                title: None,
            });
            ctx.z_order += 1;
            BOOL(1)
        }

        // SAFETY: `ctx` outlives synchronous `EnumWindows`.
        unsafe {
            let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut EnumCtx) as isize));
        }
        ctx.windows
    }

    fn send_scroll_wheel_at(
        &self,
        logical_pt: Point,
        delta_lines: i32,
    ) -> Result<(), CaptureError> {
        let approx_pt = POINT {
            x: logical_pt.x.round() as i32,
            y: logical_pt.y.round() as i32,
        };
        // SAFETY: Move pointer to scroll region and synthesize a wheel notch via SendInput.
        unsafe {
            let scale = scale_for_point(approx_pt);
            let px = (logical_pt.x * scale).round() as i32;
            let py = (logical_pt.y * scale).round() as i32;
            let _ = SetCursorPos(px, py);
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: (delta_lines * WHEEL_DELTA as i32) as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let sent = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
            if sent == 0 {
                return Err(CaptureError::Internal("SendInput wheel failed".into()));
            }
        }
        Ok(())
    }

    fn read_os_clipboard_for_pin(&self) -> Result<Option<PinClipboardContent>, CaptureError> {
        // SAFETY: Acquires clipboard briefly with immediate release via RAII guard.
        unsafe {
            if OpenClipboard(None).is_err() {
                return Ok(None);
            }
            struct ClipGuard;
            impl Drop for ClipGuard {
                fn drop(&mut self) {
                    // SAFETY: Paired with successful OpenClipboard above.
                    unsafe {
                        let _ = CloseClipboard();
                    }
                }
            }
            let _guard = ClipGuard;

            let fmt_png = RegisterClipboardFormatW(w!("PNG"));
            if fmt_png != 0
                && IsClipboardFormatAvailable(fmt_png).is_ok()
                && let Some(bytes) = read_clip_bytes(fmt_png)
                && let Ok(buf) = PixelBuffer::from_encoded_bytes(&bytes)
            {
                return Ok(Some(PinClipboardContent::Image(buf)));
            }
            if IsClipboardFormatAvailable(u32::from(CF_DIB.0)).is_ok()
                && let Some(dib) = read_clip_bytes(u32::from(CF_DIB.0))
                && let Some(bmp) = wrap_dib_as_bmp(&dib)
                && let Ok(buf) = PixelBuffer::from_encoded_bytes(&bmp)
            {
                return Ok(Some(PinClipboardContent::Image(buf)));
            }
            if IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).is_ok()
                && let Some(raw) = read_clip_bytes(u32::from(CF_UNICODETEXT.0))
            {
                let u16s: Vec<u16> = raw
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .take_while(|&c| c != 0)
                    .collect();
                let text = String::from_utf16_lossy(&u16s);
                if !text.trim().is_empty() {
                    return Ok(Some(PinClipboardContent::Text(text)));
                }
            }
            Ok(None)
        }
    }
}

pub struct PlatformSaveFileDialog;

impl SaveFileDialogPort for PlatformSaveFileDialog {
    fn pick_save_path(
        &self,
        suggested_name: &str,
        format: CaptureSaveFormat,
        initial_dir: Option<&str>,
    ) -> Option<PathBuf> {
        let ext = format.extension();
        let mut file_buf = vec![0u16; 1024];
        let initial_name: Vec<u16> = format!("{suggested_name}.{ext}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let copy_len = initial_name.len().min(file_buf.len() - 1);
        file_buf[..copy_len].copy_from_slice(&initial_name[..copy_len]);

        let filter: Vec<u16> = match format {
            CaptureSaveFormat::Png => "PNG Image (*.png)\0*.png\0All Files (*.*)\0*.*\0\0",
            CaptureSaveFormat::Bmp => "BMP Image (*.bmp)\0*.bmp\0All Files (*.*)\0*.*\0\0",
            CaptureSaveFormat::Tiff => "TIFF Image (*.tiff)\0*.tiff\0All Files (*.*)\0*.*\0\0",
        }
        .encode_utf16()
        .collect();
        let def_ext: Vec<u16> = ext.encode_utf16().chain(std::iter::once(0)).collect();
        let init_dir_w: Option<Vec<u16>> = initial_dir.filter(|s| !s.trim().is_empty()).map(|s| {
            OsString::from(s)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        });

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(file_buf.as_mut_ptr()),
            nMaxFile: file_buf.len() as u32,
            lpstrInitialDir: init_dir_w
                .as_ref()
                .map(|v| PCWSTR(v.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            lpstrDefExt: PCWSTR(def_ext.as_ptr()),
            ..Default::default()
        };

        // SAFETY: All wide string buffers live across synchronous `GetSaveFileNameW`.
        if unsafe { GetSaveFileNameW(&mut ofn).as_bool() } {
            let end = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            let path_os = OsString::from_wide(&file_buf[..end]);
            Some(PathBuf::from(path_os))
        } else {
            None
        }
    }
}

pub fn configure_capture_overlay_window(raw: RawWindowHandle) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Configures our own borderless overlay HWND as topmost tool window without taskbar entry.
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let next = ex | (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as i32;
        SetWindowLongW(hwnd, GWL_EXSTYLE, next);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
        );
    }
}

pub fn configure_pin_window(raw: RawWindowHandle, opacity: f32, click_through: bool) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    let alpha = (opacity.clamp(0.15, 1.0) * 255.0).round() as u8;
    // SAFETY: Updates WS_EX_LAYERED / WS_EX_TRANSPARENT / alpha on our own pinned HWND.
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let mut next = ex | (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0) as i32;
        if click_through {
            next |= WS_EX_TRANSPARENT.0 as i32;
        } else {
            next &= !(WS_EX_TRANSPARENT.0 as i32);
        }
        SetWindowLongW(hwnd, GWL_EXSTYLE, next);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

pub fn write_png_to_os_clipboard(png: &[u8]) -> Result<(), String> {
    // SAFETY: Standard Win32 clipboard ownership transfer via GlobalAlloc(GMEM_MOVEABLE).
    unsafe {
        if OpenClipboard(None).is_err() {
            return Err("OpenClipboard failed".into());
        }
        let _ = EmptyClipboard();
        let fmt_png = RegisterClipboardFormatW(w!("PNG"));
        let res = if fmt_png != 0 {
            write_clip_bytes(fmt_png, png)
        } else {
            Err("RegisterClipboardFormatW(PNG) failed".into())
        };
        let _ = CloseClipboard();
        res
    }
}

pub fn write_text_to_os_clipboard(text: &str) -> Result<(), String> {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes: Vec<u8> = utf16.iter().flat_map(|u| u.to_le_bytes()).collect();
    // SAFETY: Transfers UTF-16 NUL-terminated buffer ownership to the OS clipboard.
    unsafe {
        if OpenClipboard(None).is_err() {
            return Err("OpenClipboard failed".into());
        }
        let _ = EmptyClipboard();
        let res = write_clip_bytes(u32::from(CF_UNICODETEXT.0), &bytes);
        let _ = CloseClipboard();
        res
    }
}

struct MonitorInfo {
    hmonitor: HMONITOR,
    phys_rect: RECT,
    scale_factor: f32,
    is_primary: bool,
}

unsafe extern "system" fn capture_monitor_enum_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _lprc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: `lparam` points to stack-local `Vec<MonitorInfo>` during synchronous `EnumDisplayMonitors`.
    let list = unsafe { &mut *(lparam.0 as *mut Vec<MonitorInfo>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: Populates monitor bounds and primary flag.
    if unsafe { GetMonitorInfoW(hmon, (&mut info.monitorInfo as *mut _).cast()).as_bool() } {
        let mut dpi_x = USER_DEFAULT_SCREEN_DPI;
        let mut dpi_y = USER_DEFAULT_SCREEN_DPI;
        // SAFETY: Read-only PerMonitorV2 DPI query.
        let scale = if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
            .is_ok()
            && dpi_x > 0
        {
            dpi_x as f32 / USER_DEFAULT_SCREEN_DPI as f32
        } else {
            1.0
        };
        list.push(MonitorInfo {
            hmonitor: hmon,
            phys_rect: info.monitorInfo.rcMonitor,
            scale_factor: scale,
            is_primary: (info.monitorInfo.dwFlags & 1) != 0,
        });
    }
    BOOL(1)
}

unsafe fn scale_for_point(pt: POINT) -> f32 {
    // SAFETY: Read-only monitor handle and DPI lookup.
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut dpi_x = USER_DEFAULT_SCREEN_DPI;
        let mut dpi_y = USER_DEFAULT_SCREEN_DPI;
        if !hmon.is_invalid()
            && GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x > 0
        {
            dpi_x as f32 / USER_DEFAULT_SCREEN_DPI as f32
        } else {
            1.0
        }
    }
}

fn capture_physical_rect_exact(
    phys_x: i32,
    phys_y: i32,
    width: u32,
    height: u32,
) -> Result<PixelBuffer, CaptureError> {
    let w = width.clamp(1, 16_384) as i32;
    let h = height.clamp(1, 16_384) as i32;
    // SAFETY: Acquires virtual screen DC, blits exact physical pixels into a top-down 32bpp DIB,
    // copies RGBA8 out, and unconditionally releases every GDI object.
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(CaptureError::Internal("GetDC failed".into()));
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return Err(CaptureError::Internal("CreateCompatibleDC failed".into()));
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbitmap =
            match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) {
                Ok(b) if !b.is_invalid() && !bits_ptr.is_null() => b,
                _ => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err(CaptureError::Internal("CreateDIBSection failed".into()));
                }
            };

        let old_obj = SelectObject(mem_dc, HGDIOBJ(hbitmap.0));
        let ok = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), phys_x, phys_y, SRCCOPY).is_ok();
        let result = if ok {
            let byte_len = (w as usize) * (h as usize) * 4;
            let src = std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len);
            let mut rgba = vec![0u8; byte_len];
            for (dst_px, src_px) in rgba
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0.iter())
            {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = 255;
            }
            PixelBuffer::new(w as u32, h as u32, rgba)
        } else {
            Err(CaptureError::Internal("BitBlt capture failed".into()))
        };

        let _ = SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(HGDIOBJ(hbitmap.0));
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        result
    }
}

unsafe fn read_clip_bytes(format: u32) -> Option<Vec<u8>> {
    // SAFETY: Caller holds OpenClipboard lock.
    unsafe {
        let handle = GetClipboardData(format).ok()?;
        let hglobal = HGLOBAL(handle.0);
        let size = GlobalSize(hglobal);
        if size == 0 || size > 64 * 1024 * 1024 {
            return None;
        }
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(hglobal);
        Some(bytes)
    }
}

unsafe fn write_clip_bytes(format: u32, data: &[u8]) -> Result<(), String> {
    // SAFETY: Caller holds OpenClipboard lock; OS owns HGLOBAL after SetClipboardData succeeds.
    unsafe {
        let hglobal = GlobalAlloc(GMEM_MOVEABLE, data.len()).map_err(|e| e.to_string())?;
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
        let _ = GlobalUnlock(hglobal);
        let hmem = windows::Win32::Foundation::HANDLE(hglobal.0);
        SetClipboardData(format, Some(hmem)).map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn wrap_dib_as_bmp(dib: &[u8]) -> Option<Vec<u8>> {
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
        .saturating_add(header_size)
        .saturating_add(palette_entries.saturating_mul(4))
        .saturating_add(mask_bytes);
    let file_size = 14u32.saturating_add(dib.len() as u32);
    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}
