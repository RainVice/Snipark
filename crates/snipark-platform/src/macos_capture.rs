use std::collections::VecDeque;
use std::ffi::{CStr, c_void};
use std::os::raw::c_char;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSSavePanel,
    NSScreen, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowSharingType,
};
use objc2_core_graphics::{
    CGDirectDisplayID, CGEvent, CGEventTapLocation, CGImage, CGPreflightScreenCaptureAccess,
    CGRequestScreenCaptureAccess, CGScrollEventUnit, CGWindowListOption, kCGNullWindowID,
};
use objc2_foundation::{NSData, NSPoint, NSString, NSURL};
use raw_window_handle::RawWindowHandle;
use snipark_capture::{
    CaptureError, DisplaySnapshot, PermissionState, PinClipboardContent, PixelBuffer, PixelRect,
    SaveFileDialogPort, ScreenCapturePort, ScrollDirection, WindowSnapRect,
};
use snipark_domain::{CaptureSaveFormat, Point, Rect};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FfiCgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FfiCgSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FfiCgRect {
    origin: FfiCgPoint,
    size: FfiCgSize,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout_in_seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXValueGetValue(value: *const c_void, value_type: i32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGDisplayBounds(display: CGDirectDisplayID) -> FfiCgRect;
    fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
    fn CGDisplayCreateImage(display_id: CGDirectDisplayID) -> *const CGImage;
    fn CGDisplayCreateImageForRect(
        display_id: CGDirectDisplayID,
        rect: FfiCgRect,
    ) -> *const CGImage;
    fn CGImageGetDataProvider(image: *const CGImage) -> *const c_void;
    fn CGDataProviderCopyData(provider: *const c_void) -> *const c_void;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const c_void;
    fn CGWarpMouseCursorPosition(new_cursor_position: FfiCgPoint) -> i32;
}

const K_AX_ERROR_SUCCESS: i32 = 0;
const K_AX_VALUE_CGPOINT_TYPE: i32 = 1;
const K_AX_VALUE_CGSIZE_TYPE: i32 = 2;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

struct CfOwned(*const c_void);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Exclusively owns a retained non-null CoreFoundation object.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_str(cstr: &CStr) -> Option<CfOwned> {
    // SAFETY: `cstr` is a valid NUL-terminated UTF-8 static literal.
    let ptr = unsafe {
        CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8)
    };
    (!ptr.is_null()).then_some(CfOwned(ptr))
}

pub struct PlatformScreenCapture;

impl ScreenCapturePort for PlatformScreenCapture {
    fn permission_state(&self) -> PermissionState {
        if CGPreflightScreenCaptureAccess() {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        }
    }

    fn open_permission_settings(&self) {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
            .spawn();
    }

