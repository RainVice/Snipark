use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::time::Duration;

use chrono::Utc;
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardOwner, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    VK_CONTROL, VK_V,
};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GUITHREADINFO, GWL_EXSTYLE,
    GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongPtrW,
    GetWindowThreadProcessId, HWND_MESSAGE, HWND_TOPMOST, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLIPBOARDUPDATE, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::{PWSTR, w};

use snipark_application::{
    ClipboardWritePayload, ClipboardWriteReceipt, PasteResult, PlatformClipboardBridge,
    TargetWindowContext,
};
use snipark_domain::{
    ClipboardSnapshot, DisplayWorkArea, FileRef, Point, Rect, Representation, SourceApp,
    SourceConfidence, SourceMethod,
};

use crate::ListenerEvent;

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

            if !plain_only && let Some(png) = &payload.image_png {
                let fmt_png = RegisterClipboardFormatW(w!("PNG"));
                if fmt_png != 0 {
                    let hmem = alloc_global_bytes(png)?;
                    let _ = SetClipboardData(fmt_png, Some(HANDLE(hmem.0)));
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

        // SAFETY: Standard Win32 foreground restoration and target validation.
        unsafe {
            let _ = SetForegroundWindow(target_hwnd);
            std::thread::sleep(Duration::from_millis(35));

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

    fn capture_target_context(&self) -> Option<TargetWindowContext> {
        // SAFETY: Read-only query of foreground window and its owning process metadata.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == std::process::id() {
                return None;
            }
            let app_name = query_process_app(pid).map(|a| a.display_name);
            Some(TargetWindowContext {
                window_token: hwnd.0 as usize as u64,
                process_id: pid,
                app_name,
            })
        }
    }

    fn current_displays(&self) -> Vec<DisplayWorkArea> {
        let mut displays: Vec<DisplayWorkArea> = Vec::new();
        // SAFETY: `displays` outlives the synchronous EnumDisplayMonitors callback.
        unsafe {
            let ptr = (&mut displays as *mut Vec<DisplayWorkArea>) as isize;
            let _ = EnumDisplayMonitors(None, None, Some(monitor_enum_proc), LPARAM(ptr));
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
        // SAFETY: Standard read-only Win32 GUI thread & cursor queries.
        unsafe {
            let cursor = {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() {
                    Some(Point {
                        x: pt.x as f32,
                        y: pt.y as f32,
                    })
                } else {
                    None
                }
            };

            let fg = GetForegroundWindow();
            let caret = if !fg.0.is_null() {
                let tid = GetWindowThreadProcessId(fg, None);
                let mut info = GUITHREADINFO {
                    cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                if GetGUIThreadInfo(tid, &mut info).is_ok() && !info.hwndCaret.0.is_null() {
                    let mut tl = POINT {
                        x: info.rcCaret.left,
                        y: info.rcCaret.top,
                    };
                    let mut br = POINT {
                        x: info.rcCaret.right,
                        y: info.rcCaret.bottom,
                    };
                    if ClientToScreen(info.hwndCaret, &mut tl).as_bool()
                        && ClientToScreen(info.hwndCaret, &mut br).as_bool()
                    {
                        let w = (br.x - tl.x).max(2) as f32;
                        let h = (br.y - tl.y).max(16) as f32;
                        Some(Rect::new(tl.x as f32, tl.y as f32, w, h))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            (caret, cursor)
        }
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

pub fn configure_floating_window(raw: RawWindowHandle, _is_bubble: bool) {
    let RawWindowHandle::Win32(handle) = raw else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: Valid Win32 HWND provided by GPUI; sets tool-window + topmost style without stealing focus.
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next_style = ex_style | (WS_EX_TOOLWINDOW.0 as isize) | (WS_EX_TOPMOST.0 as isize);
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_style);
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

pub fn spawn_clipboard_listener(
    tx: SyncSender<ListenerEvent>,
    stop_flag: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("snipark-win-clipboard".into())
        .spawn(move || {
            run_win32_clipboard_loop(tx, stop_flag);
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

fn run_win32_clipboard_loop(tx: SyncSender<ListenerEvent>, stop_flag: Arc<AtomicBool>) {
    // SAFETY: Creates a dedicated message-only window (`HWND_MESSAGE`) on this background thread
    // to receive `WM_CLIPBOARDUPDATE` without interfering with GPUI's UI thread.
    unsafe {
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
            return;
        };

        if AddClipboardFormatListener(hwnd).is_err() {
            let _ = DestroyWindow(hwnd);
            return;
        }

        let mut last_seq = GetClipboardSequenceNumber();
        let mut msg = MSG::default();
        while !stop_flag.load(Ordering::Relaxed) {
            while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_CLIPBOARDUPDATE {
                    let seq = GetClipboardSequenceNumber();
                    if seq != last_seq {
                        last_seq = seq;
                        match read_clipboard_snapshot(seq) {
                            Ok(Some(snap)) => {
                                let _ = tx.try_send(ListenerEvent::Snapshot(snap));
                            }
                            Ok(None) => {}
                            Err(_) => {
                                let _ = tx.try_send(ListenerEvent::ReadFailed);
                            }
                        }
                    }
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = DestroyWindow(hwnd);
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
                reps.push(Representation::image_bytes(bytes, 0, 0, "image/png"));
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
                && let Ok(html_str) = String::from_utf8(raw_html)
            {
                reps.push(Representation::html(html_str));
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
    let prefix = "Version:0.9\r\nStartHTML:0000000105\r\nEndHTML:{END:010}\r\nStartFragment:0000000141\r\nEndFragment:{EFG:010}\r\n<html><body>\r\n<!--StartFragment-->";
    let suffix = "<!--EndFragment-->\r\n</body></html>";
    let end_frag = 141 + html.len();
    let end_html = end_frag + suffix.len();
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
    if unsafe { GetMonitorInfoW(hmonitor, &mut info) }.as_bool() {
        let rc = info.rcWork;
        let is_primary = (info.dwFlags & 1) != 0;
        displays.push(DisplayWorkArea {
            id: format!("mon-{}", displays.len()),
            work_area: Rect::new(
                rc.left as f32,
                rc.top as f32,
                (rc.right - rc.left) as f32,
                (rc.bottom - rc.top) as f32,
            ),
            scale_factor: 1.0,
            is_primary,
        });
    }
    true.into()
}
