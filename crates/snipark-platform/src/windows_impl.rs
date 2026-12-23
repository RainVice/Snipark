use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMSBT_NONE, DWMWA_BORDER_COLOR, DWMWA_CLOAK, DWMWA_COLOR_NONE,
    DWMWA_NCRENDERING_POLICY, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmFlush, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    SAFEARRAY,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardOwner, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
};
use windows::Win32::System::Ole::{
    CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT, SafeArrayAccessData, SafeArrayDestroy,
    SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4};
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromWindow, CUIAutomation8, IAccessible, IUIAutomation2,
    IUIAutomationTextPattern, IUIAutomationTextPattern2, IUIAutomationTextRange,
    TextUnit_Character, UIA_TextPattern2Id, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    SetActiveWindow, SetFocus, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_RBUTTON, VK_V,
};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CHILDID_SELF, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GUITHREADINFO, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetMessageW, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, HWND_MESSAGE, HWND_TOPMOST, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, MSG, OBJID_CARET, PostThreadMessageW, RegisterClassW, SW_MAXIMIZE,
    SW_NORMAL, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, ShowWindowAsync, TranslateMessage, USER_DEFAULT_SCREEN_DPI, WDA_EXCLUDEFROMCAPTURE,
    WDA_NONE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLIPBOARDUPDATE, WM_QUIT, WNDCLASSW, WS_BORDER,
    WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
    WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::{BOOL, Interface, PWSTR, w};

use snipark_application::positioner::{physical_point_to_logical, physical_rect_to_logical};
use snipark_application::{
    ClipboardWritePayload, ClipboardWriteReceipt, PasteResult, PlatformClipboardBridge,
    TargetInputKind, TargetWindowContext,
};
use snipark_domain::{
    ClipboardSnapshot, DisplayWorkArea, FileRef, GlassEngine, GlassSettings, Point, Rect,
    Representation, SourceApp, SourceConfidence, SourceMethod,
};

use crate::{
    BackdropRgba, ListenerEvent, classify_target_input_kind, encode_hdrop_bytes,
    encode_png_to_dib_and_dibv5,
};

const MAX_OPEN_RETRIES: usize = 5;
const MAX_SINGLE_READ_BYTES: usize = 35 * 1024 * 1024;

#[derive(Default)]
pub struct WindowsPlatformBridge;

impl WindowsPlatformBridge {
    pub fn new() -> Self {
        Self
    }
}

impl PlatformClipboardBridge for WindowsPlatformBridge {
    fn write_clipboard(
        &self,
        payload: &ClipboardWritePayload,
        plain_only: bool,
    ) -> Result<ClipboardWriteReceipt, String> {
        let _guard = open_clipboard_with_retry()?;

        // SAFETY: Clipboard is exclusively opened by `_guard` on the current thread.
        unsafe {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;

            if let Some(text) = &payload.plain_text {
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                wide.push(0);
                let byte_len = wide.len() * 2;
                let hmem = alloc_global_bytes(std::slice::from_raw_parts(
                    wide.as_ptr().cast::<u8>(),
                    byte_len,
                ))?;
                SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(hmem.0)))
                    .map_err(|e| format!("SetClipboardData(CF_UNICODETEXT) failed: {e}"))?;
            }

            if !plain_only && let Some(html) = &payload.html {
                let fmt = RegisterClipboardFormatW(w!("HTML Format"));
                if fmt != 0 {
                    let cf_html = wrap_cf_html(html);
                    let hmem = alloc_global_bytes(cf_html.as_bytes())?;
                    let _ = SetClipboardData(fmt, Some(HANDLE(hmem.0)));
                }
            }

            if !plain_only && let Some(rtf) = &payload.rtf {
                let fmt = RegisterClipboardFormatW(w!("Rich Text Format"));
                if fmt != 0 {
                    let mut buf = rtf.as_bytes().to_vec();
                    buf.push(0);
                    let hmem = alloc_global_bytes(&buf)?;
                    let _ = SetClipboardData(fmt, Some(HANDLE(hmem.0)));
                }
            }

            if !plain_only
                && let Some(paths) = &payload.file_paths
                && let Some(hdrop_bytes) = encode_hdrop_bytes(paths)
            {
                let hmem = alloc_global_bytes(&hdrop_bytes)?;
                let _ = SetClipboardData(u32::from(CF_HDROP.0), Some(HANDLE(hmem.0)));

                // Signal DROPEFFECT_COPY (1) so Explorer, chat apps, and Chromium accept file pastes
                let fmt_effect = RegisterClipboardFormatW(w!("Preferred DropEffect"));
                if fmt_effect != 0 {
                    let effect_bytes = 1u32.to_le_bytes();
                    if let Ok(heff) = alloc_global_bytes(&effect_bytes) {
                        let _ = SetClipboardData(fmt_effect, Some(HANDLE(heff.0)));
                    }
                }
            }

            if !plain_only && let Some(png) = &payload.image_png {
                // Emit ALL THREE standard Windows image formats so every rich-text, chat, office,
                // browser, and legacy Win32 app pastes images seamlessly:
                // 1. Registered "PNG" (lossless alpha for Chromium / Electron / Office / Discord)
                let fmt_png = RegisterClipboardFormatW(w!("PNG"));
                if fmt_png != 0 {
                    let hmem = alloc_global_bytes(png)?;
                    let _ = SetClipboardData(fmt_png, Some(HANDLE(hmem.0)));
                }

                // 2. CF_DIBV5 (32-bit BGRA with alpha) + CF_DIB (24-bit BGR, auto-synthesizes CF_BITMAP)
                if let Some((dib, dibv5)) = encode_png_to_dib_and_dibv5(png) {
                    if let Ok(hdibv5) = alloc_global_bytes(&dibv5) {
                        let _ = SetClipboardData(u32::from(CF_DIBV5.0), Some(HANDLE(hdibv5.0)));
                    }
                    if let Ok(hdib) = alloc_global_bytes(&dib) {
                        let _ = SetClipboardData(u32::from(CF_DIB.0), Some(HANDLE(hdib.0)));
                    }
                }
            }

