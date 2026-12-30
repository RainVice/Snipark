use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, ProtocolObject};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSPasteboard, NSPasteboardItem,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
    NSRunningApplication, NSSavePanel, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
    NSWindowSharingType, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGEvent, CGEventFlags, CGEventSource,
    CGEventSourceStateID, CGEventTapLocation, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    CGScrollEventUnit, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSData, NSPoint, NSRect, NSSize, NSString, NSURL};
use raw_window_handle::RawWindowHandle;
use snipark_capture::{
    CaptureError, DisplaySnapshot, PermissionState, PinClipboardContent, PixelBuffer, PixelRect,
    SaveFileDialogPort, ScreenCapturePort, ScrollDirection, WindowSnapRect,
};
use snipark_domain::{CaptureSaveFormat, Point, Rect};

use crate::macos_common::{
    AXUIElementCopyAttributeValue, AXUIElementCreateApplication, AXUIElementSetMessagingTimeout,
    AXValueGetValue, CFArrayGetCount, CFArrayGetValueAtIndex, CFDataGetBytePtr, CFDataGetLength,
    CFRetain, CfRef, CgPoint, CgRect, CgSize, K_AX_ERROR_SUCCESS, K_AX_VALUE_CGPOINT_TYPE,
    K_AX_VALUE_CGSIZE_TYPE, cf_str, list_active_displays_cg, position_nswindow_logical,
    with_nswindow_and_view,
};

// SAFETY: Standard macOS CoreGraphics screen capture and window-list C API symbols.
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGDisplayCreateImage(display_id: u32) -> *const CGImage;
    fn CGDisplayCreateImageForRect(display_id: u32, rect: CgRect) -> *const CGImage;
    fn CGImageRelease(image: *const CGImage);
    fn CGImageGetDataProvider(image: *const CGImage) -> *const c_void;
    fn CGDataProviderCopyData(provider: *const c_void) -> *const c_void;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const c_void;
}

const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
/// ScreenSaver window level: floats above menu bar (24), status bar (25), Dock (20), popups (101),
/// and fullscreen Spaces while staying below system IME candidate popups and Force Quit dialogs.
const CAPTURE_OVERLAY_WINDOW_LEVEL: isize = 1000;
const SCROLL_FRAME_WINDOW_LEVEL: isize = 999;
const SCROLL_HUD_WINDOW_LEVEL: isize = 1000;
const SCROLL_TOOLBAR_RAISED_LEVEL: isize = 1001;
const PIN_WINDOW_LEVEL: isize = 25;
/// Keeps `NSSavePanel` above level-25 pinned windows so saving from a Pin never hides behind it.
const SAVE_PANEL_WINDOW_LEVEL: isize = 26;

struct CgImageGuard(*const CGImage);

impl Drop for CgImageGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Releases the retained `CGImageRef` owned by this guard.
            unsafe { CGImageRelease(self.0) };
        }
    }
}