    fn capture_all_displays(
        &self,
        _exclude_window_tokens: &[usize],
    ) -> Result<Vec<DisplaySnapshot>, CaptureError> {
        if !CGPreflightScreenCaptureAccess() {
            let granted = CGRequestScreenCaptureAccess();
            if !granted {
                return Err(CaptureError::PermissionDenied);
            }
        }

        let Some(mtm) = MainThreadMarker::new() else {
            return Err(CaptureError::Internal(
                "macOS display capture must start on the main thread".into(),
            ));
        };
        let screens = NSScreen::screens(mtm);
        if screens.is_empty() {
            return Err(CaptureError::Internal("no NSScreen instances found".into()));
        }
        let primary_height = screens
            .firstObject()
            .map(|s| s.frame().size.height)
            .unwrap_or(900.0);

        let mut snapshots = Vec::with_capacity(screens.len());
        for (idx, screen) in screens.iter().enumerate() {
            let frame = screen.frame();
            let top_y = primary_height - (frame.origin.y + frame.size.height);
            let logical_bounds = Rect::new(
                frame.origin.x as f32,
                top_y as f32,
                frame.size.width as f32,
                frame.size.height as f32,
            );
            let raw_scale = screen.backingScaleFactor() as f32;
            let scale = if raw_scale.is_finite() && raw_scale > 0.0 {
                raw_scale
            } else {
                1.0
            };
            let desc = screen.deviceDescription();
            let key = NSString::from_str("NSScreenNumber");
            // SAFETY: Reads the CGDirectDisplayID NSNumber associated with this NSScreen.
            let display_id: CGDirectDisplayID = unsafe {
                let ptr: *mut objc2::runtime::AnyObject =
                    objc2::msg_send![&*desc, objectForKey: &*key];
                if ptr.is_null() {
                    0
                } else {
                    objc2::msg_send![ptr, unsignedIntValue]
                }
            };
            if display_id == 0 {
                continue;
            }
            // SAFETY: Caller owns the returned CGImage and releases it via `CfOwned`.
            let raw_img = unsafe { CGDisplayCreateImage(display_id) };
            if raw_img.is_null() {
                return Err(CaptureError::PermissionDenied);
            }
            let _img_guard = CfOwned(raw_img.cast());
            let image = cg_image_to_pixel_buffer(raw_img)?;
            let physical_bounds = PixelRect::new(
                (logical_bounds.origin.x * scale).round() as i32,
                (logical_bounds.origin.y * scale).round() as i32,
                image.width,
                image.height,
            );
            snapshots.push(DisplaySnapshot {
                id: format!("cgdisplay:{display_id}"),
                logical_bounds,
                physical_bounds,
                scale_factor: scale,
                is_primary: idx == 0,
                image,
            });
        }

        if snapshots.is_empty() {
            return Err(CaptureError::Internal("failed to capture displays".into()));
        }
        Ok(snapshots)
    }

    fn capture_screen_pixel_rect(&self, rect: PixelRect) -> Result<PixelBuffer, CaptureError> {
        // SAFETY: Standard CoreGraphics display rect capture; CGImage freed via `CfOwned`.
        unsafe {
            let display_id = CGMainDisplayID();
            let db = CGDisplayBounds(display_id);
            let px_w = CGDisplayPixelsWide(display_id).max(1) as f64;
            let scale = (px_w / db.size.width.max(1.0)).max(1.0);
            let cg_rect = FfiCgRect {
                origin: FfiCgPoint {
                    x: rect.x as f64 / scale,
                    y: rect.y as f64 / scale,
                },
                size: FfiCgSize {
                    width: rect.width as f64 / scale,
                    height: rect.height as f64 / scale,
                },
            };
            let raw_img = CGDisplayCreateImageForRect(display_id, cg_rect);
            if raw_img.is_null() {
                return Err(CaptureError::PermissionDenied);
            }
            let _img_guard = CfOwned(raw_img.cast());
            cg_image_to_pixel_buffer(raw_img)
        }
    }