            let seq = GetClipboardSequenceNumber();
            Ok(ClipboardWriteReceipt {
                operation_token: payload.operation_token.clone(),
                sequence_number: Some(u64::from(seq)),
            })
        }
    }

    fn paste_into_target(&self, expected_target: Option<&TargetWindowContext>) -> PasteResult {
        let Some(target) = expected_target else {
            return PasteResult::CopiedOnlyFallback("no verified target window".into());
        };
        let target_hwnd = HWND(target.window_token as *mut core::ffi::c_void);

        let _ = self.restore_target_focus(Some(target));
        std::thread::sleep(Duration::from_millis(35));

        // SAFETY: Standard Win32 foreground validation and Ctrl+V keystroke injection.
        unsafe {
            let current_fg = GetForegroundWindow();
            if current_fg != target_hwnd {
                return PasteResult::CopiedOnlyFallback(
                    "target window no longer foreground".into(),
                );
            }
            let mut fg_pid = 0u32;
            GetWindowThreadProcessId(current_fg, Some(&mut fg_pid));
            if fg_pid != target.process_id {
                return PasteResult::CopiedOnlyFallback("target process changed".into());
            }

            let inputs = [
                key_input(VK_CONTROL, false),
                key_input(VK_V, false),
                key_input(VK_V, true),
                key_input(VK_CONTROL, true),
            ];
            let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
            if sent as usize == inputs.len() {
                PasteResult::Pasted
            } else {
                PasteResult::CopiedOnlyFallback(
                    "SendInput blocked (possibly elevated target)".into(),
                )
            }
        }
    }

    fn restore_target_focus(&self, expected_target: Option<&TargetWindowContext>) -> bool {
        let Some(target) = expected_target else {
            return false;
        };
        if target.window_token == 0 {
            return false;
        }
        let target_hwnd = HWND(target.window_token as *mut core::ffi::c_void);

        // SAFETY: Validates target HWND + PID before restoring foreground focus cleanly without
        // clobbering the target thread's own internal caret / focus child state.
        unsafe {
            if !IsWindow(Some(target_hwnd)).as_bool() {
                return false;
            }
            let mut target_pid = 0u32;
            let target_tid = GetWindowThreadProcessId(target_hwnd, Some(&mut target_pid));
            if target_tid == 0 || target_pid != target.process_id {
                return false;
            }

            // Direct transfer works immediately while Snipark owns foreground permission
            let _ = SetForegroundWindow(target_hwnd);

            if GetForegroundWindow() != target_hwnd {
                let cur_tid = GetCurrentThreadId();
                let fg = GetForegroundWindow();
                let fg_tid = if !fg.0.is_null() {
                    GetWindowThreadProcessId(fg, None)
                } else {
                    0
                };
                let attach_tid = if fg_tid != 0 && fg_tid != cur_tid {
                    fg_tid
                } else {
                    target_tid
                };
                let attached = attach_tid != 0
                    && attach_tid != cur_tid
                    && AttachThreadInput(attach_tid, cur_tid, true).as_bool();
                let _ = BringWindowToTop(target_hwnd);
                let _ = SetForegroundWindow(target_hwnd);
                if attached {
                    let _ = AttachThreadInput(attach_tid, cur_tid, false);
                }
            }

            if GetForegroundWindow() != target_hwnd {
                return false;
            }

            // Only re-assert child focus if the target thread lost its focused child HWND
            if let Some(child_tok) = target.focus_child_token
                && child_tok != 0
            {
                let child_hwnd = HWND(child_tok as *mut core::ffi::c_void);
                let mut info = GUITHREADINFO {
                    cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                let focus_missing =
                    GetGUIThreadInfo(target_tid, &mut info).is_ok() && info.hwndFocus.0.is_null();
                if focus_missing
                    && IsWindow(Some(child_hwnd)).as_bool()
                    && GetWindowThreadProcessId(child_hwnd, None) == target_tid
                {
                    let cur_tid = GetCurrentThreadId();
                    let attached = target_tid != cur_tid
                        && AttachThreadInput(target_tid, cur_tid, true).as_bool();
                    let _ = SetFocus(Some(child_hwnd));
                    if attached {
                        let _ = AttachThreadInput(target_tid, cur_tid, false);
                    }
                }
            }

            true
        }
    }

    fn capture_target_context(&self) -> Option<TargetWindowContext> {
        // SAFETY: Fast read-only query of foreground window, GUI thread focus child, and window
        // class names (<0.2ms, zero COM/UIA overhead on panel open).
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            let tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == std::process::id() {
                return None;
            }
            let app_name = query_process_app(pid).map(|a| a.display_name);

            let mut focus_child_hwnd: Option<HWND> = None;
            if tid != 0 {
                let mut info = GUITHREADINFO {
                    cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                if GetGUIThreadInfo(tid, &mut info).is_ok() && !info.hwndFocus.0.is_null() {
                    focus_child_hwnd = Some(info.hwndFocus);
                }
            }

            let input_kind =
                detect_windows_target_input_kind_fast(hwnd, focus_child_hwnd, app_name.as_deref());

            Some(TargetWindowContext {
                window_token: hwnd.0 as usize as u64,
                process_id: pid,
                app_name,
                focus_child_token: focus_child_hwnd.map(|h| h.0 as usize as u64),
                input_kind,
            })
        }
    }

    fn refine_target_input_kind(&self, target: &TargetWindowContext) -> TargetInputKind {
        if target.input_kind != TargetInputKind::RichOrUnknown || target.window_token == 0 {
            return target.input_kind;
        }
        let top_hwnd = HWND(target.window_token as *mut core::ffi::c_void);
        // SAFETY: Read-only foreground check before running UIA `GetFocusedElement()`.
        if unsafe { GetForegroundWindow() } != top_hwnd {
            let _ = self.restore_target_focus(Some(target));
            std::thread::sleep(Duration::from_millis(20));
        }
        let focus_child_hwnd = target
            .focus_child_token
            .filter(|&tok| tok != 0)
            .map(|tok| HWND(tok as *mut core::ffi::c_void));
        detect_windows_target_input_kind_uia(top_hwnd, focus_child_hwnd, target.app_name.as_deref())
    }

    fn current_displays(&self) -> Vec<DisplayWorkArea> {
        let mut displays: Vec<DisplayWorkArea> = Vec::new();
        // SAFETY: `displays` outlives the synchronous EnumDisplayMonitors callback.
        unsafe {
            let ptr = (&mut displays as *mut Vec<DisplayWorkArea>) as isize;
            let _ = EnumDisplayMonitors(None, None, Some(monitor_enum_proc), LPARAM(ptr));
        }

        // On mixed-DPI multi-monitor layouts, GPUI's per-monitor logical spaces (`phys / scale`)
        // can numerically overlap. Prioritize the monitor physically containing the active cursor
        // at index 0 so `positioner::resolve_display_for_panel` deterministically picks it.
        let mut cursor_pt = POINT::default();
        // SAFETY: Read-only cursor position and monitor lookup.
        if unsafe { GetCursorPos(&mut cursor_pt) }.is_ok() {
            // SAFETY: Pure read-only monitor handle lookup for valid cursor coordinates.
            let active_mon = unsafe { MonitorFromPoint(cursor_pt, MONITOR_DEFAULTTONEAREST) };
            if !active_mon.is_invalid() {
                let target_id = format_hmonitor_id(active_mon);
                if let Some(idx) = displays.iter().position(|d| d.id == target_id)
                    && idx != 0
                {
                    displays.swap(0, idx);
                }
            }
        }

        if displays.is_empty() {
            displays.push(DisplayWorkArea {
                id: "primary".into(),
                work_area: Rect::new(0.0, 0.0, 1920.0, 1040.0),
                scale_factor: 1.0,
                is_primary: true,
            });
        }
        displays
    }

    fn caret_or_cursor_anchor(&self) -> (Option<Rect>, Option<Point>) {
        // SAFETY: Read-only Win32 cursor query; converted to logical DIPs using the cursor monitor's DPI.
        let cursor = unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                let scale = scale_factor_for_physical_point(pt);
                Some(physical_point_to_logical(pt.x as f32, pt.y as f32, scale))
            } else {
                None
            }
        };

        // Fastest-first priority order:
        // 1. Win32 `GetGUIThreadInfo` caret (<0.05ms, classic Edit/RichEdit/Notepad with strict non-zero check)
        // 2. MSAA `OBJID_CARET` (<1ms, JetBrains IDEs / Android Studio `studio64`, Java Swing, Chromium/Electron/WeChat)
        // 3. UI Automation `TextPattern2` / `TextPattern` (bounded 25ms timeout for Win11 Notepad, Office, VS Code, Edge)
        let caret = query_gui_thread_caret_rect_physical()
            .or_else(query_msaa_caret_rect_physical)
            .or_else(query_uia_caret_rect_physical)
            .map(|(left, top, right, bottom)| {
                let anchor_pt = POINT {
                    x: left.round() as i32,
                    y: top.round() as i32,
                };
                let scale = scale_factor_for_physical_point(anchor_pt);
                physical_rect_to_logical(left, top, right, bottom, scale)
            });

        (caret, cursor)
    }

    fn apply_launch_at_login(&self, enabled: bool) -> Result<(), String> {
        // SAFETY: Scoped exclusively to HKCU Run key for the current user.
        unsafe {
            let mut hkey = HKEY::default();
            let status = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
                None,
                KEY_SET_VALUE,
                &mut hkey,
            );
            if status != ERROR_SUCCESS {
                return Err(format!("RegOpenKeyExW failed: {:?}", status));
            }
            let result = if enabled {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let mut wide: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().collect();
                wide.push(0);
                let bytes = std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2);
                let res = RegSetValueExW(hkey, w!("Snipark"), None, REG_SZ, Some(bytes));
                if res != ERROR_SUCCESS {
                    Err(format!("RegSetValueExW failed: {:?}", res))
                } else {
                    Ok(())
                }
            } else {
                let _ = RegDeleteValueW(hkey, w!("Snipark"));
                Ok(())
            };
            let _ = RegCloseKey(hkey);
            result
        }
    }
}

