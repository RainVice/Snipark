use std::ffi::c_void;
use std::path::PathBuf;

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSSavePanel,
    NSScreen, NSView, NSWindow, NSWindowCollectionBehavior,
};
use objc2_core_graphics::{
    CGDirectDisplayID, CGEventCreateScrollWheelEvent2, CGEventPost, CGEventTapLocation, CGImage,
    CGImageGetBytesPerRow, CGImageGetHeight, CGImageGetWidth, CGPreflightScreenCaptureAccess,
    CGRequestScreenCaptureAccess, CGScrollEventUnit, CGWindowListOption, kCGNullWindowID,
};
use objc2_foundation::{NSData, NSString, NSURL};
use raw_window_handle::RawWindowHandle;
use snipark_capture::{
    CaptureError, DisplaySnapshot, PermissionState, PinClipboardContent, PixelBuffer, PixelRect,
    SaveFileDialogPort, ScreenCapturePort, WindowSnapRect,
};
use snipark_domain::{CaptureSaveFormat, Point, Rect};

#[repr(C)]
#[derive(Clone, Copy)]
struct FfiCgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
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
    fn CFRelease(cf: *const c_void);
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
}

struct CfOwned(*const c_void);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Exclusively owns a retained non-null CoreFoundation object.
            unsafe { CFRelease(self.0) };
        }
    }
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
            let scale = screen.backingScaleFactor() as f32;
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
            snapshots.push(DisplaySnapshot {
                id: format!("cgdisplay:{display_id}"),
                logical_bounds,
                scale_factor: if scale.is_finite() && scale > 0.0 {
                    scale
                } else {
                    1.0
                },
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
                if pid as u32 == exclude_pid {
                    continue;
                }
                let layer = ns_dict_i64(raw_dict, "kCGWindowLayer").unwrap_or(0);
                if layer != 0 {
                    continue;
                }
                let wid = ns_dict_i64(raw_dict, "kCGWindowNumber").unwrap_or(0) as u64;
                if let Some(bounds_rect) = ns_dict_rect(raw_dict, "kCGWindowBounds")
                    && bounds_rect.size.width >= 16.0
                    && bounds_rect.size.height >= 16.0
                {
                    windows.push(WindowSnapRect {
                        window_id: wid,
                        logical_bounds: bounds_rect,
                        z_order,
                        title: None,
                    });
                    z_order += 1;
                }
            }
        }
        windows
    }

    fn send_scroll_wheel_at(
        &self,
        _logical_pt: Point,
        delta_lines: i32,
    ) -> Result<(), CaptureError> {
        let Some(evt) =
            CGEventCreateScrollWheelEvent2(None, CGScrollEventUnit::Line, 1, delta_lines, 0, 0)
        else {
            return Err(CaptureError::Internal(
                "CGEventCreateScrollWheelEvent2 failed".into(),
            ));
        };
        CGEventPost(CGEventTapLocation::HIDEventTap, Some(&evt));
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
    // SAFETY: Configures our own AppKit overlay NSWindow to float above menus/fullscreen spaces.
    unsafe {
        let view = &*(handle.ns_view.as_ptr().cast::<NSView>());
        if let Some(win) = view.window() {
            win.setLevel(1000);
            win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            win.orderFrontRegardless();
        }
    }
}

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
        let w = CGImageGetWidth(Some(img)) as u32;
        let h = CGImageGetHeight(Some(img)) as u32;
        let bpr = CGImageGetBytesPerRow(Some(img));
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
