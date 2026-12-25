use std::collections::VecDeque;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use raw_window_handle::RawWindowHandle;
use snipark_capture::{
    CaptureError, DisplaySnapshot, PermissionState, PinClipboardContent, PixelBuffer, PixelRect,
    SaveFileDialogPort, ScreenCapturePort, ScrollDirection, WindowSnapRect,
};
use snipark_domain::{CaptureSaveFormat, Point, Rect};
use windows::Win32::Foundation::{COLORREF, HGLOBAL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_CLOAKED, DWMWA_COLOR_NONE,
    DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_NCRENDERING_POLICY, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DwmFlush, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, PtInRect, ReleaseDC, SRCCOPY, ScreenToClient, SelectObject,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance,
    CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, TreeScope_Children,
    UIA_BoundingRectanglePropertyId, UIA_IsOffscreenPropertyId,
};
use windows::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, IsWindowEnabled, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx,
    EnumChildWindows, EnumWindows, GW_HWNDNEXT, GWL_EXSTYLE, GWL_STYLE, GetClassNameW,
    GetClientRect, GetCursorPos, GetLayeredWindowAttributes, GetTopWindow, GetWindow,
    GetWindowDisplayAffinity, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
    GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindowVisible,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, PostMessageW, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, USER_DEFAULT_SCREEN_DPI, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    WHEEL_DELTA, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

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

        // Temporarily exclude requested Snipark windows without clobbering windows that already
        // have `WDA_EXCLUDEFROMCAPTURE` enabled (e.g. Liquid Glass panels).
        let mut restore_hwnds = Vec::new();
        for &tok in exclude_window_tokens {
            if tok != 0 {
                let hwnd = HWND(tok as *mut core::ffi::c_void);
                let mut prev_affinity = 0u32;
                // SAFETY: Validating affinity and temporarily applying WDA_EXCLUDEFROMCAPTURE on our own HWND.
                let already_excluded = unsafe {
                    GetWindowDisplayAffinity(hwnd, &mut prev_affinity).is_ok()
                        && prev_affinity == WDA_EXCLUDEFROMCAPTURE.0
                };
                if !already_excluded
                    && unsafe { IsWindowVisible(hwnd).as_bool() }
                    && unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok() }
                {
                    restore_hwnds.push(hwnd);
                }
            }
        }
        if !restore_hwnds.is_empty() {
            // SAFETY: Waits for one DWM composition cycle so newly excluded HWNDs are hidden from BitBlt.
            unsafe {
                let _ = DwmFlush();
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
                physical_bounds: PixelRect::new(m.phys_rect.left, m.phys_rect.top, w, h),
                scale_factor: scale,
                is_primary: m.is_primary,
                image,
            });
        }

        for hwnd in restore_hwnds {
            // SAFETY: Restores default display affinity on our own HWND that was not previously excluded.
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
        struct TopWinSeed {
            hwnd_raw: usize,
            window_id: u64,
            z_order: i32,
            phys: PixelRect,
            scale: f32,
        }
        struct EnumCtx {
            exclude_pid: u32,
            z_order: i32,
            windows: Vec<WindowSnapRect>,
            seeds: Vec<TopWinSeed>,
        }
        let mut ctx = EnumCtx {
            exclude_pid,
            z_order: 0,
            windows: Vec::new(),
            seeds: Vec::new(),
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
            // SAFETY: Read-only style / alpha / class / title checks to filter Windows 10/11 ghost overlays.
            let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
            if (ex_style & WS_EX_LAYERED.0) != 0 {
                let mut alpha = 255u8;
                let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
                if unsafe {
                    GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags))
                }
                .is_ok()
                    && flags.contains(LWA_ALPHA)
                    && alpha <= 4
                {
                    return BOOL(1);
                }
            }
            let mut cls_buf = [0u16; 128];
            // SAFETY: Writes NUL-terminated UTF-16 class name into stack buffer.
            let cls_len = unsafe { GetClassNameW(hwnd, &mut cls_buf) }.max(0) as usize;
            let cls_name = String::from_utf16_lossy(&cls_buf[..cls_len.min(cls_buf.len())]);
            // SAFETY: Read-only window title length query.
            let has_title = unsafe { GetWindowTextLengthW(hwnd) } > 0;
            if crate::is_ignored_windows_snap_class(&cls_name, ex_style, has_title) {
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
            let w_px = (rc.right - rc.left) as u32;
            let h_px = (rc.bottom - rc.top) as u32;
            let phys = PixelRect::new(rc.left, rc.top, w_px, h_px);
            let mid = POINT {
                x: (rc.left + rc.right) / 2,
                y: (rc.top + rc.bottom) / 2,
            };
            // SAFETY: Read-only monitor DPI lookup.
            let scale = unsafe { scale_for_point(mid) };
            let window_id = hwnd.0 as usize as u64;
            let z_order = ctx.z_order;
            ctx.windows.push(WindowSnapRect {
                window_id,
                parent_window_id: None,
                depth: 0,
                logical_bounds: Rect::new(
                    rc.left as f32 / scale,
                    rc.top as f32 / scale,
                    w_px as f32 / scale,
                    h_px as f32 / scale,
                ),
                physical_bounds: Some(phys),
                z_order,
                title: None,
            });
            if ctx.seeds.len() < 10 {
                ctx.seeds.push(TopWinSeed {
                    hwnd_raw: hwnd.0 as usize,
                    window_id,
                    z_order,
                    phys,
                    scale,
                });
            }
            ctx.z_order += 1;
            BOOL(1)
        }

        // SAFETY: `ctx` outlives synchronous `EnumWindows`.
        unsafe {
            let _ = EnumWindows(Some(enum_proc), LPARAM((&mut ctx as *mut EnumCtx) as isize));
        }

        let mut next_synth_id = 0x8000_0000_0000_0000u64;

        // 2. Fast child-HWND pass for classic Win32 panes/toolbars/Explorer regions (< 1ms).
        for seed in &ctx.seeds {
            struct ChildCtx {
                parent_id: u64,
                parent_z: i32,
                parent_phys: PixelRect,
                scale: f32,
                next_id: u64,
                out: Vec<WindowSnapRect>,
            }
            let mut cctx = ChildCtx {
                parent_id: seed.window_id,
                parent_z: seed.z_order,
                parent_phys: seed.phys,
                scale: seed.scale,
                next_id: next_synth_id,
                out: Vec::new(),
            };
            unsafe extern "system" fn child_proc(child: HWND, lparam: LPARAM) -> BOOL {
                // SAFETY: `lparam` points to stack-local `ChildCtx` during synchronous `EnumChildWindows`.
                let cctx = unsafe { &mut *(lparam.0 as *mut ChildCtx) };
                if cctx.out.len() >= 48 {
                    return BOOL(0);
                }
                // SAFETY: Read-only child window visibility & style checks.
                if !unsafe { IsWindowVisible(child).as_bool() } {
                    return BOOL(1);
                }
                let ex = unsafe { GetWindowLongPtrW(child, GWL_EXSTYLE) } as u32;
                if (ex & WS_EX_TRANSPARENT.0) != 0 {
                    return BOOL(1);
                }
                let mut rc = RECT::default();
                if unsafe { GetWindowRect(child, &mut rc) }.is_err() {
                    return BOOL(1);
                }
                if let Some(clamped) = clamp_child_rect(rc, cctx.parent_phys) {
                    let id = cctx.next_id;
                    cctx.next_id = cctx.next_id.wrapping_add(1);
                    cctx.out.push(WindowSnapRect {
                        window_id: id,
                        parent_window_id: Some(cctx.parent_id),
                        depth: 1,
                        logical_bounds: Rect::new(
                            clamped.x as f32 / cctx.scale,
                            clamped.y as f32 / cctx.scale,
                            clamped.width as f32 / cctx.scale,
                            clamped.height as f32 / cctx.scale,
                        ),
                        physical_bounds: Some(clamped),
                        z_order: cctx.parent_z,
                        title: None,
                    });
                }
                BOOL(1)
            }
            let parent_hwnd = HWND(seed.hwnd_raw as *mut core::ffi::c_void);
            // SAFETY: `cctx` outlives synchronous `EnumChildWindows`.
            unsafe {
                let _ = EnumChildWindows(
                    Some(parent_hwnd),
                    Some(child_proc),
                    LPARAM((&mut cctx as *mut ChildCtx) as isize),
                );
            }
            next_synth_id = cctx.next_id;
            ctx.windows.extend(cctx.out);
        }

        // 3. Bounded UI Automation pass (Chrome/Edge/VS Code/Electron/WinUI3/WPF controls) on a
        //    dedicated MTA worker thread with strict 65ms deadline so capture never stalls.
        let uia_seeds: Vec<(usize, u64, i32, PixelRect, f32)> = ctx
            .seeds
            .iter()
            .take(6)
            .map(|s| (s.hwnd_raw, s.window_id, s.z_order, s.phys, s.scale))
            .collect();
        if !uia_seeds.is_empty()
            && let Ok(uia_elems) =
                std::thread::spawn(move || collect_uia_snap_elements(&uia_seeds, next_synth_id))
                    .join()
        {
            ctx.windows.extend(uia_elems);
        }

        ctx.windows
    }

    fn send_scroll_wheel_at(
        &self,
        phys_pt: (i32, i32),
        _logical_pt: Point,
        delta_lines: i32,
        direction: ScrollDirection,
        allow_send_input_fallback: bool,
    ) -> Result<(), CaptureError> {
        if delta_lines == 0 {
            return Ok(());
        }
        // Win32 sign convention:
        // - Vertical WM_MOUSEWHEEL: negative WHEEL_DELTA scrolls DOWN (forward).
        // - Horizontal WM_MOUSEHWHEEL: positive WHEEL_DELTA scrolls RIGHT (forward).
        let wheel_delta = match direction {
            ScrollDirection::Vertical => -(delta_lines.saturating_mul(WHEEL_DELTA as i32)),
            ScrollDirection::Horizontal => delta_lines.saturating_mul(WHEEL_DELTA as i32),
        };

        // 1. Primary path (never moves or hijacks the user's cursor): walk the live z-order to
        //    find the deepest visible non-cloaked target HWND beneath `phys_pt` and post
        //    WM_MOUSEWHEEL / WM_MOUSEHWHEEL directly to it.
        if !allow_send_input_fallback && let Some(target) = find_scroll_target_hwnd(phys_pt) {
            let msg = match direction {
                ScrollDirection::Vertical => WM_MOUSEWHEEL,
                ScrollDirection::Horizontal => WM_MOUSEHWHEEL,
            };
            let wparam = WPARAM(usize::from(wheel_delta as u16) << 16);
            let lparam = LPARAM(
                ((usize::from(phys_pt.1 as u16) << 16) | usize::from(phys_pt.0 as u16)) as isize,
            );
            // SAFETY: Posts a standard mouse-wheel message to the live external window at `phys_pt`.
            if unsafe { PostMessageW(Some(target), msg, wparam, lparam) }.is_ok() {
                return Ok(());
            }
        }

        // 2. Fallback path (only when caller explicitly detected no motion from PostMessageW and
        //    confirmed the cursor is inside the capture rect — NEVER calls SetCursorPos).
        if !allow_send_input_fallback {
            return Ok(());
        }
        // SAFETY: Standard SendInput mouse wheel synthesis without moving the user's cursor.
        unsafe {
            let flags = match direction {
                ScrollDirection::Vertical => MOUSEEVENTF_WHEEL,
                ScrollDirection::Horizontal => MOUSEEVENTF_HWHEEL,
            };
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: wheel_delta as u32,
                        dwFlags: flags,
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

    fn current_cursor_physical_pos(&self) -> Option<(i32, i32)> {
        let mut pt = POINT::default();
        // SAFETY: Read-only Win32 virtual-screen physical cursor coordinate query.
        if unsafe { GetCursorPos(&mut pt) }.is_ok() {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }

    fn probe_ui_elements_at(&self, phys_pt: (i32, i32), top_window_id: u64) -> Vec<PixelRect> {
        if top_window_id == 0 {
            return Vec::new();
        }
        let hwnd_raw = top_window_id as usize;
        // Run inside an isolated MTA thread so UIA calls never conflict with any STA apartment
        // and never block the GPUI UI thread (caller invokes this via background_executor).
        std::thread::spawn(move || probe_uia_elements_at_point(phys_pt, hwnd_raw))
            .join()
            .unwrap_or_default()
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

        // SAFETY: Initialize STA COM if called on a background worker thread so Explorer-backed
        // `GetSaveFileNameW` dialogs run cleanly without touching or re-entering GPUI's UI thread.
        let sta_owned = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        struct StaGuard(bool);
        impl Drop for StaGuard {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: Paired with successful `CoInitializeEx` above.
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _sta_guard = StaGuard(sta_owned);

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

fn find_scroll_target_hwnd(phys_pt: (i32, i32)) -> Option<HWND> {
    let screen_pt = POINT {
        x: phys_pt.0,
        y: phys_pt.1,
    };
    // SAFETY: Read-only Win32 z-order walk skipping our own process, cloaked UWP shells, and
    // click-through transparent overlays (`WS_EX_LAYERED | WS_EX_TRANSPARENT`).
    unsafe {
        let own_pid = GetCurrentProcessId();
        let pass_through = (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize;
        let mut cur = GetTopWindow(None).ok()?;
        let mut top_target: Option<HWND> = None;

        while !cur.is_invalid() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(cur, Some(&mut pid));
            let ex = GetWindowLongPtrW(cur, GWL_EXSTYLE);
            let mut bounds = RECT::default();
            if pid != own_pid
                && IsWindowVisible(cur).as_bool()
                && IsWindowEnabled(cur).as_bool()
                && (ex & pass_through) != pass_through
                && GetWindowRect(cur, &mut bounds).is_ok()
                && PtInRect(&bounds, screen_pt).as_bool()
            {
                let mut cloaked = 0u32;
                let is_cloaked = DwmGetWindowAttribute(
                    cur,
                    DWMWA_CLOAKED,
                    (&mut cloaked as *mut u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                )
                .is_ok()
                    && cloaked != 0;
                if !is_cloaked {
                    top_target = Some(cur);
                    break;
                }
            }
            cur = match GetWindow(cur, GW_HWNDNEXT) {
                Ok(next) if !next.is_invalid() && next != cur => next,
                _ => break,
            };
        }

        let mut target = top_target?;
        // Drill into the deepest interactive child HWND under `screen_pt` (bounded to avoid loops).
        for _ in 0..16 {
            let mut client_pt = screen_pt;
            if !ScreenToClient(target, &mut client_pt).as_bool() {
                break;
            }
            let child = ChildWindowFromPointEx(
                target,
                client_pt,
                CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
            );
            if child.is_invalid() || child == target {
                break;
            }
            target = child;
        }
        Some(target)
    }
}

unsafe fn disable_dwm_chrome(hwnd: HWND) {
    let policy = DWMNCRP_DISABLED;
    let corner = DWMWCP_DONOTROUND;
    let border_none = DWMWA_COLOR_NONE;
    // SAFETY: Disables DWM non-client border/shadow/rounding on our own borderless overlay HWND.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            std::ptr::from_ref(&policy).cast(),
            std::mem::size_of_val(&policy) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            std::ptr::from_ref(&corner).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            std::ptr::from_ref(&border_none).cast(),
            std::mem::size_of_val(&border_none) as u32,
        );
    }
}

pub fn configure_capture_overlay_window(raw: RawWindowHandle) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Converts GPUI's `WindowKind::PopUp` (`WINDOW_STYLE(0)` == `WS_OVERLAPPED`) into a
    // true zero-frame `WS_POPUP` topmost tool window with no DWM chrome so `WM_NCCALCSIZE` adds
    // 0px non-client inset and the frozen desktop never jumps or shifts on `Ctrl+1`.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let frame_mask =
            (WS_CAPTION.0 | WS_THICKFRAME.0 | WS_BORDER.0 | WS_DLGFRAME.0 | WS_SYSMENU.0) as isize;
        let next_style = (style & !frame_mask) | (WS_POPUP.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_STYLE, next_style);

        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = ex | (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        disable_dwm_chrome(hwnd);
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

pub fn position_capture_overlay_window_physical(raw: RawWindowHandle, phys_rect: PixelRect) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    let target_w = phys_rect.width.max(1) as i32;
    let target_h = phys_rect.height.max(1) as i32;
    // SAFETY: Aligns our fullscreen capture overlay's CLIENT surface 1:1 with exact monitor
    // physical bounds (`phys_rect`), first applying `SWP_FRAMECHANGED` at the target monitor's DPI
    // and then compensating any residual non-client delta measured via `ClientToScreen`/`GetClientRect`.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            phys_rect.x,
            phys_rect.y,
            target_w,
            target_h,
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );

        let mut win_rect = RECT::default();
        let mut cli_rect = RECT::default();
        let mut cli_origin = POINT { x: 0, y: 0 };
        if GetWindowRect(hwnd, &mut win_rect).is_ok()
            && GetClientRect(hwnd, &mut cli_rect).is_ok()
            && ClientToScreen(hwnd, &mut cli_origin).as_bool()
        {
            let left_off = (cli_origin.x - win_rect.left).clamp(0, 32);
            let top_off = (cli_origin.y - win_rect.top).clamp(0, 32);
            let width_off =
                ((win_rect.right - win_rect.left) - (cli_rect.right - cli_rect.left)).clamp(0, 64);
            let height_off =
                ((win_rect.bottom - win_rect.top) - (cli_rect.bottom - cli_rect.top)).clamp(0, 64);
            let cli_w = cli_rect.right - cli_rect.left;
            let cli_h = cli_rect.bottom - cli_rect.top;
            if cli_origin.x != phys_rect.x
                || cli_origin.y != phys_rect.y
                || cli_w != target_w
                || cli_h != target_h
            {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    phys_rect.x - left_off,
                    phys_rect.y - top_off,
                    target_w + width_off,
                    target_h + height_off,
                    SWP_NOACTIVATE,
                );
            }
        }
    }
}

pub fn configure_pin_window(raw: RawWindowHandle, _opacity: f32, click_through: bool) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Keeps DirectComposition (`WS_EX_NOREDIRECTIONBITMAP`) intact when `click_through` is
    // false so native `HTCAPTION` window dragging and GPUI `.opacity()` work cleanly; enables
    // `WS_EX_LAYERED | WS_EX_TRANSPARENT` only when mouse click-through is explicitly requested.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mut next = ex | (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as isize;
        if click_through {
            next |= (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize;
        } else {
            next &= !((WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        if click_through {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
        disable_dwm_chrome(hwnd);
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

pub fn configure_scroll_hud_window(raw: RawWindowHandle) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Keeps floating Scroll HUD on top and excluded from screen capture (`WDA_EXCLUDEFROMCAPTURE`).
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = ex | (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        disable_dwm_chrome(hwnd);
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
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

/// Raises a floating HUD window (e.g. `ScrollToolbarView`) to the top of the topmost Z-order
/// without activating it or stealing keyboard/wheel focus from the scrolling target app.
pub fn raise_floating_window(raw: RawWindowHandle) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Valid HWND from GPUI's live `RawWindowHandle`; `SWP_NOACTIVATE` preserves focus.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn configure_scroll_frame_window(raw: RawWindowHandle) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Makes scroll capture border click-through and excluded from screen capture so mouse
    // wheel reaches the target app and stitched pixels are never polluted by our border.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = ex
            | (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0)
                as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        disable_dwm_chrome(hwnd);
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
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

fn clamp_child_rect_raw(rc: RECT, parent: PixelRect) -> Option<PixelRect> {
    let x0 = rc.left.max(parent.x);
    let y0 = rc.top.max(parent.y);
    let x1 = rc.right.min(parent.right());
    let y1 = rc.bottom.min(parent.bottom());
    let w = x1 - x0;
    let h = y1 - y0;
    if w < 10 || h < 10 {
        return None;
    }
    Some(PixelRect::new(x0, y0, w as u32, h as u32))
}

fn is_same_as_parent(r: PixelRect, parent: PixelRect) -> bool {
    (r.x - parent.x).abs() <= 3
        && (r.y - parent.y).abs() <= 3
        && (r.right() - parent.right()).abs() <= 3
        && (r.bottom() - parent.bottom()).abs() <= 3
}

fn clamp_child_rect(rc: RECT, parent: PixelRect) -> Option<PixelRect> {
    let clamped = clamp_child_rect_raw(rc, parent)?;
    if clamped.width < 12 || clamped.height < 12 || is_same_as_parent(clamped, parent) {
        return None;
    }
    Some(clamped)
}

fn collect_uia_snap_elements(
    seeds: &[(usize, u64, i32, PixelRect, f32)],
    mut next_id: u64,
) -> Vec<WindowSnapRect> {
    let mut out = Vec::new();
    // SAFETY: Initializes an isolated MTA COM apartment on this short-lived worker thread,
    // queries UI Automation with batched `FindAllBuildCache` within an 80ms wall-clock budget,
    // and unconditionally uninitializes COM on exit.
    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = init_hr.is_ok();
        struct ComGuard(bool);
        impl Drop for ComGuard {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: Paired with successful `CoInitializeEx` on this worker thread.
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _guard = ComGuard(should_uninit);

        let Ok(automation) =
            CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
        else {
            return out;
        };
        let _ = automation.SetConnectionTimeout(40);
        let _ = automation.SetTransactionTimeout(40);
        let Ok(cache_req) = automation.CreateCacheRequest() else {
            return out;
        };
        if cache_req
            .AddProperty(UIA_BoundingRectanglePropertyId)
            .is_err()
            || cache_req.AddProperty(UIA_IsOffscreenPropertyId).is_err()
        {
            return out;
        }
        let Ok(control_cond) = automation.ControlViewCondition() else {
            return out;
        };

        let deadline = Instant::now() + Duration::from_millis(80);
        const MAX_TOTAL_ELEMS: usize = 320;
        const MAX_DEPTH: u16 = 6;
        const MAX_CHILDREN_PER_NODE: i32 = 48;

        for &(hwnd_raw, parent_id, parent_z, parent_phys, scale) in seeds {
            if Instant::now() >= deadline || out.len() >= MAX_TOTAL_ELEMS {
                break;
            }
            let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            let Ok(root) = automation.ElementFromHandle(hwnd) else {
                continue;
            };
            let mut queue: VecDeque<(IUIAutomationElement, u16)> = VecDeque::new();
            queue.push_back((root, 0));

            while let Some((elem, depth)) = queue.pop_front() {
                if Instant::now() >= deadline || out.len() >= MAX_TOTAL_ELEMS {
                    break;
                }
                if depth >= MAX_DEPTH {
                    continue;
                }
                let Ok(children) =
                    elem.FindAllBuildCache(TreeScope_Children, &control_cond, &cache_req)
                else {
                    continue;
                };
                let len = children.Length().unwrap_or(0).min(MAX_CHILDREN_PER_NODE);
                for idx in 0..len {
                    if Instant::now() >= deadline || out.len() >= MAX_TOTAL_ELEMS {
                        break;
                    }
                    let Ok(child) = children.GetElement(idx) else {
                        continue;
                    };
                    let offscreen = child
                        .CachedIsOffscreen()
                        .map(|b| b.as_bool())
                        .unwrap_or(false);
                    if offscreen {
                        continue;
                    }
                    let Ok(rc) = child.CachedBoundingRectangle() else {
                        continue;
                    };
                    let Some(clamped_raw) = clamp_child_rect_raw(rc, parent_phys) else {
                        continue;
                    };
                    // IMPORTANT: Even when a depth-1 wrapper pane matches `parent_phys`
                    // (e.g. Chrome `RootView`/`BrowserView`, UWP `CoreWindow`, WinUI `XamlSource`),
                    // we MUST still descend into its children so real buttons/panes are discovered!
                    if depth + 1 < MAX_DEPTH && queue.len() < 160 {
                        queue.push_back((child, depth + 1));
                    }
                    if clamped_raw.width >= 12
                        && clamped_raw.height >= 12
                        && !is_same_as_parent(clamped_raw, parent_phys)
                    {
                        let id = next_id;
                        next_id = next_id.wrapping_add(1);
                        out.push(WindowSnapRect {
                            window_id: id,
                            parent_window_id: Some(parent_id),
                            depth: depth + 1,
                            logical_bounds: Rect::new(
                                clamped_raw.x as f32 / scale,
                                clamped_raw.y as f32 / scale,
                                clamped_raw.width as f32 / scale,
                                clamped_raw.height as f32 / scale,
                            ),
                            physical_bounds: Some(clamped_raw),
                            z_order: parent_z,
                            title: None,
                        });
                    }
                }
            }
        }
    }
    out
}

/// Point-guided top-down UIA drill-down beneath `phys_pt` inside `hwnd_raw`.
/// Uses batched `FindAllBuildCache(TreeScope_Children)` to prune every subtree not containing
/// `phys_pt`, descending up to depth 24 through full-window wrapper panes (Chrome/Edge/Electron/
/// VS Code/Explorer/WinUI3/WPF) in ~10-30ms without ever blocking the GPUI UI thread.
fn probe_uia_elements_at_point(phys_pt: (i32, i32), hwnd_raw: usize) -> Vec<PixelRect> {
    let mut found: Vec<PixelRect> = Vec::new();
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    if hwnd.is_invalid() {
        return found;
    }

    // SAFETY: Isolated MTA worker thread initializing COM, running bounded batched UIA queries,
    // and unconditionally calling `CoUninitialize` via RAII guard.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return found;
        }
        let mut rc = RECT::default();
        let ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rc as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
            || GetWindowRect(hwnd, &mut rc).is_ok();
        if !ok || rc.right - rc.left < 16 || rc.bottom - rc.top < 16 {
            return found;
        }
        let parent_phys = PixelRect::new(
            rc.left,
            rc.top,
            (rc.right - rc.left) as u32,
            (rc.bottom - rc.top) as u32,
        );
        if !parent_phys.contains_point(phys_pt.0, phys_pt.1) {
            return found;
        }

        let init_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = init_hr.is_ok();
        struct ComGuard(bool);
        impl Drop for ComGuard {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: Paired with successful `CoInitializeEx` above.
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _guard = ComGuard(should_uninit);

        let Ok(automation) =
            CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
        else {
            return found;
        };
        let _ = automation.SetConnectionTimeout(40);
        let _ = automation.SetTransactionTimeout(40);
        let Ok(cache_req) = automation.CreateCacheRequest() else {
            return found;
        };
        if cache_req
            .AddProperty(UIA_BoundingRectanglePropertyId)
            .is_err()
            || cache_req.AddProperty(UIA_IsOffscreenPropertyId).is_err()
        {
            return found;
        }
        let Ok(control_cond) = automation.ControlViewCondition() else {
            return found;
        };
        let raw_cond = automation.RawViewCondition().ok();
        let Ok(mut cur) = automation.ElementFromHandle(hwnd) else {
            return found;
        };

        let deadline = Instant::now() + Duration::from_millis(90);
        let mut cur_area = u64::from(parent_phys.width) * u64::from(parent_phys.height);
        let mut same_size_hops = 0u32;

        let pick_best = |elem: &IUIAutomationElement,
                         cur_area: u64,
                         cond: &windows::Win32::UI::Accessibility::IUIAutomationCondition|
         -> Option<(IUIAutomationElement, PixelRect, u64)> {
            // SAFETY: Valid COM interfaces created in this thread's MTA apartment above.
            unsafe {
                let children = elem
                    .FindAllBuildCache(TreeScope_Children, cond, &cache_req)
                    .ok()?;
                let len = children.Length().unwrap_or(0).min(160);
                let mut best_smaller: Option<(IUIAutomationElement, PixelRect, u64)> = None;
                let mut best_wrapper: Option<(IUIAutomationElement, PixelRect, u64)> = None;
                for i in 0..len {
                    if Instant::now() >= deadline {
                        break;
                    }
                    let Ok(child) = children.GetElement(i) else {
                        continue;
                    };
                    if child
                        .CachedIsOffscreen()
                        .map(|b| b.as_bool())
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let Ok(crc) = child.CachedBoundingRectangle() else {
                        continue;
                    };
                    let Some(clamped) = clamp_child_rect_raw(crc, parent_phys) else {
                        continue;
                    };
                    if !clamped.contains_point(phys_pt.0, phys_pt.1) {
                        continue;
                    }
                    let area = u64::from(clamped.width) * u64::from(clamped.height);
                    if area < cur_area {
                        // Prefer smallest containing element; ties favor later-painted sibling.
                        let replace = best_smaller
                            .as_ref()
                            .is_none_or(|(_, _, prev_a)| area <= *prev_a);
                        if replace {
                            best_smaller = Some((child, clamped, area));
                        }
                    } else if best_wrapper.is_none() {
                        best_wrapper = Some((child, clamped, area));
                    }
                }
                best_smaller.or(best_wrapper)
            }
        };

        for _depth in 0..24 {
            if Instant::now() >= deadline {
                break;
            }
            let picked = pick_best(&cur, cur_area, &control_cond).or_else(|| {
                raw_cond
                    .as_ref()
                    .and_then(|rc_cond| pick_best(&cur, cur_area, rc_cond))
            });
            let Some((next_elem, next_rect, next_area)) = picked else {
                break;
            };
            if next_area >= cur_area {
                same_size_hops += 1;
                if same_size_hops > 8 {
                    break;
                }
            } else {
                same_size_hops = 0;
                cur_area = next_area;
            }
            if next_rect.width >= 10
                && next_rect.height >= 10
                && !is_same_as_parent(next_rect, parent_phys)
                && found.last() != Some(&next_rect)
            {
                found.push(next_rect);
            }
            cur = next_elem;
        }
    }

    found.reverse();
    found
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
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: Populates monitor bounds and primary flag.
    if unsafe { GetMonitorInfoW(hmon, &mut info).as_bool() } {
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
            phys_rect: info.rcMonitor,
            scale_factor: scale,
            is_primary: (info.dwFlags & 1) != 0,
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