pub fn capture_screen_region_rgba(logical_bounds: Rect, scale_factor: f32) -> Option<BackdropRgba> {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let phys_x = (logical_bounds.origin.x * scale).round() as i32;
    let phys_y = (logical_bounds.origin.y * scale).round() as i32;
    let phys_w = ((logical_bounds.size.width * scale).round() as i32).clamp(1, 2560);
    let phys_h = ((logical_bounds.size.height * scale).round() as i32).clamp(1, 2560);

    // SAFETY: Acquires screen DC, allocates a top-down 32bpp DIB section, blits the exact
    // virtual-screen region into it, copies out pixels, and unconditionally releases all GDI handles.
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
                biHeight: -phys_h, // Top-down DIB row order
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(hbitmap) =
            CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return None;
        };

        if hbitmap.is_invalid() || bits_ptr.is_null() {
            if !hbitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(hbitmap.0));
            }
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return None;
        }

        let old_obj = SelectObject(mem_dc, HGDIOBJ(hbitmap.0));
        let blit_ok = BitBlt(
            mem_dc,
            0,
            0,
            phys_w,
            phys_h,
            Some(screen_dc),
            phys_x,
            phys_y,
            SRCCOPY,
        )
        .is_ok();

        let result = if blit_ok {
            let pixel_count = (phys_w as usize) * (phys_h as usize);
            let byte_len = pixel_count * 4;
            let src = std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len);
            let mut rgba = vec![0u8; byte_len];
            for (dst_px, src_px) in rgba
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0.iter())
            {
                dst_px[0] = src_px[2]; // R
                dst_px[1] = src_px[1]; // G
                dst_px[2] = src_px[0]; // B
                dst_px[3] = 255;
            }
            Some(BackdropRgba {
                width: phys_w as u32,
                height: phys_h as u32,
                rgba,
            })
        } else {
            None
        };

        let _ = SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(HGDIOBJ(hbitmap.0));
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        result
    }
}

pub fn capture_monitor_backdrop_rgba(work_area: Rect, scale_factor: f32) -> Option<BackdropRgba> {
    const MAX_MONITOR_CAPTURE_DIM: f32 = 960.0;

    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let phys_x = (work_area.origin.x * scale).round() as i32;
    let phys_y = (work_area.origin.y * scale).round() as i32;
    let phys_w = ((work_area.size.width * scale).round() as i32).clamp(1, 7680);
    let phys_h = ((work_area.size.height * scale).round() as i32).clamp(1, 4320);

    capture_physical_rect_downsampled_rgba(
        phys_x,
        phys_y,
        phys_w,
        phys_h,
        MAX_MONITOR_CAPTURE_DIM,
        0.5,
    )
}

static CAPTURE_GATE: Mutex<()> = Mutex::new(());

pub fn capture_window_backdrop_downsampled(
    window_token: usize,
    max_dim: u32,
) -> Option<BackdropRgba> {
    if window_token == 0 {
        return None;
    }
    let _gate = CAPTURE_GATE.lock().ok()?;
    let hwnd = HWND(window_token as *mut core::ffi::c_void);
    let mut rc = RECT::default();
    // SAFETY: Validates live non-minimized visible HWND before reading its virtual-screen bounds.
    let valid = unsafe {
        IsWindow(Some(hwnd)).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && GetWindowRect(hwnd, &mut rc).is_ok()
    };
    if !valid {
        return None;
    }
    let phys_w = rc.right - rc.left;
    let phys_h = rc.bottom - rc.top;
    if phys_w < 8 || phys_h < 8 {
        return None;
    }
    capture_physical_rect_downsampled_rgba(
        rc.left,
        rc.top,
        phys_w.clamp(1, 7680),
        phys_h.clamp(1, 4320),
        max_dim.clamp(32, 640) as f32,
        1.0,
    )
}

pub fn capture_own_window_region_rgba(
    raw: RawWindowHandle,
    shadow_pad_logical: f32,
    scale_factor: f32,
    capture_excluded: bool,
    local_subrect: Option<Rect>,
) -> Option<BackdropRgba> {
    let RawWindowHandle::Win32(handle) = raw else {
        return None;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };

    let _gate = CAPTURE_GATE.lock().ok()?;
    let mut rc = RECT::default();
    // SAFETY: Validates live non-minimized visible HWND owned by this process before reading bounds.
    let valid = unsafe {
        IsWindow(Some(hwnd)).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && GetWindowRect(hwnd, &mut rc).is_ok()
    };
    if !valid {
        return None;
    }

    let (cap_x, cap_y, cap_w, cap_h) = if let Some(sub) = local_subrect {
        let sx = rc.left + (sub.origin.x * scale).round() as i32;
        let sy = rc.top + (sub.origin.y * scale).round() as i32;
        let sw = (sub.size.width * scale).round() as i32;
        let sh = (sub.size.height * scale).round() as i32;
        (sx, sy, sw, sh)
    } else {
        let pad_px = (shadow_pad_logical.max(0.0) * scale).round() as i32;
        (
            rc.left + pad_px,
            rc.top + pad_px,
            (rc.right - rc.left) - pad_px * 2,
            (rc.bottom - rc.top) - pad_px * 2,
        )
    };
    if cap_w < 8 || cap_h < 8 {
        return None;
    }

    struct RestoreAffinityGuard {
        hwnd: HWND,
        restore: bool,
    }
    impl Drop for RestoreAffinityGuard {
        fn drop(&mut self) {
            if self.restore {
                // SAFETY: Restores display affinity on the valid same-process top-level HWND.
                unsafe {
                    let _ = SetWindowDisplayAffinity(self.hwnd, WDA_EXCLUDEFROMCAPTURE);
                }
            }
        }
    }

    let _restore = if capture_excluded {
        // SAFETY: Briefly switches same-process HWND to WDA_NONE for a single compositor frame
        // so BitBlt captures Snipark's actual rendered UI pixels (not the desktop behind it).
        // The window stays 100% visible on the physical monitor, and RestoreAffinityGuard
        // unconditionally re-applies WDA_EXCLUDEFROMCAPTURE on return.
        let cleared = unsafe { SetWindowDisplayAffinity(hwnd, WDA_NONE).is_ok() };
        if cleared {
            unsafe {
                let _ = DwmFlush();
            }
        }
        RestoreAffinityGuard {
            hwnd,
            restore: cleared,
        }
    } else {
        RestoreAffinityGuard {
            hwnd,
            restore: false,
        }
    };

    capture_physical_rect_downsampled_rgba(
        cap_x,
        cap_y,
        cap_w.clamp(8, 2560),
        cap_h.clamp(8, 2560),
        960.0,
        1.0,
    )
}