pub fn has_screen_recording_permission() -> bool {
    // SAFETY: Pure read-only TCC preflight query for Screen Recording permission.
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn request_screen_recording_permission() -> bool {
    // SAFETY: Triggers macOS TCC Screen Recording registration/prompt so Snipark appears in
    // System Settings -> Privacy & Security -> Screen & System Audio Recording.
    unsafe { CGRequestScreenCaptureAccess() }
}

pub fn open_screen_recording_settings() {
    let url = NSString::from_str(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
    );
    if let Some(ns_url) = NSURL::URLWithString(&url) {
        let _ = NSWorkspace::sharedWorkspace().openURL(&ns_url);
    }
}

fn current_cursor_logical_cg() -> Option<Point> {
    let evt = CGEvent::new(None)?;
    let loc = CGEvent::location(Some(&evt));
    if loc.x.is_finite() && loc.y.is_finite() {
        Some(Point {
            x: loc.x as f32,
            y: loc.y as f32,
        })
    } else {
        None
    }
}

pub struct PlatformScreenCapture;

impl ScreenCapturePort for PlatformScreenCapture {
    fn permission_state(&self) -> PermissionState {
        if has_screen_recording_permission() {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        }
    }

    fn open_permission_settings(&self) {
        // Request once so macOS inserts Snipark into the Screen Recording list before opening settings.
        let _ = request_screen_recording_permission();
        open_screen_recording_settings();
    }

    fn capture_all_displays(
        &self,
        _exclude_window_tokens: &[usize],
    ) -> Result<Vec<DisplaySnapshot>, CaptureError> {
        if !has_screen_recording_permission() {
            let _ = request_screen_recording_permission();
            return Err(CaptureError::PermissionDenied);
        }

        // Uses thread-safe CoreGraphics display enumeration (zero `NSScreen`/`MainThreadMarker`
        // requirement), so both main-thread initial capture and D34 background Live Refresh work!
        let displays = list_active_displays_cg();
        if displays.is_empty() {
            return Err(CaptureError::Internal("no active macOS displays".into()));
        }

        let cursor_logical = current_cursor_logical_cg();
        let mut snapshots = Vec::with_capacity(displays.len());

        for disp in displays {
            // SAFETY: `CGDisplayCreateImage` returns a retained `CGImageRef` released by `CgImageGuard`.
            let raw_img = unsafe { CGDisplayCreateImage(disp.display_id) };
            if raw_img.is_null() {
                continue;
            }
            let _guard = CgImageGuard(raw_img);
            let image = cg_image_to_pixel_buffer(raw_img)?;
            let scale_factor =
                (image.width as f32 / disp.logical_bounds.size.width.max(1.0)).clamp(1.0, 4.0);
            let physical_bounds = PixelRect::new(
                disp.physical_bounds.x,
                disp.physical_bounds.y,
                image.width,
                image.height,
            );
            snapshots.push(DisplaySnapshot {
                id: format!("cgdisplay:{}", disp.display_id),
                logical_bounds: disp.logical_bounds,
                physical_bounds,
                scale_factor,
                is_primary: disp.is_primary,
                image,
            });
        }

        if snapshots.is_empty() {
            return Err(CaptureError::PermissionDenied);
        }

        // Prioritize the display containing the active cursor at index 0 (matches Windows).
        if let Some(cur) = cursor_logical
            && let Some(idx) = snapshots
                .iter()
                .position(|d| d.logical_bounds.contains_point(cur))
            && idx != 0
        {
            snapshots.swap(0, idx);
        }

        Ok(snapshots)
    }

    fn capture_screen_pixel_rect(&self, rect: PixelRect) -> Result<PixelBuffer, CaptureError> {
        if rect.is_empty() {
            return Err(CaptureError::InvalidImage("empty rect".into()));
        }
        let displays = list_active_displays_cg();
        if displays.is_empty() {
            return Err(CaptureError::Internal("no active macOS displays".into()));
        }

        // Locate the active display intersecting `rect` (supports both primary and secondary
        // displays at true Retina backing scale from `CGDisplayCopyDisplayMode`!).
        let center_x = rect.x + (rect.width as i32) / 2;
        let center_y = rect.y + (rect.height as i32) / 2;
        let target = displays
            .iter()
            .find(|d| d.physical_bounds.contains_point(center_x, center_y))
            .or_else(|| {
                displays
                    .iter()
                    .find(|d| d.physical_bounds.intersection(rect).is_some())
            })
            .or_else(|| displays.iter().find(|d| d.is_primary))
            .or_else(|| displays.first())
            .copied()
            .ok_or_else(|| CaptureError::Internal("no matching macOS display".into()))?;

        let vis = rect.intersection(target.physical_bounds).unwrap_or(rect);
        let scale = f64::from(target.scale_factor.max(1.0));
        let rel_x_px = (vis.x - target.physical_bounds.x).max(0);
        let rel_y_px = (vis.y - target.physical_bounds.y).max(0);
        let rel_right_px = rel_x_px + vis.width as i32;
        let rel_bottom_px = rel_y_px + vis.height as i32;

        // Align capture rectangle outward to integral display-local logical points, then crop
        // exact backing pixels so odd-pixel Retina coordinates never drift or shear during stitch.
        let pt_x0 = (f64::from(rel_x_px) / scale).floor();
        let pt_y0 = (f64::from(rel_y_px) / scale).floor();
        let pt_x1 = (f64::from(rel_right_px) / scale).ceil().max(pt_x0 + 1.0);
        let pt_y1 = (f64::from(rel_bottom_px) / scale).ceil().max(pt_y0 + 1.0);

        let cg_rect = CgRect {
            origin: CgPoint { x: pt_x0, y: pt_y0 },
            size: CgSize {
                width: pt_x1 - pt_x0,
                height: pt_y1 - pt_y0,
            },
        };

        // SAFETY: `CGDisplayCreateImageForRect` takes display-local logical points and returns a
        // retained `CGImageRef` owned and released by `CgImageGuard`.
        let raw_img = unsafe { CGDisplayCreateImageForRect(target.display_id, cg_rect) };
        if raw_img.is_null() {
            return Err(CaptureError::PermissionDenied);
        }
        let _guard = CgImageGuard(raw_img);
        let buf = cg_image_to_pixel_buffer(raw_img)?;

        let crop_x = (rel_x_px - (pt_x0 * scale).round() as i32).max(0);
        let crop_y = (rel_y_px - (pt_y0 * scale).round() as i32).max(0);
        if crop_x == 0 && crop_y == 0 && buf.width == vis.width && buf.height == vis.height {
            Ok(buf)
        } else {
            buf.crop(PixelRect::new(crop_x, crop_y, vis.width, vis.height))
        }
    }

    fn current_cursor_physical_pos(&self) -> Option<(i32, i32)> {
        let cur = current_cursor_logical_cg()?;
        let displays = list_active_displays_cg();
        let disp = displays
            .iter()
            .find(|d| d.logical_bounds.contains_point(cur))
            .or_else(|| displays.iter().find(|d| d.is_primary))
            .or_else(|| displays.first())?;
        let px_x = disp.physical_bounds.x
            + ((cur.x - disp.logical_bounds.origin.x) * disp.scale_factor).round() as i32;
        let px_y = disp.physical_bounds.y
            + ((cur.y - disp.logical_bounds.origin.y) * disp.scale_factor).round() as i32;
        Some((px_x, px_y))
    }

    fn list_visible_windows(&self, exclude_pid: u32) -> Vec<WindowSnapRect> {
        autoreleasepool(|_| {
            let mut out = Vec::new();
            let mut ax_seeds: Vec<(i32, u64, i32, Rect)> = Vec::new();
            // SAFETY: `CGWindowListCopyWindowInfo` returns a retained CFArray of window dictionaries
            // released cleanly via `CfRef`.
            let list_ptr = unsafe {
                CGWindowListCopyWindowInfo(
                    K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY
                        | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
                    0,
                )
            };
            if list_ptr.is_null() {
                return out;
            }
            let list = CfRef(list_ptr);
            // SAFETY: `list.0` is a valid non-null CFArray returned by `CGWindowListCopyWindowInfo`.
            let count = unsafe { CFArrayGetCount(list.0) };
            let mut z = 0i32;
            for i in 0..count {
                // SAFETY: `i` is in `0..count` on the live CFArray `list.0`.
                let dict = unsafe { CFArrayGetValueAtIndex(list.0, i) };
                if dict.is_null() {
                    continue;
                }
                // SAFETY: Each array entry is a live CoreGraphics window info NSDictionary.
                let pid = unsafe { ns_dict_i64(dict, "kCGWindowOwnerPID") }.unwrap_or(0);
                if pid <= 0 || pid as u32 == exclude_pid {
                    continue;
                }
                // SAFETY: `dict` is a live CoreGraphics window info NSDictionary.
                let layer = unsafe { ns_dict_i64(dict, "kCGWindowLayer") }.unwrap_or(0);
                if layer != 0 {
                    continue;
                }
                // SAFETY: `dict` is a live CoreGraphics window info NSDictionary.
                let wid = unsafe { ns_dict_i64(dict, "kCGWindowNumber") }.unwrap_or(0) as u64;
                // SAFETY: `dict` is a live CoreGraphics window info NSDictionary.
                let Some(rect) = (unsafe { ns_dict_bounds(dict) }) else {
                    continue;
                };
                if rect.size.width < 16.0 || rect.size.height < 16.0 {
                    continue;
                }
                out.push(WindowSnapRect {
                    window_id: wid,
                    parent_window_id: None,
                    depth: 0,
                    logical_bounds: rect,
                    physical_bounds: None,
                    z_order: z,
                    title: None,
                });
                if ax_seeds.len() < 4 {
                    ax_seeds.push((pid as i32, wid, z, rect));
                }
                z += 1;
            }

            if !ax_seeds.is_empty() {
                out.extend(collect_ax_snap_elements(&ax_seeds));
            }
            out
        })
    }

    fn send_scroll_wheel_at(
        &self,
        _phys_pt: (i32, i32),
        logical_pt: Point,
        delta_lines: i32,
        direction: ScrollDirection,
        _allow_send_input_fallback: bool,
    ) -> Result<(), CaptureError> {
        if delta_lines == 0 {
            return Ok(());
        }
        // macOS wheel sign convention:
        // - Vertical wheel1: negative scrolls DOWN (forward).
        // - Horizontal wheel2: negative scrolls RIGHT (forward).
        let (wheel_count, wheel1, wheel2) = match direction {
            ScrollDirection::Vertical => (1, -delta_lines, 0),
            ScrollDirection::Horizontal => (2, 0, -delta_lines),
        };
        // Use an isolated private `CGEventSource` with empty flags so physically held modifiers
        // (Shift/Option/Cmd) never turn vertical scrolls into horizontal scrolls or zoom gestures.
        let source = CGEventSource::new(CGEventSourceStateID::Private);
        let Some(evt) = CGEvent::new_scroll_wheel_event2(
            source.as_deref(),
            CGScrollEventUnit::Line,
            wheel_count,
            wheel1,
            wheel2,
            0,
        ) else {
            return Err(CaptureError::Internal(
                "CGEventCreateScrollWheelEvent2 failed".into(),
            ));
        };
        CGEvent::set_flags(Some(&evt), CGEventFlags::empty());
        CGEvent::set_location(
            Some(&evt),
            NSPoint::new(f64::from(logical_pt.x), f64::from(logical_pt.y)),
        );
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&evt));
        Ok(())
    }

    fn read_os_clipboard_for_pin(&self) -> Result<Option<PinClipboardContent>, CaptureError> {
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            // SAFETY: Static AppKit pasteboard type constants.
            unsafe {
                if let Some(png_data) = pb.dataForType(NSPasteboardTypePNG) {
                    let bytes = png_data.to_vec();
                    if let Ok(buf) = PixelBuffer::from_encoded_bytes(&bytes) {
                        return Ok(Some(PinClipboardContent::Image(buf)));
                    }
                }
                if let Some(tiff_data) = pb.dataForType(NSPasteboardTypeTIFF) {
                    let bytes = tiff_data.to_vec();
                    if let Ok(buf) = PixelBuffer::from_encoded_bytes(&bytes) {
                        return Ok(Some(PinClipboardContent::Image(buf)));
                    }
                }
                if let Some(text) = pb.stringForType(NSPasteboardTypeString) {
                    let s = text.to_string();
                    if !s.trim().is_empty() {
                        return Ok(Some(PinClipboardContent::Text(s)));
                    }
                }
            }
            Ok(None)
        })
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
        autoreleasepool(|_| {
            let panel = NSSavePanel::savePanel(mtm);
            let name = NSString::from_str(&format!("{suggested_name}.{}", format.extension()));
            panel.setNameFieldStringValue(&name);
            if let Some(dir) = initial_dir.filter(|s| !s.trim().is_empty()) {
                let ns_dir = NSString::from_str(dir);
                let url = NSURL::fileURLWithPath(&ns_dir);
                panel.setDirectoryURL(Some(&url));
            }

            // Activate our Accessory app and raise NSSavePanel above level-25 Pins so saving
            // directly from a Pin window never hides the Save dialog underneath it.
            panel.setLevel(SAVE_PANEL_WINDOW_LEVEL);
            panel.orderFrontRegardless();
            let current = NSRunningApplication::currentApplication();
            #[allow(deprecated)]
            let _ = current
                .activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
            let app = NSApplication::sharedApplication(mtm);
            // SAFETY: `app` is the live shared `NSApplication` on the main thread.
            let responds_activate: Bool =
                unsafe { msg_send![&*app, respondsToSelector: sel!(activate)] };
            if responds_activate == Bool::YES {
                app.activate();
            } else {
                #[allow(deprecated)]
                app.activateIgnoringOtherApps(true);
            }

            let resp = panel.runModal();
            if resp == 1 {
                panel
                    .URL()
                    .and_then(|u| u.path())
                    .map(|p| PathBuf::from(p.to_string()))
            } else {
                None
            }
        })
    }
}