    fn list_visible_windows(&self, exclude_pid: u32) -> Vec<WindowSnapRect> {
        let opts =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        // SAFETY: Caller owns the returned CFArray and releases it via `CfOwned`.
        let list = unsafe { CGWindowListCopyWindowInfo(opts.bits(), kCGNullWindowID) };
        if list.is_null() {
            return Vec::new();
        }
        let _list_guard = CfOwned(list);

        let mut windows = Vec::new();
        let mut ax_seeds: Vec<(i32, u64, i32, Rect)> = Vec::new();
        // SAFETY: Iterates NSDictionary entries returned by `CGWindowListCopyWindowInfo`.
        unsafe {
            let count = CFArrayGetCount(list);
            let mut z_order = 0i32;
            for i in 0..count {
                let raw_dict = CFArrayGetValueAtIndex(list, i);
                if raw_dict.is_null() {
                    continue;
                }
                let pid = ns_dict_i64(raw_dict, "kCGWindowOwnerPID").unwrap_or(-1);
                if pid <= 0 || pid as u32 == exclude_pid {
                    continue;
                }
                let layer = ns_dict_i64(raw_dict, "kCGWindowLayer").unwrap_or(0);
                if layer != 0 {
                    continue;
                }
                let alpha = ns_dict_f64(raw_dict, "kCGWindowAlpha").unwrap_or(1.0);
                if alpha <= 0.01 {
                    continue;
                }
                let wid = ns_dict_i64(raw_dict, "kCGWindowNumber").unwrap_or(0) as u64;
                if let Some(bounds_rect) = ns_dict_rect(raw_dict, "kCGWindowBounds")
                    && bounds_rect.size.width >= 16.0
                    && bounds_rect.size.height >= 16.0
                {
                    windows.push(WindowSnapRect {
                        window_id: wid,
                        parent_window_id: None,
                        depth: 0,
                        logical_bounds: bounds_rect,
                        physical_bounds: None,
                        z_order,
                        title: None,
                    });
                    if ax_seeds.len() < 4 && !ax_seeds.iter().any(|s| s.0 == pid as i32) {
                        ax_seeds.push((pid as i32, wid, z_order, bounds_rect));
                    }
                    z_order += 1;
                }
            }
        }

        // Optional bounded Accessibility pass when user already granted Accessibility trust
        // (zero extra prompt; adds PixPin-style UI element snapping on macOS).
        if !ax_seeds.is_empty() && unsafe { AXIsProcessTrusted() } {
            windows.extend(collect_ax_snap_elements(&ax_seeds));
        }

        windows
    }

    fn send_scroll_wheel_at(
        &self,
        _phys_pt: (i32, i32),
        logical_pt: Point,
        delta_lines: i32,
        direction: ScrollDirection,
        allow_send_input_fallback: bool,
    ) -> Result<(), CaptureError> {
        if delta_lines == 0 {
            return Ok(());
        }
        if allow_send_input_fallback {
            // SAFETY: Only warp cursor as an explicit fallback when location-tagged event had no effect.
            unsafe {
                let _ = CGWarpMouseCursorPosition(FfiCgPoint {
                    x: logical_pt.x as f64,
                    y: logical_pt.y as f64,
                });
            }
        }
        // macOS CoreGraphics wheel convention:
        // - Vertical (wheel1): negative scrolls DOWN (forward).
        // - Horizontal (wheel2): negative scrolls RIGHT (forward).
        let (wheel_count, wheel1, wheel2) = match direction {
            ScrollDirection::Vertical => (1u32, -delta_lines, 0i32),
            ScrollDirection::Horizontal => (2u32, 0i32, -delta_lines),
        };
        let Some(evt) = CGEvent::new_scroll_wheel_event2(
            None,
            CGScrollEventUnit::Line,
            wheel_count,
            wheel1,
            wheel2,
            0,
        ) else {
            return Err(CaptureError::Internal(
                "CGEvent::new_scroll_wheel_event2 failed".into(),
            ));
        };
        CGEvent::set_location(
            Some(&evt),
            NSPoint::new(logical_pt.x as f64, logical_pt.y as f64),
        );
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&evt));
        Ok(())
    }

    fn read_os_clipboard_for_pin(&self) -> Result<Option<PinClipboardContent>, CaptureError> {
        let pb = NSPasteboard::generalPasteboard();
        // SAFETY: Reads static AppKit pasteboard type constants.
        unsafe {
            if let Some(png) = pb.dataForType(NSPasteboardTypePNG) {
                let bytes = png.to_vec();
                if let Ok(buf) = PixelBuffer::from_encoded_bytes(&bytes) {
                    return Ok(Some(PinClipboardContent::Image(buf)));
                }
            }
            if let Some(tiff) = pb.dataForType(NSPasteboardTypeTIFF) {
                let bytes = tiff.to_vec();
                if let Ok(buf) = PixelBuffer::from_encoded_bytes(&bytes) {
                    return Ok(Some(PinClipboardContent::Image(buf)));
                }
            }
            if let Some(s) = pb.stringForType(NSPasteboardTypeString) {
                let text = s.to_string();
                if !text.trim().is_empty() {
                    return Ok(Some(PinClipboardContent::Text(text)));
                }
            }
        }
        Ok(None)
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
        let mtm = MainThreadMarker::new()?;
        let panel = NSSavePanel::savePanel(mtm);
        let name = NSString::from_str(&format!("{suggested_name}.{}", format.extension()));
        panel.setNameFieldStringValue(&name);
        if let Some(dir) = initial_dir.filter(|s| !s.trim().is_empty()) {
            let url = NSURL::fileURLWithPath(&NSString::from_str(dir));
            panel.setDirectoryURL(Some(&url));
        }
        if panel.runModal() == 1 {
            panel
                .URL()
                .and_then(|u| u.path())
                .map(|p| PathBuf::from(p.to_string()))
        } else {
            None
        }
    }
}