fn capture_physical_rect_downsampled_rgba(
    phys_x: i32,
    phys_y: i32,
    phys_w: i32,
    phys_h: i32,
    max_capture_dim: f32,
    max_ratio: f32,
) -> Option<BackdropRgba> {
    let longest = phys_w.max(phys_h) as f32;
    let down_ratio = max_ratio.min(max_capture_dim / longest.max(1.0));
    let dst_w = ((phys_w as f32 * down_ratio).round() as usize).max(1);
    let dst_h = ((phys_h as f32 * down_ratio).round() as usize).max(1);

    // SAFETY: Acquires screen DC, performs a single BitBlt into a top-down 32bpp DIB section,
    // box-downsamples directly out of `bits_ptr` into a compact RGBA buffer, and unconditionally
    // frees every GDI handle before returning.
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
                biHeight: -phys_h, // Top-down DIB row order
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(hbitmap) =
            CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return None;
        };

        if hbitmap.is_invalid() || bits_ptr.is_null() {
            if !hbitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(hbitmap.0));
            }
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return None;
        }

        let old_obj = SelectObject(mem_dc, HGDIOBJ(hbitmap.0));
        let blit_ok = BitBlt(
            mem_dc,
            0,
            0,
            phys_w,
            phys_h,
            Some(screen_dc),
            phys_x,
            phys_y,
            SRCCOPY,
        )
        .is_ok();

        let result = if blit_ok {
            let sw = phys_w as usize;
            let sh = phys_h as usize;
            let src_bytes = sw.checked_mul(sh).and_then(|n| n.checked_mul(4));
            let dst_bytes = dst_w.checked_mul(dst_h).and_then(|n| n.checked_mul(4));
            if let (Some(src_len), Some(dst_len)) = (src_bytes, dst_bytes) {
                let src = std::slice::from_raw_parts(bits_ptr.cast::<u8>(), src_len);
                let mut rgba = vec![0u8; dst_len];
                for dy in 0..dst_h {
                    let sy0 = ((((dy as u64 * 4 + 1) * sh as u64) / (dst_h as u64 * 4)) as usize)
                        .min(sh - 1);
                    let sy1 = ((((dy as u64 * 4 + 3) * sh as u64) / (dst_h as u64 * 4)) as usize)
                        .min(sh - 1);
                    let r0 = sy0 * sw;
                    let r1 = sy1 * sw;
                    let dst_row = dy * dst_w;
                    for dx in 0..dst_w {
                        let sx0 = ((((dx as u64 * 4 + 1) * sw as u64) / (dst_w as u64 * 4))
                            as usize)
                            .min(sw - 1);
                        let sx1 = ((((dx as u64 * 4 + 3) * sw as u64) / (dst_w as u64 * 4))
                            as usize)
                            .min(sw - 1);
                        let i00 = (r0 + sx0) * 4;
                        let i10 = (r0 + sx1) * 4;
                        let i01 = (r1 + sx0) * 4;
                        let i11 = (r1 + sx1) * 4;
                        let out_i = (dst_row + dx) * 4;
                        rgba[out_i] = ((src[i00 + 2] as u16
                            + src[i10 + 2] as u16
                            + src[i01 + 2] as u16
                            + src[i11 + 2] as u16
                            + 2)
                            >> 2) as u8;
                        rgba[out_i + 1] = ((src[i00 + 1] as u16
                            + src[i10 + 1] as u16
                            + src[i01 + 1] as u16
                            + src[i11 + 1] as u16
                            + 2)
                            >> 2) as u8;
                        rgba[out_i + 2] = ((src[i00] as u16
                            + src[i10] as u16
                            + src[i01] as u16
                            + src[i11] as u16
                            + 2)
                            >> 2) as u8;
                        rgba[out_i + 3] = 255;
                    }
                }
                Some(BackdropRgba {
                    width: dst_w as u32,
                    height: dst_h as u32,
                    rgba,
                })
            } else {
                None
            }
        } else {
            None
        };

        let _ = SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(HGDIOBJ(hbitmap.0));
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        result
    }
}

fn read_window_class_name(hwnd: HWND) -> Option<String> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut buf = [0u16; 128];
    // SAFETY: Read-only Win32 window class query into a stack buffer.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return None;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    Some(String::from_utf16_lossy(slice))
}

fn detect_windows_target_input_kind_fast(
    top_hwnd: HWND,
    focus_child_hwnd: Option<HWND>,
    app_name: Option<&str>,
) -> TargetInputKind {
    let win_cls = read_window_class_name(top_hwnd);
    let child_cls = focus_child_hwnd.and_then(read_window_class_name);

    classify_target_input_kind(
        app_name,
        win_cls.as_deref(),
        child_cls.as_deref(),
        None,
        None,
        None,
        false,
        false,
    )
}

fn detect_windows_target_input_kind_uia(
    top_hwnd: HWND,
    focus_child_hwnd: Option<HWND>,
    app_name: Option<&str>,
) -> TargetInputKind {
    let win_cls = read_window_class_name(top_hwnd);
    let child_cls = focus_child_hwnd.and_then(read_window_class_name);

    let fast_check = classify_target_input_kind(
        app_name,
        win_cls.as_deref(),
        child_cls.as_deref(),
        None,
        None,
        None,
        false,
        false,
    );
    if fast_check != TargetInputKind::RichOrUnknown {
        return fast_check;
    }

    // Bounded 35ms UIA inspection of the currently focused control (e.g. Omnibox, searchbox,
    // Explorer address bar, single-line ValuePattern Edit) on the background paste thread.
    // SAFETY: Initializes COM on the worker thread if needed and pairs every successful
    // `CoInitializeEx` with `CoUninitialize`.
    let com_inited = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };

    let mut uia_ctrl_type: Option<i32> = None;
    let mut uia_cls: Option<String> = None;
    let mut uia_aria: Option<String> = None;
    let mut has_value = false;
    let mut has_text = false;

    // SAFETY: Read-only UIA query with tight 35ms COM timeouts.
    if let Ok(automation) = unsafe {
        CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
    } {
        let _ = unsafe { automation.SetConnectionTimeout(35) };
        let _ = unsafe { automation.SetTransactionTimeout(35) };
        if let Ok(focused) = unsafe { automation.GetFocusedElement() } {
            uia_ctrl_type = unsafe { focused.CurrentControlType() }.ok().map(|id| id.0);
            uia_cls = unsafe { focused.CurrentClassName() }
                .ok()
                .map(|b| String::from_utf16_lossy(&b))
                .filter(|s| !s.is_empty());
            uia_aria = unsafe { focused.CurrentAriaRole() }
                .ok()
                .map(|b| String::from_utf16_lossy(&b))
                .filter(|s| !s.is_empty());
            has_value = unsafe { focused.GetCurrentPattern(UIA_ValuePatternId) }.is_ok();
            has_text = unsafe { focused.GetCurrentPattern(UIA_TextPatternId) }.is_ok()
                || unsafe { focused.GetCurrentPattern(UIA_TextPattern2Id) }.is_ok();
        }
    }

    if com_inited {
        // SAFETY: Paired 1:1 with successful `CoInitializeEx` above on the same thread.
        unsafe { CoUninitialize() };
    }

    classify_target_input_kind(
        app_name,
        win_cls.as_deref(),
        child_cls.as_deref(),
        uia_ctrl_type,
        uia_cls.as_deref(),
        uia_aria.as_deref(),
        has_value,
        has_text,
    )
}

fn apply_window_capture_exclusion(hwnd: HWND, exclude: bool) -> bool {
    // SAFETY: `hwnd` is a valid top-level window owned by the current process.
    // `WDA_EXCLUDEFROMCAPTURE` (Windows 10 2004+ / Windows 11) hides the window from screen
    // capture APIs while keeping it 100% visible and flicker-free on the physical display.
    unsafe {
        if exclude {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok()
        } else {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
            false
        }
    }
}

pub fn configure_floating_window(
    raw: RawWindowHandle,
    is_bubble: bool,
    glass: &GlassSettings,
) -> bool {
    let RawWindowHandle::Win32(handle) = raw else {
        return false;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Valid Win32 HWND provided by GPUI; converts to borderless WS_POPUP + tool/topmost
    // window (with WS_EX_NOACTIVATE for preview bubbles so they never steal focus or perturb
    // Z-order) and disables DWM non-client chrome to eliminate any top white border line.
    unsafe {
        let cur_style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let next_win_style =
            (cur_style & !(WS_CAPTION.0 | WS_THICKFRAME.0 | WS_BORDER.0)) | WS_POPUP.0;
        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, next_win_style as usize as isize);

        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let mut next_ex_style = ex_style | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0;
        if is_bubble {
            next_ex_style |= WS_EX_NOACTIVATE.0;
        }
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex_style as usize as isize);

        let ncrp = DWMNCRP_DISABLED;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            (&raw const ncrp).cast(),
            std::mem::size_of_val(&ncrp) as u32,
        );
        let corner_pref = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner_pref).cast(),
            std::mem::size_of_val(&corner_pref) as u32,
        );
        let border_color = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border_color).cast(),
            std::mem::size_of_val(&border_color) as u32,
        );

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

    let want_exclude = glass.engine != GlassEngine::Solid && !glass.allow_screen_capture;
    apply_window_capture_exclusion(hwnd, want_exclude)
}