/// Converts GPUI's `WindowKind::PopUp` (`NSWindowStyleMask::Titled | FullSizeContentView |
/// NonactivatingPanel`) into a true borderless fullscreen capture overlay (`NSWindowStyleMask::Borderless`)
/// so AppKit's `constrainFrameRect:toScreen:` NEVER clamps the overlay 24-38pt below the menu bar
/// or MacBook notch, disables AppKit's utility pop animation, excludes the window from screen
/// capture (enabling D34 Live Refresh), and restores GPUI's `NSView` as first responder so every
/// keyboard shortcut reaches `CaptureOverlayView` immediately.
pub fn configure_capture_overlay_window(raw: RawWindowHandle) {
    let _ = with_nswindow_and_view(raw, |win, view| {
        win.setStyleMask(NSWindowStyleMask::Borderless);
        win.setLevel(CAPTURE_OVERLAY_WINDOW_LEVEL);
        win.setAnimationBehavior(NSWindowAnimationBehavior::None);
        win.setHasShadow(false);
        win.setHidesOnDeactivate(false);
        win.setSharingType(NSWindowSharingType::None);
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        // Changing `styleMask` resigns first responder in AppKit; restore GPUI's view immediately.
        let _ = win.makeFirstResponder(Some(view));
    });
}

/// Positions a macOS fullscreen capture overlay 1:1 over the target monitor's exact full screen
/// frame (including menu bar, notch, and Dock) in AppKit global coordinates while hidden.
pub fn position_capture_overlay_window_physical(raw: RawWindowHandle, phys_rect: PixelRect) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let displays = list_active_displays_cg();
    let logical_bounds = displays
        .iter()
        .find(|d| {
            d.physical_bounds.x == phys_rect.x
                && d.physical_bounds.y == phys_rect.y
                && d.physical_bounds.width == phys_rect.width
                && d.physical_bounds.height == phys_rect.height
        })
        .or_else(|| {
            let cx = phys_rect.x + (phys_rect.width as i32) / 2;
            let cy = phys_rect.y + (phys_rect.height as i32) / 2;
            displays
                .iter()
                .find(|d| d.physical_bounds.contains_point(cx, cy))
        })
        .map(|d| d.logical_bounds)
        .unwrap_or_else(|| {
            let scale = displays
                .iter()
                .find(|d| d.is_primary)
                .map(|d| d.scale_factor)
                .unwrap_or(2.0)
                .max(1.0);
            Rect::new(
                phys_rect.x as f32 / scale,
                phys_rect.y as f32 / scale,
                phys_rect.width as f32 / scale,
                phys_rect.height as f32 / scale,
            )
        });

    let _ = with_nswindow_and_view(raw, |win, view| {
        position_nswindow_logical(win, logical_bounds, mtm);
        let _ = win.makeFirstResponder(Some(view));
    });
}