pub fn configure_capture_overlay_window(raw: RawWindowHandle) {
    let RawWindowHandle::AppKit(handle) = raw else {
        return;
    };
    // SAFETY: Configures our own AppKit overlay NSWindow to float above menus/fullscreen spaces
    // and excludes it from CoreGraphics capture so Refresh Capture recaptures live pixels behind it.
    unsafe {
        let view = &*(handle.ns_view.as_ptr().cast::<NSView>());
        if let Some(win) = view.window() {
            win.setLevel(1000);
            win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            win.setSharingType(NSWindowSharingType::None);
            win.orderFrontRegardless();
        }
    }
}

pub fn position_capture_overlay_window_physical(_raw: RawWindowHandle, _phys_rect: PixelRect) {}

pub fn configure_pin_window(raw: RawWindowHandle, opacity: f32, click_through: bool) {
    let RawWindowHandle::AppKit(handle) = raw else {
        return;
    };
    // SAFETY: Configures our own pinned NSWindow opacity, level, and mouse-event passthrough.
    unsafe {
        let view = &*(handle.ns_view.as_ptr().cast::<NSView>());
        if let Some(win) = view.window() {
            let win: &NSWindow = &win;
            win.setLevel(25);
            win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            win.setAlphaValue(opacity.clamp(0.15, 1.0) as f64);
            win.setIgnoresMouseEvents(click_through);
            win.orderFrontRegardless();
        }
    }
}

pub fn configure_scroll_hud_window(raw: RawWindowHandle) {
    let RawWindowHandle::AppKit(handle) = raw else {
        return;
    };
    // SAFETY: Keeps floating Scroll HUD on top and excluded from CoreGraphics capture.
    unsafe {
        let view = &*(handle.ns_view.as_ptr().cast::<NSView>());
        if let Some(win) = view.window() {
            let win: &NSWindow = &win;
            win.setLevel(1000);
            win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            win.setSharingType(NSWindowSharingType::None);
            win.orderFrontRegardless();
        }
    }
}

pub fn raise_floating_window(raw: RawWindowHandle) {
    let RawWindowHandle::AppKit(handle) = raw else {
        return;
    };
    // SAFETY: Raises our own floating AppKit toolbar above sibling HUD windows without stealing focus.
    unsafe {
        let view = &*(handle.ns_view.as_ptr().cast::<NSView>());
        if let Some(win) = view.window() {
            let win: &NSWindow = &win;
            win.setLevel(1001);
            win.orderFrontRegardless();
        }
    }
}

pub fn configure_scroll_frame_window(raw: RawWindowHandle) {
    let RawWindowHandle::AppKit(handle) = raw else {
        return;
    };
    // SAFETY: Makes scroll capture border click-through and excluded from screen capture.
    unsafe {
        let view = &*(handle.ns_view.as_ptr().cast::<NSView>());
        if let Some(win) = view.window() {
            let win: &NSWindow = &win;
            win.setLevel(999);
            win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            win.setSharingType(NSWindowSharingType::None);
            win.setIgnoresMouseEvents(true);
            win.orderFrontRegardless();
        }
    }
}