pub fn prepare_cloaked_floating_window(raw: RawWindowHandle) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Cloaks the HWND from DWM composition while marking it visible so GPUI renders
    // Frame 1 into the transparent DirectComposition swapchain with zero white border flash.
    unsafe {
        let cloak = BOOL(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&raw const cloak).cast(),
            std::mem::size_of_val(&cloak) as u32,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

pub fn reveal_floating_window(raw: RawWindowHandle, activate: bool) -> bool {
    let RawWindowHandle::Win32(handle) = raw else {
        return false;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Uncloaks the already-rendered transparent surface and optionally activates it.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let uncloak = BOOL(0);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&raw const uncloak).cast(),
            std::mem::size_of_val(&uncloak) as u32,
        );
    }
    if activate {
        force_activate_floating_window(raw)
    } else {
        false
    }
}

pub fn configure_settings_window(
    raw: RawWindowHandle,
    is_glass: bool,
    is_dark: bool,
    allow_screen_capture: bool,
) -> bool {
    let RawWindowHandle::Win32(handle) = raw else {
        return false;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Valid Win32 HWND provided by GPUI. Removes native non-client border/caption/shadow
    // while keeping `WS_EX_APPWINDOW` (taskbar visibility, non-topmost) and `WS_SYSMENU |
    // WS_MINIMIZEBOX | WS_MAXIMIZEBOX` so GPUI's transparent DirectComposition swapchain paints
    // smooth antialiased 18px rounded corners + soft outer shadow consistently on Windows 10 & 11
    // in both Liquid Glass and Solid modes with zero DWM Acrylic drag lag.
    unsafe {
        let cur_style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let next_style = (cur_style & !(WS_CAPTION.0 | WS_THICKFRAME.0 | WS_BORDER.0))
            | WS_POPUP.0
            | WS_SYSMENU.0
            | WS_MINIMIZEBOX.0
            | WS_MAXIMIZEBOX.0;
        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, next_style as usize as isize);

        let dark = BOOL(i32::from(is_dark));
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            std::mem::size_of_val(&dark) as u32,
        );
        let ncrp = DWMNCRP_DISABLED;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            (&raw const ncrp).cast(),
            std::mem::size_of_val(&ncrp) as u32,
        );
        let corner_pref = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner_pref).cast(),
            std::mem::size_of_val(&corner_pref) as u32,
        );
        let border_color = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border_color).cast(),
            std::mem::size_of_val(&border_color) as u32,
        );
        let backdrop = DWMSBT_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast(),
            std::mem::size_of_val(&backdrop) as u32,
        );

        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }

    let want_exclude = is_glass && !allow_screen_capture;
    apply_window_capture_exclusion(hwnd, want_exclude)
}

pub fn toggle_window_maximize(raw: RawWindowHandle) -> bool {
    let RawWindowHandle::Win32(handle) = raw else {
        return false;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Standard Win32 maximize/restore toggle on our own Settings window HWND.
    unsafe {
        if IsZoomed(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_NORMAL);
        } else {
            let _ = ShowWindowAsync(hwnd, SW_MAXIMIZE);
        }
    }
    true
}

pub fn force_activate_floating_window(raw: RawWindowHandle) -> bool {
    let RawWindowHandle::Win32(handle) = raw else {
        return false;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Promotes our floating panel to foreground. Detaches `AttachThreadInput` BEFORE
    // calling `SetFocus(hwnd)` so the previous foreground thread's own `hwndFocus` caret record
    // is never wiped when Snipark later restores focus on Esc/dismiss.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
        let _ = SetForegroundWindow(hwnd);

        if GetForegroundWindow() != hwnd {
            let fg = GetForegroundWindow();
            let cur_tid = GetCurrentThreadId();
            let fg_tid = if !fg.0.is_null() {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };
            let attached = fg_tid != 0
                && fg_tid != cur_tid
                && AttachThreadInput(fg_tid, cur_tid, true).as_bool();

            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);

            if attached {
                let _ = AttachThreadInput(fg_tid, cur_tid, false);
            }
        }

        let _ = SetActiveWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        GetForegroundWindow() == hwnd
    }
}

pub fn native_window_token(raw: RawWindowHandle) -> Option<usize> {
    let RawWindowHandle::Win32(handle) = raw else {
        return None;
    };
    Some(handle.hwnd.get() as usize)
}

pub fn is_any_floating_window_foreground(tokens: &[usize]) -> bool {
    // SAFETY: `GetForegroundWindow` is a side-effect-free Win32 query returning the OS HWND
    // currently owning keyboard focus; compared purely by integer identity.
    let fg = unsafe { GetForegroundWindow() };
    let fg_tok = fg.0 as usize;
    fg_tok != 0 && tokens.contains(&fg_tok)
}

pub fn sample_floating_pointer_click(tokens: &[usize], shadow_pad_logical: f32) -> (bool, bool) {
    // SAFETY: Pure read-only Win32 key-state, cursor, and window-rect queries on live HWNDs.
    unsafe {
        let left_down = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
        let right_down = (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0;
        let button_down = left_down || right_down;
        if !button_down {
            return (false, false);
        }

        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return (true, false);
        }

        let mut inside_any = false;
        for &tok in tokens {
            if tok == 0 {
                continue;
            }
            let hwnd = HWND(tok as *mut core::ffi::c_void);
            if !IsWindow(Some(hwnd)).as_bool() {
                continue;
            }
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_err() {
                continue;
            }
            let center = POINT {
                x: (rc.left + rc.right) / 2,
                y: (rc.top + rc.bottom) / 2,
            };
            let scale = scale_factor_for_physical_point(center);
            // Strip transparent drop-shadow apron so clicking even 4px outside the visible card
            // dismisses cleanly instead of being swallowed by the invisible shadow window margin.
            let pad_px = (shadow_pad_logical * scale).round() as i32;
            let left = rc.left + pad_px;
            let top = rc.top + pad_px;
            let right = rc.right - pad_px;
            let bottom = rc.bottom - pad_px;
            if pt.x >= left && pt.x <= right && pt.y >= top && pt.y <= bottom {
                inside_any = true;
                break;
            }
        }
        (true, !inside_any)
    }
}

pub fn position_floating_window(raw: RawWindowHandle, logical_bounds: Rect, scale_factor: f32) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let x = (logical_bounds.origin.x * scale).round() as i32;
    let y = (logical_bounds.origin.y * scale).round() as i32;
    let w = (logical_bounds.size.width * scale).round().max(1.0) as i32;
    let h = (logical_bounds.size.height * scale).round().max(1.0) as i32;

    // SAFETY: Measures exact live non-client border offset (`window_rect - client_rect`) so
    // `SetWindowPos` aligns the client surface pixel-for-pixel with `logical_bounds` without
    // clipping right-edge UI or shifting our captured Liquid Glass backdrop.
    unsafe {
        let mut win_rect = RECT::default();
        let mut cli_rect = RECT::default();
        let mut cli_origin = POINT { x: 0, y: 0 };
        let (left_off, top_off, width_off, height_off) = if GetWindowRect(hwnd, &mut win_rect)
            .is_ok()
            && GetClientRect(hwnd, &mut cli_rect).is_ok()
            && ClientToScreen(hwnd, &mut cli_origin).as_bool()
        {
            let lo = (cli_origin.x - win_rect.left).clamp(0, 32);
            let to = (cli_origin.y - win_rect.top).clamp(0, 32);
            let wo =
                ((win_rect.right - win_rect.left) - (cli_rect.right - cli_rect.left)).clamp(0, 64);
            let ho =
                ((win_rect.bottom - win_rect.top) - (cli_rect.bottom - cli_rect.top)).clamp(0, 64);
            (lo, to, wo, ho)
        } else {
            (0, 0, 0, 0)
        };

        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x - left_off,
            y - top_off,
            w + width_off,
            h + height_off,
            SWP_NOACTIVATE,
        );
    }
}

static LISTENER_THREAD_ID: AtomicU32 = AtomicU32::new(0);