/// Configures an always-on-top Pin window on macOS:
/// - Strips `NonactivatingPanel` when interactive (`!click_through`) and restores GPUI's `NSView`
///   as first responder so clicking/typing/shortcuts (`Esc`, `Cmd+C`, `Cmd+S`, `Cmd+Z`) work cleanly.
/// - Keeps native `alphaValue = 1.0` so GPUI `.opacity()` is the sole opacity authority (eliminates
///   the `alpha²` double-opacity dimming bug!).
pub fn configure_pin_window(raw: RawWindowHandle, _opacity: f32, click_through: bool) {
    let _ = with_nswindow_and_view(raw, |win, view| {
        if !click_through {
            let mut mask = win.styleMask();
            if mask.contains(NSWindowStyleMask::NonactivatingPanel) {
                mask.remove(NSWindowStyleMask::NonactivatingPanel);
                win.setStyleMask(mask);
                let _ = win.makeFirstResponder(Some(view));
            }
        }
        win.setLevel(PIN_WINDOW_LEVEL);
        win.setAnimationBehavior(NSWindowAnimationBehavior::None);
        win.setHidesOnDeactivate(false);
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        win.setAlphaValue(1.0);
        win.setIgnoresMouseEvents(click_through);
    });
}

pub fn configure_scroll_hud_window(raw: RawWindowHandle) {
    let _ = with_nswindow_and_view(raw, |win, _view| {
        win.setLevel(SCROLL_HUD_WINDOW_LEVEL);
        win.setAnimationBehavior(NSWindowAnimationBehavior::None);
        win.setHidesOnDeactivate(false);
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        win.setSharingType(NSWindowSharingType::None);
    });
}