fn collect_ax_snap_elements(seeds: &[(i32, u64, i32, Rect)]) -> Vec<WindowSnapRect> {
    let mut out = Vec::new();
    let Some(attr_windows) = cf_str(c"AXWindows") else {
        return out;
    };
    let Some(attr_children) = cf_str(c"AXChildren") else {
        return out;
    };
    let Some(attr_pos) = cf_str(c"AXPosition") else {
        return out;
    };
    let Some(attr_size) = cf_str(c"AXSize") else {
        return out;
    };

    let deadline = Instant::now() + Duration::from_millis(55);
    const MAX_TOTAL: usize = 160;
    const MAX_DEPTH: u16 = 5;
    let mut next_id = 0x8000_0000_0000_0000u64;

    for &(pid, parent_wid, parent_z, parent_rect) in seeds {
        if Instant::now() >= deadline || out.len() >= MAX_TOTAL {
            break;
        }
        // SAFETY: Caller owns the returned AXUIElementRef and frees it via `CfOwned`.
        let app_ptr = unsafe { AXUIElementCreateApplication(pid) };
        if app_ptr.is_null() {
            continue;
        }
        let app_ax = CfOwned(app_ptr);
        // SAFETY: Sets tight 25ms IPC timeout on live AXUIElementRef.
        unsafe {
            let _ = AXUIElementSetMessagingTimeout(app_ax.0, 0.025);
        }

        let mut wins_ptr: *const c_void = std::ptr::null();
        // SAFETY: Reads `AXWindows` array owned by caller via `CfOwned`.
        if unsafe { AXUIElementCopyAttributeValue(app_ax.0, attr_windows.0, &mut wins_ptr) }
            != K_AX_ERROR_SUCCESS
            || wins_ptr.is_null()
        {
            continue;
        }
        let wins_arr = CfOwned(wins_ptr);

        let mut queue: VecDeque<(CfOwned, u16)> = VecDeque::new();
        // SAFETY: Iterates `AXWindows` CFArray and retains first matching window.
        let win_count = unsafe { CFArrayGetCount(wins_arr.0) }.min(4);
        for i in 0..win_count {
            let w_ptr = unsafe { CFArrayGetValueAtIndex(wins_arr.0, i) };
            if w_ptr.is_null() {
                continue;
            }
            if let Some(wr) = ax_element_rect(w_ptr, attr_pos.0, attr_size.0)
                && (wr.origin.x - parent_rect.origin.x).abs() <= 24.0
                && (wr.origin.y - parent_rect.origin.y).abs() <= 24.0
            {
                let retained = unsafe { CFRetain(w_ptr) };
                if !retained.is_null() {
                    queue.push_back((CfOwned(retained), 0));
                    break;
                }
            }
        }

        while let Some((elem, depth)) = queue.pop_front() {
            if Instant::now() >= deadline || out.len() >= MAX_TOTAL || depth >= MAX_DEPTH {
                continue;
            }
            let mut kids_ptr: *const c_void = std::ptr::null();
            // SAFETY: Reads `AXChildren` CFArray owned via `CfOwned`.
            if unsafe { AXUIElementCopyAttributeValue(elem.0, attr_children.0, &mut kids_ptr) }
                != K_AX_ERROR_SUCCESS
                || kids_ptr.is_null()
            {
                continue;
            }
            let kids_arr = CfOwned(kids_ptr);
            let kcount = unsafe { CFArrayGetCount(kids_arr.0) }.min(28);
            for i in 0..kcount {
                if Instant::now() >= deadline || out.len() >= MAX_TOTAL {
                    break;
                }
                let kid = unsafe { CFArrayGetValueAtIndex(kids_arr.0, i) };
                if kid.is_null() {
                    continue;
                }
                if let Some(kr) = ax_element_rect(kid, attr_pos.0, attr_size.0) {
                    let x0 = kr.left().max(parent_rect.left());
                    let y0 = kr.top().max(parent_rect.top());
                    let x1 = kr.right().min(parent_rect.right());
                    let y1 = kr.bottom().min(parent_rect.bottom());
                    let w = x1 - x0;
                    let h = y1 - y0;
                    let same_as_parent = (x0 - parent_rect.left()).abs() <= 3.0
                        && (y0 - parent_rect.top()).abs() <= 3.0
                        && (x1 - parent_rect.right()).abs() <= 3.0
                        && (y1 - parent_rect.bottom()).abs() <= 3.0;
                    if w >= 12.0 && h >= 12.0 {
                        if depth + 1 < MAX_DEPTH && queue.len() < 100 {
                            let retained = unsafe { CFRetain(kid) };
                            if !retained.is_null() {
                                queue.push_back((CfOwned(retained), depth + 1));
                            }
                        }
                        if !same_as_parent {
                            let id = next_id;
                            next_id = next_id.wrapping_add(1);
                            out.push(WindowSnapRect {
                                window_id: id,
                                parent_window_id: Some(parent_wid),
                                depth: depth + 1,
                                logical_bounds: Rect::new(x0, y0, w, h),
                                physical_bounds: None,
                                z_order: parent_z,
                                title: None,
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

fn ax_element_rect(
    elem: *const c_void,
    attr_pos: *const c_void,
    attr_size: *const c_void,
) -> Option<Rect> {
    let mut pos_ptr: *const c_void = std::ptr::null();
    let mut size_ptr: *const c_void = std::ptr::null();
    // SAFETY: Queries `AXPosition` and `AXSize` AXValueRefs and unpacks CGPoint/CGSize.
    unsafe {
        if AXUIElementCopyAttributeValue(elem, attr_pos, &mut pos_ptr) != K_AX_ERROR_SUCCESS
            || pos_ptr.is_null()
        {
            return None;
        }
        let pos_ref = CfOwned(pos_ptr);
        if AXUIElementCopyAttributeValue(elem, attr_size, &mut size_ptr) != K_AX_ERROR_SUCCESS
            || size_ptr.is_null()
        {
            return None;
        }
        let size_ref = CfOwned(size_ptr);

        let mut pt = FfiCgPoint::default();
        let mut sz = FfiCgSize::default();
        if !AXValueGetValue(
            pos_ref.0,
            K_AX_VALUE_CGPOINT_TYPE,
            std::ptr::from_mut(&mut pt).cast(),
        ) || !AXValueGetValue(
            size_ref.0,
            K_AX_VALUE_CGSIZE_TYPE,
            std::ptr::from_mut(&mut sz).cast(),
        ) {
            return None;
        }
        if !pt.x.is_finite() || !pt.y.is_finite() || !sz.width.is_finite() || !sz.height.is_finite()
        {
            return None;
        }
        Some(Rect::new(
            pt.x as f32,
            pt.y as f32,
            sz.width as f32,
            sz.height as f32,
        ))
    }
}

pub fn write_png_to_os_clipboard(png: &[u8]) -> Result<(), String> {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let data = NSData::with_bytes(png);
    // SAFETY: Standard AppKit PNG pasteboard write.
    let ok = unsafe { pb.setData_forType(Some(&data), NSPasteboardTypePNG) };
    if ok {
        Ok(())
    } else {
        Err("NSPasteboard setData failed".into())
    }
}

pub fn write_text_to_os_clipboard(text: &str) -> Result<(), String> {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let ns = NSString::from_str(text);
    // SAFETY: Standard AppKit UTF-8 string pasteboard write.
    let ok = unsafe { pb.setString_forType(&ns, NSPasteboardTypeString) };
    if ok {
        Ok(())
    } else {
        Err("NSPasteboard setString failed".into())
    }
}

fn cg_image_to_pixel_buffer(raw_img: *const CGImage) -> Result<PixelBuffer, CaptureError> {
    // SAFETY: `raw_img` is a valid retained CGImage owned by the caller.
    unsafe {
        let img = &*raw_img;
        let w = CGImage::width(Some(img)) as u32;
        let h = CGImage::height(Some(img)) as u32;
        let bpr = CGImage::bytes_per_row(Some(img));
        let provider = CGImageGetDataProvider(raw_img);
        if provider.is_null() {
            return Err(CaptureError::InvalidImage(
                "CGImage has no data provider".into(),
            ));
        }
        let data = CGDataProviderCopyData(provider);
        if data.is_null() {
            return Err(CaptureError::InvalidImage(
                "CGDataProviderCopyData returned null".into(),
            ));
        }
        let _data_guard = CfOwned(data);
        let len = CFDataGetLength(data).max(0) as usize;
        let ptr = CFDataGetBytePtr(data);
        if ptr.is_null() || len == 0 {
            return Err(CaptureError::InvalidImage("empty CGImage buffer".into()));
        }
        let bytes = std::slice::from_raw_parts(ptr, len);

        let row_bytes = (w as usize) * 4;
        let mut rgba = vec![0u8; row_bytes * (h as usize)];
        for y in 0..h as usize {
            let src_start = y * bpr;
            if src_start + row_bytes > bytes.len() {
                break;
            }
            let dst_start = y * row_bytes;
            for (dst_px, src_px) in rgba[dst_start..dst_start + row_bytes]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(
                    bytes[src_start..src_start + row_bytes]
                        .as_chunks::<4>()
                        .0
                        .iter(),
                )
            {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = 255;
            }
        }
        PixelBuffer::new(w, h, rgba)
    }
}

unsafe fn ns_dict_i64(dict: *const c_void, key: &str) -> Option<i64> {
    let ns_key = NSString::from_str(key);
    // SAFETY: Caller passes a valid NSDictionary pointer from CoreGraphics window list.
    unsafe {
        let val: *mut objc2::runtime::AnyObject =
            objc2::msg_send![dict.cast::<objc2::runtime::AnyObject>(), objectForKey: &*ns_key];
        if val.is_null() {
            return None;
        }
        let out: i64 = objc2::msg_send![val, longLongValue];
        Some(out)
    }
}

unsafe fn ns_dict_rect(dict: *const c_void, key: &str) -> Option<Rect> {
    let ns_key = NSString::from_str(key);
    // SAFETY: Parses CoreGraphics window bounds sub-dictionary (`X`, `Y`, `Width`, `Height`).
    unsafe {
        let sub: *mut objc2::runtime::AnyObject =
            objc2::msg_send![dict.cast::<objc2::runtime::AnyObject>(), objectForKey: &*ns_key];
        if sub.is_null() {
            return None;
        }
        let x = ns_dict_f64(sub.cast(), "X")?;
        let y = ns_dict_f64(sub.cast(), "Y")?;
        let w = ns_dict_f64(sub.cast(), "Width")?;
        let h = ns_dict_f64(sub.cast(), "Height")?;
        Some(Rect::new(x as f32, y as f32, w as f32, h as f32))
    }
}

unsafe fn ns_dict_f64(dict: *const c_void, key: &str) -> Option<f64> {
    let ns_key = NSString::from_str(key);
    // SAFETY: Queries standard numeric key from window bounds dictionary.
    unsafe {
        let val: *mut objc2::runtime::AnyObject =
            objc2::msg_send![dict.cast::<objc2::runtime::AnyObject>(), objectForKey: &*ns_key];
        if val.is_null() {
            return None;
        }
        let out: f64 = objc2::msg_send![val, doubleValue];
        Some(out)
    }
}