pub fn signal_clipboard_listener_stop() {
    let tid = LISTENER_THREAD_ID.load(Ordering::Acquire);
    if tid != 0 {
        // SAFETY: Posts `WM_QUIT` exclusively to our own background clipboard listener thread.
        let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}

pub fn trim_idle_working_set() {
    // SAFETY: Trims only the current process's idle working-set pages back to the OS standby list.
    unsafe {
        let proc = GetCurrentProcess();
        let _ = SetProcessWorkingSetSizeEx(
            proc,
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS::default(),
        );
        let _ = EmptyWorkingSet(proc);
    }
}

pub fn spawn_clipboard_listener(
    tx: SyncSender<ListenerEvent>,
    stop_flag: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("snipark-win-clipboard".into())
        .spawn(move || {
            run_win32_clipboard_loop(tx, stop_flag, wake);
        })
        .unwrap_or_else(|_| std::thread::spawn(|| {}))
}

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Always paired with a successful OpenClipboard on the same thread.
        let _ = unsafe { CloseClipboard() };
    }
}

/// P01: Exponential backoff for OpenClipboard contention (Win+V / WeChat / RDP), <=100ms total.
fn open_clipboard_with_retry() -> Result<ClipboardGuard, String> {
    let delays_ms = [5u64, 10, 15, 25, 35];
    for attempt in 0..MAX_OPEN_RETRIES {
        // SAFETY: Opening clipboard with no owner HWND is valid on Windows.
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(ClipboardGuard);
        }
        if let Some(&delay) = delays_ms.get(attempt) {
            std::thread::sleep(Duration::from_millis(delay));
        }
    }
    Err("OpenClipboard timed out after retries".into())
}