pub fn raise_floating_window(raw: RawWindowHandle) {
    let _ = with_nswindow_and_view(raw, |win, _view| {
        win.setLevel(SCROLL_TOOLBAR_RAISED_LEVEL);
        win.orderFrontRegardless();
    });
}

pub fn configure_scroll_frame_window(raw: RawWindowHandle) {
    let _ = with_nswindow_and_view(raw, |win, _view| {
        win.setLevel(SCROLL_FRAME_WINDOW_LEVEL);
        win.setAnimationBehavior(NSWindowAnimationBehavior::None);
        win.setHidesOnDeactivate(false);
        win.setHasShadow(false);
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        win.setSharingType(NSWindowSharingType::None);
        win.setIgnoresMouseEvents(true);
    });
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
        // SAFETY: Caller owns the returned `AXUIElementRef` and frees it via `CfRef`.
        let app_ptr = unsafe { AXUIElementCreateApplication(pid) };
        if app_ptr.is_null() {
            continue;
        }
        let app_ax = CfRef(app_ptr);
        // SAFETY: Sets tight 25ms IPC timeout on live `AXUIElementRef`.
        unsafe {
            let _ = AXUIElementSetMessagingTimeout(app_ax.0, 0.025);
        }

        let mut wins_ptr: *const c_void = std::ptr::null();
        // SAFETY: Reads `AXWindows` array owned by caller via `CfRef`.
        if unsafe { AXUIElementCopyAttributeValue(app_ax.0, attr_windows.0, &mut wins_ptr) }
            != K_AX_ERROR_SUCCESS
            || wins_ptr.is_null()
        {
            continue;
        }
        let wins_arr = CfRef(wins_ptr);

        let mut queue: VecDeque<(CfRef, u16)> = VecDeque::new();
        // SAFETY: `wins_arr.0` is a valid non-null CFArray of `AXUIElementRef`.
        let win_count = unsafe { CFArrayGetCount(wins_arr.0) }.min(4);
        for i in 0..win_count {
            // SAFETY: `i` is in `0..win_count` on `wins_arr.0`.
            let w_ptr = unsafe { CFArrayGetValueAtIndex(wins_arr.0, i) };
            if w_ptr.is_null() {
                continue;
            }
            if let Some(wr) = ax_element_rect(w_ptr, attr_pos.0, attr_size.0)
                && (wr.origin.x - parent_rect.origin.x).abs() <= 24.0
                && (wr.origin.y - parent_rect.origin.y).abs() <= 24.0
            {
                // SAFETY: Retains borrowed element from `wins_arr` for owned storage in `CfRef`.
                let retained = unsafe { CFRetain(w_ptr) };
                if !retained.is_null() {
                    queue.push_back((CfRef(retained), 0));
                    break;
                }
            }
        }

        while let Some((elem, depth)) = queue.pop_front() {
            if Instant::now() >= deadline || out.len() >= MAX_TOTAL || depth >= MAX_DEPTH {
                continue;
            }
            let mut kids_ptr: *const c_void = std::ptr::null();
            // SAFETY: Reads `AXChildren` CFArray owned via `CfRef`.
            if unsafe { AXUIElementCopyAttributeValue(elem.0, attr_children.0, &mut kids_ptr) }
                != K_AX_ERROR_SUCCESS
                || kids_ptr.is_null()
            {
                continue;
            }
            let kids_arr = CfRef(kids_ptr);
            // SAFETY: `kids_arr.0` is a valid non-null CFArray of `AXUIElementRef`.
            let kcount = unsafe { CFArrayGetCount(kids_arr.0) }.min(28);
            for i in 0..kcount {
                if Instant::now() >= deadline || out.len() >= MAX_TOTAL {
                    break;
                }
                // SAFETY: `i` is in `0..kcount` on `kids_arr.0`.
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
                            // SAFETY: Retains borrowed child element for owned storage in `CfRef`.
                            let retained = unsafe { CFRetain(kid) };
                            if !retained.is_null() {
                                queue.push_back((CfRef(retained), depth + 1));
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
        let pos_ref = CfRef(pos_ptr);
        if AXUIElementCopyAttributeValue(elem, attr_size, &mut size_ptr) != K_AX_ERROR_SUCCESS
            || size_ptr.is_null()
        {
            return None;
        }
        let size_ref = CfRef(size_ptr);

        let mut pt = CgPoint::default();
        let mut sz = CgSize::default();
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
    // Encode TIFF sibling beforehand so native macOS apps (Notes, Preview, Mail, Keynote) accept
    // direct image paste alongside PNG-capable apps.
    let tiff_bytes = image::load_from_memory(png).ok().and_then(|img| {
        let mut tiff = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut tiff),
            image::ImageFormat::Tiff,
        )
        .ok()
        .map(|()| tiff)
    });

    autoreleasepool(|_| {
        let item = NSPasteboardItem::new();
        let png_data = NSData::with_bytes(png);
        // SAFETY: `NSPasteboardTypePNG` is a valid static AppKit pasteboard type.
        let _ = unsafe { item.setData_forType(&png_data, NSPasteboardTypePNG) };
        if let Some(tiff) = tiff_bytes.as_deref() {
            let tiff_data = NSData::with_bytes(tiff);
            // SAFETY: `NSPasteboardTypeTIFF` is a valid static AppKit pasteboard type.
            let _ = unsafe { item.setData_forType(&tiff_data, NSPasteboardTypeTIFF) };
        }
        let writers: [Retained<ProtocolObject<dyn NSPasteboardWriting>>; 1] =
            [ProtocolObject::from_retained(item)];
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let arr = NSArray::from_retained_slice(&writers);
        if pb.writeObjects(&arr) {
            Ok(())
        } else {
            Err("NSPasteboard writeObjects failed".into())
        }
    })
}

pub fn write_text_to_os_clipboard(text: &str) -> Result<(), String> {
    autoreleasepool(|_| {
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
    })
}

pub fn write_file_ref_to_os_clipboard(path: &std::path::Path) -> Result<(), String> {
    autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);
        let obj: &objc2::runtime::ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting> =
            objc2::runtime::ProtocolObject::from_ref(&*url);
        let arr = NSArray::from_slice(&[obj]);
        if pb.writeObjects(&arr) {
            Ok(())
        } else {
            Err("NSPasteboard writeObjects(NSURL) failed".into())
        }
    })
}

pub fn open_path_in_os(path: &std::path::Path) -> Result<(), String> {
    autoreleasepool(|_| {
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);
        let ws = objc2_app_kit::NSWorkspace::sharedWorkspace();
        if ws.openURL(&url) {
            Ok(())
        } else {
            Err("NSWorkspace openURL failed".into())
        }
    })
}

pub fn reveal_in_file_manager(path: &std::path::Path) -> Result<(), String> {
    autoreleasepool(|_| {
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);
        let arr = NSArray::from_retained_slice(&[url]);
        let ws = objc2_app_kit::NSWorkspace::sharedWorkspace();
        ws.activateFileViewerSelectingURLs(&arr);
        Ok(())
    })
}

pub fn open_external_url(url: &str) -> Result<(), String> {
    autoreleasepool(|_| {
        let ns_str = NSString::from_str(url);
        let Some(ns_url) = NSURL::URLWithString(&ns_str) else {
            return Err("invalid NSURL string".into());
        };
        let ws = objc2_app_kit::NSWorkspace::sharedWorkspace();
        if ws.openURL(&ns_url) {
            Ok(())
        } else {
            Err("NSWorkspace openURL failed".into())
        }
    })
}

fn cg_image_to_pixel_buffer(raw_img: *const CGImage) -> Result<PixelBuffer, CaptureError> {
    // SAFETY: `raw_img` is a valid retained `CGImage` owned by the caller for this synchronous call.
    unsafe {
        let img = &*raw_img;
        let w = CGImage::width(Some(img)) as u32;
        let h = CGImage::height(Some(img)) as u32;
        if w == 0 || h == 0 {
            return Err(CaptureError::InvalidImage(
                "empty CGImage dimensions".into(),
            ));
        }

        let bpp = CGImage::bits_per_pixel(Some(img));
        let alpha_info = CGImage::alpha_info(Some(img));
        let byte_order = CGImage::byte_order_info(Some(img));
        let is_bgra8_le = bpp == 32
            && byte_order == CGImageByteOrderInfo::Order32Little
            && matches!(
                alpha_info,
                CGImageAlphaInfo::PremultipliedFirst
                    | CGImageAlphaInfo::NoneSkipFirst
                    | CGImageAlphaInfo::First
            );

        if is_bgra8_le {
            let bpr = CGImage::bytes_per_row(Some(img));
            let provider = CGImageGetDataProvider(raw_img);
            if !provider.is_null() {
                let data = CGDataProviderCopyData(provider);
                if !data.is_null() {
                    let _data_guard = CfRef(data);
                    let len = CFDataGetLength(data).max(0) as usize;
                    let ptr = CFDataGetBytePtr(data);
                    let row_bytes = (w as usize) * 4;
                    if !ptr.is_null() && len >= row_bytes {
                        let bytes = std::slice::from_raw_parts(ptr, len);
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
                        return PixelBuffer::new(w, h, rgba);
                    }
                }
            }
        }

        // Fallback for 10-bit/16-bit HDR XDR displays or non-BGRA layouts: normalize directly
        // into an 8-bit sRGB RGBA8 `CGBitmapContext`.
        let row_bytes = (w as usize) * 4;
        let mut rgba = vec![0u8; row_bytes * (h as usize)];
        let srgb_space =
            CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).or_else(CGColorSpace::new_device_rgb);
        let bitmap_info =
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::OrderDefault.0;
        let ctx = CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            w as usize,
            h as usize,
            8,
            row_bytes,
            srgb_space.as_deref(),
            bitmap_info,
        )
        .ok_or_else(|| CaptureError::InvalidImage("CGBitmapContextCreate failed".into()))?;

        CGContext::draw_image(
            Some(&ctx),
            NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(f64::from(w), f64::from(h)),
            ),
            Some(img),
        );
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        PixelBuffer::new(w, h, rgba)
    }
}