fn run_win32_clipboard_loop(
    tx: SyncSender<ListenerEvent>,
    stop_flag: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    // SAFETY: Creates a dedicated message-only window (`HWND_MESSAGE`) on this background thread
    // and blocks in `GetMessageW` (0% idle CPU) until `WM_CLIPBOARDUPDATE` or `WM_QUIT`.
    unsafe {
        let tid = GetCurrentThreadId();
        LISTENER_THREAD_ID.store(tid, Ordering::Release);
        if stop_flag.load(Ordering::Relaxed) {
            LISTENER_THREAD_ID.store(0, Ordering::Release);
            return;
        }

        let hinstance = GetModuleHandleW(None).ok().map(|h| h.into());
        let class_name = w!("SniparkClipboardListenerClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(listener_wnd_proc),
            hInstance: hinstance.unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("SniparkClipboardListener"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            hinstance,
            None,
        ) else {
            LISTENER_THREAD_ID.store(0, Ordering::Release);
            return;
        };

        if AddClipboardFormatListener(hwnd).is_err() {
            let _ = DestroyWindow(hwnd);
            LISTENER_THREAD_ID.store(0, Ordering::Release);
            return;
        }

        let mut last_seq = GetClipboardSequenceNumber();
        let mut msg = MSG::default();
        while !stop_flag.load(Ordering::Relaxed) {
            let res = GetMessageW(&mut msg, None, 0, 0);
            if res.0 <= 0 || stop_flag.load(Ordering::Relaxed) {
                break;
            }
            if msg.message == WM_CLIPBOARDUPDATE {
                let seq = GetClipboardSequenceNumber();
                if seq != last_seq {
                    last_seq = seq;
                    match read_clipboard_snapshot(seq) {
                        Ok(Some(snap)) => {
                            if tx.try_send(ListenerEvent::Snapshot(snap)).is_ok() {
                                wake();
                            }
                        }
                        Ok(None) => {}
                        Err(_) => {
                            if tx.try_send(ListenerEvent::ReadFailed).is_ok() {
                                wake();
                            }
                        }
                    }
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = DestroyWindow(hwnd);
        LISTENER_THREAD_ID.store(0, Ordering::Release);
    }
}

unsafe extern "system" fn listener_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Delegates unhandled messages cleanly to DefWindowProcW.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// P01 & P02: Format-priority whitelist read preventing delayed-rendering freezes, plus
/// elevated-compatible source resolution (`PROCESS_QUERY_LIMITED_INFORMATION`).
fn read_clipboard_snapshot(seq_before: u32) -> Result<Option<ClipboardSnapshot>, String> {
    let (source_app, source_method, source_confidence) = detect_source_app();
    let _guard = open_clipboard_with_retry()?;

    // SAFETY: Clipboard is held exclusively by `_guard` on the current thread.
    unsafe {
        let fmt_exclude =
            RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        let fmt_can_include = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        let is_sensitive = (fmt_exclude != 0 && IsClipboardFormatAvailable(fmt_exclude).is_ok())
            || (fmt_can_include != 0 && read_dword_format(fmt_can_include) == Some(0));

        let mut reps = Vec::new();

        // Priority 1: CF_HDROP (file list)
        if IsClipboardFormatAvailable(u32::from(CF_HDROP.0)).is_ok()
            && let Some(files) = read_hdrop_files()
            && !files.is_empty()
        {
            reps.push(Representation::file_list(files));
        }

        // Priority 2: Single lossless image (PNG preferred over CF_DIB to avoid double-render)
        if reps.is_empty() {
            let fmt_png = RegisterClipboardFormatW(w!("PNG"));
            if fmt_png != 0
                && IsClipboardFormatAvailable(fmt_png).is_ok()
                && let Some(bytes) = read_global_bytes(fmt_png)
            {
                let (w, h) = png_header_dimensions(&bytes).unwrap_or((0, 0));
                reps.push(Representation::image_bytes(bytes, w, h, "image/png"));
            } else if IsClipboardFormatAvailable(u32::from(CF_DIB.0)).is_ok()
                && let Some(dib_bytes) = read_global_bytes(u32::from(CF_DIB.0))
                && let Some((png, w, h)) = dib_to_png(&dib_bytes)
            {
                reps.push(Representation::image_bytes(png, w, h, "image/png"));
            }
        }

        // Priority 3: Unicode text + optional HTML / RTF
        if reps.is_empty()
            && IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).is_ok()
            && let Some(text) = read_unicode_text()
        {
            reps.push(Representation::plain_text(text));

            let fmt_html = RegisterClipboardFormatW(w!("HTML Format"));
            if fmt_html != 0
                && IsClipboardFormatAvailable(fmt_html).is_ok()
                && let Some(raw_html) = read_global_bytes(fmt_html)
            {
                let trimmed = raw_html
                    .iter()
                    .position(|&b| b == 0)
                    .map_or(raw_html.as_slice(), |end| &raw_html[..end]);
                if let Ok(html_str) = std::str::from_utf8(trimmed)
                    && !html_str.is_empty()
                {
                    reps.push(Representation::html(html_str.to_string()));
                }
            }

            let fmt_rtf = RegisterClipboardFormatW(w!("Rich Text Format"));
            if fmt_rtf != 0
                && IsClipboardFormatAvailable(fmt_rtf).is_ok()
                && let Some(raw_rtf) = read_global_bytes(fmt_rtf)
            {
                let trimmed = raw_rtf
                    .iter()
                    .position(|&b| b == 0)
                    .map_or(raw_rtf.as_slice(), |end| &raw_rtf[..end]);
                if let Ok(rtf_str) = std::str::from_utf8(trimmed)
                    && !rtf_str.is_empty()
                {
                    reps.push(Representation::rtf(rtf_str.to_string()));
                }
            }
        }

        // Discard torn read if clipboard sequence changed mid-read (04-architecture.md)
        if GetClipboardSequenceNumber() != seq_before {
            return Ok(None);
        }

        if reps.is_empty() {
            return Ok(None);
        }

        Ok(Some(ClipboardSnapshot {
            representations: reps,
            captured_at: Utc::now(),
            source_app,
            source_method,
            source_confidence,
            is_sensitive,
            operation_token: None,
            sequence_number: Some(u64::from(seq_before)),
        }))
    }
}

fn detect_source_app() -> (Option<SourceApp>, SourceMethod, SourceConfidence) {
    // SAFETY: Queries clipboard owner window and falls back to foreground window.
    unsafe {
        if let Ok(owner) = GetClipboardOwner()
            && !owner.0.is_null()
        {
            let mut pid = 0u32;
            GetWindowThreadProcessId(owner, Some(&mut pid));
            if pid != 0
                && let Some(app) = query_process_app(pid)
            {
                return (
                    Some(app),
                    SourceMethod::ClipboardOwner,
                    SourceConfidence::Exact,
                );
            }
        }

        let fg = GetForegroundWindow();
        if !fg.0.is_null() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            if pid != 0
                && let Some(app) = query_process_app(pid)
            {
                return (
                    Some(app),
                    SourceMethod::ForegroundWindow,
                    SourceConfidence::Inferred,
                );
            }
        }
    }
    (None, SourceMethod::Unknown, SourceConfidence::Unknown)
}

/// P02: Uses `PROCESS_QUERY_LIMITED_INFORMATION` so elevated/Admin terminals are still identified.
unsafe fn query_process_app(pid: u32) -> Option<SourceApp> {
    // SAFETY: Opens process with minimal read-only query rights and closes handle immediately.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    let _ = unsafe { CloseHandle(handle) };
    ok.ok()?;

    let full_path = OsString::from_wide(&buf[..len as usize])
        .to_string_lossy()
        .to_string();
    let file_name = Path::new(&full_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown")
        .to_string();
    Some(SourceApp {
        app_key: full_path.to_lowercase(),
        display_name: file_name,
        icon_key: Some(full_path),
    })
}

unsafe fn read_unicode_text() -> Option<String> {
    let bytes = unsafe { read_global_bytes(u32::from(CF_UNICODETEXT.0)) }?;
    if bytes.len() < 2 {
        return None;
    }
    let u16_slice: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&w| w != 0)
        .collect();
    Some(String::from_utf16_lossy(&u16_slice))
}

unsafe fn read_dword_format(fmt: u32) -> Option<u32> {
    let bytes = unsafe { read_global_bytes(fmt) }?;
    if bytes.len() >= 4 {
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    } else {
        None
    }
}

unsafe fn read_global_bytes(fmt: u32) -> Option<Vec<u8>> {
    let handle = unsafe { GetClipboardData(fmt) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 || size > MAX_SINGLE_READ_BYTES {
        return None;
    }
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` is locked for `size` bytes until `GlobalUnlock` immediately below.
    let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) };
    let out = slice.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(out)
}

unsafe fn read_hdrop_files() -> Option<Vec<FileRef>> {
    let handle = unsafe { GetClipboardData(u32::from(CF_HDROP.0)) }.ok()?;
    let hdrop = HDROP(handle.0);
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut files = Vec::new();
    for i in 0..count.min(256) {
        let len = unsafe { DragQueryFileW(hdrop, i, None) };
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let written = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
        let path = String::from_utf16_lossy(&buf[..written as usize]);
        let name = Path::new(&path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&path)
            .to_string();
        files.push(FileRef { path, name });
    }
    Some(files)
}

unsafe fn alloc_global_bytes(bytes: &[u8]) -> Result<HGLOBAL, String> {
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }
        .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
    let ptr = unsafe { GlobalLock(hmem) };
    if ptr.is_null() {
        return Err("GlobalLock returned null".into());
    }
    // SAFETY: `hmem` was allocated with `bytes.len()` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(hmem);
    }
    Ok(hmem)
}

fn png_header_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 24 || bytes[..8] != PNG_SIG {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if w > 0 && h > 0 { Some((w, h)) } else { None }
}

fn dib_to_png(dib: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    let file_size = 14u32.checked_add(dib.len() as u32)?;
    let pixel_offset = 14u32.checked_add(header_size)?;
    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);

    let decoded = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp).ok()?;
    let (w, h) = (decoded.width(), decoded.height());
    let mut png = Vec::new();
    decoded
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some((png, w, h))
}

fn wrap_cf_html(html: &str) -> String {
    if html.starts_with("Version:") && html.contains("StartHTML:") {
        let mut s = html.to_string();
        if !s.ends_with('\0') {
            s.push('\0');
        }
        return s;
    }
    let prefix = "Version:0.9\r\nStartHTML:0000000105\r\nEndHTML:{END:010}\r\nStartFragment:0000000141\r\nEndFragment:{EFG:010}\r\n<html><body>\r\n<!--StartFragment-->";
    let suffix = "<!--EndFragment-->\r\n</body></html>\0";
    let end_frag = 141 + html.len();
    let end_html = end_frag + suffix.len() - 1;
    let header = prefix
        .replace("{END:010}", &format!("{end_html:010}"))
        .replace("{EFG:010}", &format!("{end_frag:010}"));
    format!("{header}{html}{suffix}")
}

fn key_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                ..Default::default()
            },
        },
    }
}

fn format_hmonitor_id(hmonitor: HMONITOR) -> String {
    format!("hmonitor:{}", hmonitor.0 as usize as u64)
}

fn scale_factor_for_monitor(hmonitor: HMONITOR) -> f32 {
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    // SAFETY: Read-only per-monitor effective DPI query.
    let ok = unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    if ok.is_ok() && dpi_x > 0 {
        dpi_x as f32 / USER_DEFAULT_SCREEN_DPI as f32
    } else {
        1.0
    }
}

fn scale_factor_for_physical_point(pt: POINT) -> f32 {
    // SAFETY: Pure read-only monitor handle lookup for valid physical screen coordinates.
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_invalid() {
        1.0
    } else {
        scale_factor_for_monitor(hmon)
    }
}

struct SafeArrayGuard(*mut SAFEARRAY);

impl Drop for SafeArrayGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned SAFEARRAY returned by UIA `GetBoundingRectangles`.
            let _ = unsafe { SafeArrayDestroy(self.0) };
        }
    }
}

fn read_first_rect_from_safearray(psa: *mut SAFEARRAY) -> Option<(f32, f32, f32, f32)> {
    if psa.is_null() {
        return None;
    }
    let _guard = SafeArrayGuard(psa);
    // SAFETY: `psa` is a valid non-null SAFEARRAY owned by `_guard` until drop.
    let lbound = unsafe { SafeArrayGetLBound(psa, 1) }.ok()?;
    // SAFETY: `psa` is a valid non-null SAFEARRAY owned by `_guard` until drop.
    let ubound = unsafe { SafeArrayGetUBound(psa, 1) }.ok()?;
    let count = ubound.checked_sub(lbound)?.checked_add(1)?;
    if count < 4 || count % 4 != 0 {
        return None;
    }

    let mut data_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: Locks `psa`'s contiguous `f64` buffer until paired `SafeArrayUnaccessData` below.
    unsafe { SafeArrayAccessData(psa, &mut data_ptr) }.ok()?;
    let rect = if !data_ptr.is_null() {
        // SAFETY: `count >= 4` elements of `f64` (`[left, top, width, height]`) are locked.
        let slice = unsafe { std::slice::from_raw_parts(data_ptr.cast::<f64>(), count as usize) };
        let (left, top, width, height) = (slice[0], slice[1], slice[2], slice[3]);
        if left.is_finite()
            && top.is_finite()
            && width.is_finite()
            && height.is_finite()
            && width >= 0.0
            && height >= 0.0
            && (width >= 1.0 || height >= 1.0)
        {
            Some((
                left as f32,
                top as f32,
                (left + width.max(2.0)) as f32,
                (top + height.max(16.0)) as f32,
            ))
        } else {
            None
        }
    } else {
        None
    };
    // SAFETY: Always paired with the successful `SafeArrayAccessData` call above.
    let _ = unsafe { SafeArrayUnaccessData(psa) };
    rect
}

fn extract_uia_range_rect_physical(range: &IUIAutomationTextRange) -> Option<(f32, f32, f32, f32)> {
    // SAFETY: `range` is a valid COM `IUIAutomationTextRange` interface pointer.
    if let Ok(psa) = unsafe { range.GetBoundingRectangles() }
        && let Some(rect) = read_first_rect_from_safearray(psa)
    {
        return Some(rect);
    }

    // Collapsed caret ranges at end-of-line often return an empty rect array until expanded
    // to the enclosing character unit.
    // SAFETY: `range` is a valid COM `IUIAutomationTextRange` interface pointer.
    let cloned = unsafe { range.Clone() }.ok()?;
    // SAFETY: `cloned` is an owned COM `IUIAutomationTextRange`.
    let _ = unsafe { cloned.ExpandToEnclosingUnit(TextUnit_Character) };
    // SAFETY: `cloned` is an owned COM `IUIAutomationTextRange`.
    let psa = unsafe { cloned.GetBoundingRectangles() }.ok()?;
    read_first_rect_from_safearray(psa)
}

fn is_rect_plausible_in_window(fg: HWND, left: f32, top: f32, width: f32, height: f32) -> bool {
    if !left.is_finite() || !top.is_finite() || !width.is_finite() || !height.is_finite() {
        return false;
    }
    if height < 6.0 && width < 2.0 {
        return false;
    }
    let mut fg_rect = RECT::default();
    // SAFETY: Read-only bounding rect query for foreground window validation.
    if unsafe { GetWindowRect(fg, &mut fg_rect) }.is_ok() {
        let pad = 32.0;
        let in_x = left >= (fg_rect.left as f32 - pad) && left <= (fg_rect.right as f32 + pad);
        let in_y = top >= (fg_rect.top as f32 - pad) && top <= (fg_rect.bottom as f32 + pad);
        return in_x && in_y;
    }
    true
}

/// Queries the focused text caret via MSAA `OBJID_CARET` (`AccessibleObjectFromWindow` +
/// `IAccessible::accLocation`). This reliably reports the live caret in JetBrains IDEs
/// (Android Studio `studio64`, IntelliJ IDEA), Java Swing, Chromium/Electron, WeChat, and Win32.
fn query_msaa_caret_rect_physical() -> Option<(f32, f32, f32, f32)> {
    // SAFETY: Read-only MSAA query against the foreground/focused window; `IAccessible` owns
    // and releases the returned COM pointer automatically on drop.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let tid = GetWindowThreadProcessId(fg, None);
        let mut candidates = [HWND::default(); 2];
        let mut count = 0usize;
        if tid != 0 {
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if GetGUIThreadInfo(tid, &mut info).is_ok() && !info.hwndFocus.0.is_null() {
                candidates[count] = info.hwndFocus;
                count += 1;
            }
        }
        if count == 0 || candidates[0] != fg {
            candidates[count] = fg;
            count += 1;
        }

        let child_self = VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_I4,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 {
                        lVal: CHILDID_SELF as i32,
                    },
                }),
            },
        };

        for &hwnd in &candidates[..count] {
            let mut raw_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            if AccessibleObjectFromWindow(
                hwnd,
                OBJID_CARET.0 as u32,
                &IAccessible::IID,
                &mut raw_ptr,
            )
            .is_err()
                || raw_ptr.is_null()
            {
                continue;
            }
            let accessible = IAccessible::from_raw(raw_ptr);
            let (mut x, mut y, mut w, mut h) = (0i32, 0i32, 0i32, 0i32);
            if accessible
                .accLocation(&mut x, &mut y, &mut w, &mut h, &child_self)
                .is_ok()
                && (w > 0 || h > 0)
                && is_rect_plausible_in_window(fg, x as f32, y as f32, w as f32, h as f32)
            {
                let right = (x + w.max(2)) as f32;
                let bottom = (y + h.max(16)) as f32;
                return Some((x as f32, y as f32, right, bottom));
            }
        }
        None
    }
}

/// Queries the focused text caret via Windows UI Automation (`TextPattern2::GetCaretRange`,
/// falling back to `TextPattern::GetSelection`) with a strict 25ms timeout so hung foreground
/// apps never stall the UI thread.
fn query_uia_caret_rect_physical() -> Option<(f32, f32, f32, f32)> {
    // SAFETY: GPUI initializes OLE/COM on the main UI thread; if called on an uninitialized
    // thread `CoCreateInstance` simply returns `CO_E_NOTINITIALIZED` and falls back cleanly.
    let automation: IUIAutomation2 =
        unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }.ok()?;
    // SAFETY: Bound COM cross-process timeouts to 25ms.
    let _ = unsafe { automation.SetConnectionTimeout(25) };
    // SAFETY: Bound COM cross-process timeouts to 25ms.
    let _ = unsafe { automation.SetTransactionTimeout(25) };

    // SAFETY: Read-only UIA query of the currently focused UI element.
    let focused = unsafe { automation.GetFocusedElement() }.ok()?;
    // SAFETY: Read-only foreground window handle used to reject bogus off-window rects.
    let fg = unsafe { GetForegroundWindow() };

    // SAFETY: Query optional `IUIAutomationTextPattern2` on the focused element.
    if let Ok(pattern2) =
        unsafe { focused.GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id) }
    {
        let mut is_active = BOOL(0);
        // SAFETY: `is_active` is a valid out-pointer on the stack.
        if let Ok(range) = unsafe { pattern2.GetCaretRange(&mut is_active) }
            && let Some(rect) = extract_uia_range_rect_physical(&range)
            && (is_active.as_bool()
                || fg.0.is_null()
                || is_rect_plausible_in_window(
                    fg,
                    rect.0,
                    rect.1,
                    rect.2 - rect.0,
                    rect.3 - rect.1,
                ))
        {
            return Some(rect);
        }
    }

    // SAFETY: Query optional `IUIAutomationTextPattern` selection on the focused element.
    if let Ok(pattern) =
        unsafe { focused.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
        && let Ok(selection) = unsafe { pattern.GetSelection() }
        && unsafe { selection.Length() }.unwrap_or(0) > 0
        && let Ok(range) = unsafe { selection.GetElement(0) }
    {
        return extract_uia_range_rect_physical(&range);
    }

    None
}

/// Fallback Win32 `GetGUIThreadInfo` caret query with strict non-zero `rcCaret` validation so
/// Chrome/Electron/VS Code/WeChat bogus `(0,0,0,0)` caret rects never pin the panel to window (0,0).
fn query_gui_thread_caret_rect_physical() -> Option<(f32, f32, f32, f32)> {
    // SAFETY: Read-only foreground window and GUI thread caret query.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let tid = GetWindowThreadProcessId(fg, None);
        if tid == 0 {
            return None;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(tid, &mut info).is_err() || info.hwndCaret.0.is_null() {
            return None;
        }
        let rc = info.rcCaret;
        let is_all_zero = rc.left == 0 && rc.top == 0 && rc.right == 0 && rc.bottom == 0;
        let has_extent = rc.right > rc.left || rc.bottom > rc.top;
        if is_all_zero || !has_extent {
            return None;
        }

        let mut tl = POINT {
            x: rc.left,
            y: rc.top,
        };
        let mut br = POINT {
            x: rc.right,
            y: rc.bottom,
        };
        if ClientToScreen(info.hwndCaret, &mut tl).as_bool()
            && ClientToScreen(info.hwndCaret, &mut br).as_bool()
        {
            let right = br.x.max(tl.x + 2) as f32;
            let bottom = br.y.max(tl.y + 16) as f32;
            Some((tl.x as f32, tl.y as f32, right, bottom))
        } else {
            None
        }
    }
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprc: *mut RECT,
    lparam: LPARAM,
) -> windows::core::BOOL {
    // SAFETY: `lparam` points to the caller's stack-owned `Vec<DisplayWorkArea>`.
    let displays = unsafe { &mut *(lparam.0 as *mut Vec<DisplayWorkArea>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info.cbSize` is initialized and `hmonitor` is provided by `EnumDisplayMonitors`.
    if unsafe { GetMonitorInfoW(hmonitor, &mut info) }.as_bool() {
        let rc = info.rcWork;
        let is_primary = (info.dwFlags & 1) != 0;
        let scale_factor = scale_factor_for_monitor(hmonitor);
        displays.push(DisplayWorkArea {
            id: format_hmonitor_id(hmonitor),
            work_area: physical_rect_to_logical(
                rc.left as f32,
                rc.top as f32,
                rc.right as f32,
                rc.bottom as f32,
                scale_factor,
            ),
            scale_factor,
            is_primary,
        });
    }
    true.into()
}