/// # Safety
/// `dict` must be a valid non-null `NSDictionary` pointer from CoreGraphics window list.
unsafe fn ns_dict_i64(dict: *const c_void, key: &str) -> Option<i64> {
    let ns_key = NSString::from_str(key);
    // SAFETY: Caller passes a valid NSDictionary pointer from CoreGraphics window list.
    unsafe {
        let obj: *mut AnyObject = msg_send![dict.cast::<AnyObject>(), objectForKey: &*ns_key];
        if obj.is_null() {
            return None;
        }
        let val: i64 = msg_send![obj, longLongValue];
        Some(val)
    }
}

/// # Safety
/// `dict` must be a valid non-null `NSDictionary` pointer from CoreGraphics window bounds.
unsafe fn ns_dict_f64(dict: *const c_void, key: &str) -> Option<f64> {
    let ns_key = NSString::from_str(key);
    // SAFETY: Caller passes a valid NSDictionary pointer from CoreGraphics window bounds.
    unsafe {
        let obj: *mut AnyObject = msg_send![dict.cast::<AnyObject>(), objectForKey: &*ns_key];
        if obj.is_null() {
            return None;
        }
        let val: f64 = msg_send![obj, doubleValue];
        Some(val)
    }
}

/// # Safety
/// `dict` must be a valid non-null `NSDictionary` pointer from CoreGraphics window list.
unsafe fn ns_dict_bounds(dict: *const c_void) -> Option<Rect> {
    let ns_key = NSString::from_str("kCGWindowBounds");
    // SAFETY: Caller passes a valid NSDictionary pointer from CoreGraphics window list.
    unsafe {
        let bounds_dict: *mut AnyObject =
            msg_send![dict.cast::<AnyObject>(), objectForKey: &*ns_key];
        if bounds_dict.is_null() {
            return None;
        }
        let ptr = bounds_dict.cast::<c_void>();
        let x = ns_dict_f64(ptr, "X")? as f32;
        let y = ns_dict_f64(ptr, "Y")? as f32;
        let w = ns_dict_f64(ptr, "Width")? as f32;
        let h = ns_dict_f64(ptr, "Height")? as f32;
        Some(Rect::new(x, y, w, h))
    }
}
