use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::time::Duration;

use chrono::Utc;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ProtocolObject};
use objc2::{MainThreadMarker, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy,
    NSAutoresizingMaskOptions, NSEvent, NSPasteboard, NSPasteboardTypeFileURL,
    NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeRTF, NSPasteboardTypeString,
    NSPasteboardTypeTIFF, NSPasteboardWriting, NSRunningApplication, NSScreen, NSView,
    NSWindowCollectionBehavior, NSWorkspace,
};
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventTapLocation};
use objc2_foundation::{NSArray, NSData, NSString, NSURL};
use raw_window_handle::RawWindowHandle;

use snipark_application::{
    ClipboardWritePayload, ClipboardWriteReceipt, PasteResult, PlatformClipboardBridge,
    TargetWindowContext,
};
use snipark_domain::{
    ClipboardSnapshot, DisplayWorkArea, FileRef, GlassEngine, GlassSettings, Point, Rect,
    Representation, SourceApp, SourceConfidence, SourceMethod,
};

use crate::{ListenerEvent, classify_target_input_kind};

use std::ffi::c_void;
use std::os::raw::c_char;

// macOS ApplicationServices Accessibility & CoreFoundation FFI
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> *const c_void;
    fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout_in_seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: *const c_void,
        parameterized_attribute: *const c_void,
        parameter: *const c_void,
        result: *mut *const c_void,
    ) -> i32;
    fn AXValueCreate(value_type: i32, value_ptr: *const c_void) -> *const c_void;
    fn AXValueGetValue(value: *const c_void, value_type: i32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
}

const K_AX_ERROR_SUCCESS: i32 = 0;
const K_AX_VALUE_CGRECT_TYPE: i32 = 3;
const K_AX_VALUE_CF_RANGE_TYPE: i32 = 4;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const AX_TIMEOUT_SECS: f32 = 0.15;

#[repr(C)]
#[derive(Default)]
struct AxCgRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct CfRange {
    location: isize,
    length: isize,
}

struct CfRef(*const c_void);

impl Drop for CfRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `CfRef` exclusively owns a retained non-null CoreFoundation/AX object.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_str(cstr: &std::ffi::CStr) -> Option<CfRef> {
    // SAFETY: `cstr` is a valid NUL-terminated UTF-8 static literal.
    let ptr = unsafe {
        CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8)
    };
    (!ptr.is_null()).then_some(CfRef(ptr))
}

fn normalize_caret_rect(x: f64, y: f64, width: f64, height: f64) -> Option<Rect> {
    let r = Rect::new(x as f32, y as f32, width as f32, height as f32);
    let finite = r.origin.x.is_finite()
        && r.origin.y.is_finite()
        && r.size.width.is_finite()
        && r.size.height.is_finite();
    if !finite
        || r.size.width < 0.0
        || r.size.height < 0.0
        || (r.size.width < 1.0 && r.size.height < 1.0)
        || (r.origin.x == 0.0 && r.origin.y == 0.0 && r.size.height <= 1.0)
    {
        return None;
    }
    Some(Rect::new(
        r.origin.x,
        r.origin.y,
        r.size.width.max(2.0),
        r.size.height.max(16.0),
    ))
}

fn copy_ax_bounds_for_param(
    focused: *const c_void,
    attr_bounds: *const c_void,
    param: *const c_void,
) -> Option<Rect> {
    let mut bounds_ptr: *const c_void = std::ptr::null();
    // SAFETY: `focused`, `attr_bounds`, and `param` are valid CF objects; success transfers ownership to `bounds`.
    if unsafe {
        AXUIElementCopyParameterizedAttributeValue(focused, attr_bounds, param, &mut bounds_ptr)
    } != K_AX_ERROR_SUCCESS
        || bounds_ptr.is_null()
    {
        return None;
    }
    let bounds = CfRef(bounds_ptr);
    let mut rect = AxCgRect::default();
    // SAFETY: `rect` has exact C ABI layout matching `CGRect` (four `f64` fields on 64-bit macOS).
    let ok = unsafe {
        AXValueGetValue(
            bounds.0,
            K_AX_VALUE_CGRECT_TYPE,
            (&mut rect as *mut AxCgRect).cast::<c_void>(),
        )
    };
    if !ok {
        return None;
    }
    normalize_caret_rect(rect.x, rect.y, rect.width, rect.height)
}

fn expanded_range_bounds(
    focused: *const c_void,
    attr_bounds: *const c_void,
    range_val: *const c_void,
) -> Option<Rect> {
    let mut sel = CfRange::default();
    // SAFETY: `sel` has exact C ABI layout matching `CFRange` (`location`, `length` as `CFIndex`/`isize`).
    let ok = unsafe {
        AXValueGetValue(
            range_val,
            K_AX_VALUE_CF_RANGE_TYPE,
            (&mut sel as *mut CfRange).cast::<c_void>(),
        )
    };
    if !ok || sel.location < 0 || sel.length != 0 {
        return None;
    }

    // Try character immediately before caret (trailing edge), then character after caret (leading edge).
    let candidates: [(isize, bool); 2] = [
        (sel.location.saturating_sub(1), sel.location > 0),
        (sel.location, false),
    ];
    for (idx, (loc, trailing_edge)) in candidates.into_iter().enumerate() {
        if idx == 0 && sel.location == 0 {
            continue;
        }
        let probe = CfRange {
            location: loc,
            length: 1,
        };
        // SAFETY: `probe` is a valid stack `CFRange`; returned AXValue is owned and released by `CfRef`.
        let probe_ptr = unsafe {
            AXValueCreate(
                K_AX_VALUE_CF_RANGE_TYPE,
                (&probe as *const CfRange).cast::<c_void>(),
            )
        };
        if probe_ptr.is_null() {
            continue;
        }
        let probe_ref = CfRef(probe_ptr);
        if let Some(rect) = copy_ax_bounds_for_param(focused, attr_bounds, probe_ref.0) {
            let x = if trailing_edge {
                rect.origin.x + rect.size.width
            } else {
                rect.origin.x
            };
            return Some(Rect::new(x, rect.origin.y, 2.0, rect.size.height));
        }
    }
    None
}

/// Reads the focused text input caret rectangle via macOS Accessibility API (`AXBoundsForRange`,
/// collapsed single-character expansion, and WebKit `AXBoundsForTextMarkerRange` fallback).
/// AX coordinates use a top-left global display origin in logical points, matching `current_displays()`.
fn focused_caret_rect() -> Option<Rect> {
    // SAFETY: Pure read-only Accessibility trust check; returns immediately if denied.
    if !unsafe { AXIsProcessTrusted() } {
        return None;
    }

    let attr_focused = cf_str(c"AXFocusedUIElement")?;
    let attr_range = cf_str(c"AXSelectedTextRange")?;
    let attr_bounds = cf_str(c"AXBoundsForRange")?;

    // SAFETY: Caller owns the returned system-wide AXUIElement and releases it via `CfRef`.
    let sys_ptr = unsafe { AXUIElementCreateSystemWide() };
    if sys_ptr.is_null() {
        return None;
    }
    let sys = CfRef(sys_ptr);
    // Keep hotkey open responsive even if a foreground app's AX server hangs.
    // SAFETY: `sys.0` is a live AXUIElementRef.
    unsafe {
        let _ = AXUIElementSetMessagingTimeout(sys.0, AX_TIMEOUT_SECS);
    }

    let mut focused_ptr: *const c_void = std::ptr::null();
    // SAFETY: `sys.0` and `attr_focused.0` are valid CF objects; success transfers ownership to `focused`.
    if unsafe { AXUIElementCopyAttributeValue(sys.0, attr_focused.0, &mut focused_ptr) }
        != K_AX_ERROR_SUCCESS
        || focused_ptr.is_null()
    {
        return None;
    }
    let focused = CfRef(focused_ptr);
    // SAFETY: `focused.0` is a live AXUIElementRef.
    unsafe {
        let _ = AXUIElementSetMessagingTimeout(focused.0, AX_TIMEOUT_SECS);
    }

    let mut range_ptr: *const c_void = std::ptr::null();
    // SAFETY: `focused.0` and `attr_range.0` are valid CF objects; success transfers ownership to `range`.
    if unsafe { AXUIElementCopyAttributeValue(focused.0, attr_range.0, &mut range_ptr) }
        == K_AX_ERROR_SUCCESS
        && !range_ptr.is_null()
    {
        let range = CfRef(range_ptr);
        if let Some(rect) = copy_ax_bounds_for_param(focused.0, attr_bounds.0, range.0) {
            return Some(rect);
        }
        if let Some(rect) = expanded_range_bounds(focused.0, attr_bounds.0, range.0) {
            return Some(rect);
        }
    }

    // Fallback for WebKit / Apple Mail / Safari / Notes editable `AXWebArea` nodes.
    let attr_marker_range = cf_str(c"AXSelectedTextMarkerRange")?;
    let attr_marker_bounds = cf_str(c"AXBoundsForTextMarkerRange")?;
    let mut marker_ptr: *const c_void = std::ptr::null();
    // SAFETY: `focused.0` and `attr_marker_range.0` are valid CF objects; success transfers ownership to `marker`.
    if unsafe { AXUIElementCopyAttributeValue(focused.0, attr_marker_range.0, &mut marker_ptr) }
        == K_AX_ERROR_SUCCESS
        && !marker_ptr.is_null()
    {
        let marker = CfRef(marker_ptr);
        if let Some(rect) = copy_ax_bounds_for_param(focused.0, attr_marker_bounds.0, marker.0) {
            return Some(rect);
        }
    }

    None
}

/// Releases freed idle allocator heap pages back to macOS when no windows are visible.
pub fn trim_idle_working_set() {
    // SAFETY: Passing NULL requests pressure relief across all malloc zones in this process.
    unsafe {
        let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

const NSPOPUP_MENU_WINDOW_LEVEL: isize = 101;

#[derive(Default)]
pub struct MacosPlatformBridge;

impl MacosPlatformBridge {
    pub fn new() -> Self {
        Self
    }
}

impl PlatformClipboardBridge for MacosPlatformBridge {
    fn write_clipboard(
        &self,
        payload: &ClipboardWritePayload,
        plain_only: bool,
    ) -> Result<ClipboardWriteReceipt, String> {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();

        let mut wrote_files = false;
        if !plain_only && let Some(paths) = &payload.file_paths {
            let writers: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
                .iter()
                .filter(|p| !p.trim().is_empty())
                .map(|p| {
                    let ns_path = NSString::from_str(p);
                    let url = NSURL::fileURLWithPath(&ns_path);
                    ProtocolObject::from_retained(url)
                })
                .collect();
            if !writers.is_empty() {
                let arr = NSArray::from_retained_slice(&writers);
                wrote_files = pb.writeObjects(&arr);
            }
        }

        // If `writeObjects` already initialized pasteboard item(s), explicitly add any extra
        // representations (e.g. PNG/TIFF alongside file URL for Finder) before setting their data.
        if wrote_files {
            // SAFETY: Static AppKit pasteboard type constants.
            let mut extra_types = Vec::new();
            unsafe {
                if payload.plain_text.is_some() {
                    extra_types.push(NSPasteboardTypeString);
                }
                if !plain_only && payload.html.is_some() {
                    extra_types.push(NSPasteboardTypeHTML);
                }
                if !plain_only && payload.rtf.is_some() {
                    extra_types.push(NSPasteboardTypeRTF);
                }
                if !plain_only && payload.image_png.is_some() {
                    extra_types.push(NSPasteboardTypePNG);
                    extra_types.push(NSPasteboardTypeTIFF);
                }
                if !extra_types.is_empty() {
                    let types_arr = NSArray::from_slice(&extra_types);
                    let _ = pb.addTypes_owner(&types_arr, None);
                }
            }
        }

        if let Some(text) = &payload.plain_text {
            let ns_text = NSString::from_str(text);
            // SAFETY: `NSPasteboardTypeString` is a valid static AppKit pasteboard type.
            let ok = unsafe { pb.setString_forType(&ns_text, NSPasteboardTypeString) };
            if !ok && !wrote_files {
                return Err("NSPasteboard setString_forType failed".into());
            }
        }

        if !plain_only && let Some(html) = &payload.html {
            let ns_html = NSString::from_str(html);
            // SAFETY: `NSPasteboardTypeHTML` is a valid static AppKit pasteboard type.
            let _ = unsafe { pb.setString_forType(&ns_html, NSPasteboardTypeHTML) };
        }

        if !plain_only && let Some(rtf) = &payload.rtf {
            let ns_rtf = NSString::from_str(rtf);
            // SAFETY: `NSPasteboardTypeRTF` is a valid static AppKit pasteboard type.
            let _ = unsafe { pb.setString_forType(&ns_rtf, NSPasteboardTypeRTF) };
        }

        if !plain_only && let Some(png) = &payload.image_png {
            let data = NSData::with_bytes(png);
            // SAFETY: `NSPasteboardTypePNG` is a valid static AppKit pasteboard type.
            let _ = unsafe { pb.setData_forType(Some(&data), NSPasteboardTypePNG) };

            // Also write TIFF for native AppKit rich-text / Notes / Office compatibility
            if let Ok(img) = image::load_from_memory(png) {
                let mut tiff = Vec::new();
                if img
                    .write_to(
                        &mut std::io::Cursor::new(&mut tiff),
                        image::ImageFormat::Tiff,
                    )
                    .is_ok()
                {
                    let tiff_data = NSData::with_bytes(&tiff);
                    // SAFETY: `NSPasteboardTypeTIFF` is a valid static AppKit pasteboard type.
                    let _ = unsafe { pb.setData_forType(Some(&tiff_data), NSPasteboardTypeTIFF) };
                }
            }
        }

        let seq = pb.changeCount().max(0) as u64;
        Ok(ClipboardWriteReceipt {
            operation_token: payload.operation_token.clone(),
            sequence_number: Some(seq),
        })
    }

    fn paste_into_target(&self, expected_target: Option<&TargetWindowContext>) -> PasteResult {
        let Some(target) = expected_target else {
            return PasteResult::CopiedOnlyFallback("no verified target app".into());
        };

        // SAFETY: `AXIsProcessTrusted` is a pure read-only Accessibility permission query.
        if !unsafe { AXIsProcessTrusted() } {
            return PasteResult::CopiedOnlyFallback(
                "Accessibility permission not granted; manual Cmd+V required".into(),
            );
        }

        let _ = self.restore_target_focus(Some(target));
        std::thread::sleep(Duration::from_millis(45));

        // Verify target app actually regained frontmost focus before injecting Cmd+V (Q10)
        let ws = NSWorkspace::sharedWorkspace();
        let current_pid = ws
            .frontmostApplication()
            .map(|a| a.processIdentifier() as u32);
        if current_pid != Some(target.process_id) {
            return PasteResult::CopiedOnlyFallback("target application focus changed".into());
        }

        // Keycode 9 is 'V' on ANSI macOS layouts; post Cmd+V down/up
        let Some(key_down) = CGEvent::new_keyboard_event(None, 9, true) else {
            return PasteResult::CopiedOnlyFallback("failed to create CGEvent key_down".into());
        };
        let Some(key_up) = CGEvent::new_keyboard_event(None, 9, false) else {
            return PasteResult::CopiedOnlyFallback("failed to create CGEvent key_up".into());
        };
        CGEvent::set_flags(Some(&key_down), CGEventFlags::MaskCommand);
        CGEvent::set_flags(Some(&key_up), CGEventFlags::MaskCommand);
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&key_down));
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&key_up));
        PasteResult::Pasted
    }

    fn restore_target_focus(&self, expected_target: Option<&TargetWindowContext>) -> bool {
        let Some(target) = expected_target else {
            return false;
        };
        if let Some(app) =
            NSRunningApplication::runningApplicationWithProcessIdentifier(target.process_id as i32)
        {
            #[allow(deprecated)]
            return app
                .activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        }
        false
    }

    fn capture_target_context(&self) -> Option<TargetWindowContext> {
        let ws = NSWorkspace::sharedWorkspace();
        let app = ws.frontmostApplication()?;
        let pid = app.processIdentifier() as u32;
        if pid == std::process::id() {
            return None;
        }
        let name = app.localizedName().map(|n| n.to_string());
        let input_kind =
            classify_target_input_kind(name.as_deref(), None, None, None, None, None, false, false);
        Some(TargetWindowContext {
            window_token: u64::from(pid),
            process_id: pid,
            app_name: name,
            focus_child_token: None,
            input_kind,
        })
    }

    fn current_displays(&self) -> Vec<DisplayWorkArea> {
        let Some(mtm) = MainThreadMarker::new() else {
            return vec![default_display()];
        };
        let screens = NSScreen::screens(mtm);
        if screens.is_empty() {
            return vec![default_display()];
        }
        let primary_height = screens
            .firstObject()
            .map(|s| s.frame().size.height)
            .unwrap_or(900.0);

        let mut out = Vec::new();
        for (idx, screen) in screens.iter().enumerate() {
            let vis = screen.visibleFrame();
            // Convert AppKit bottom-left origin into unified top-left logical coordinates
            let top_y = primary_height - (vis.origin.y + vis.size.height);
            out.push(DisplayWorkArea {
                id: format!("screen-{idx}"),
                work_area: Rect::new(
                    vis.origin.x as f32,
                    top_y as f32,
                    vis.size.width as f32,
                    vis.size.height as f32,
                ),
                scale_factor: screen.backingScaleFactor() as f32,
                is_primary: idx == 0,
            });
        }
        out
    }

    fn caret_or_cursor_anchor(&self) -> (Option<Rect>, Option<Point>) {
        let caret = focused_caret_rect();
        let loc = NSEvent::mouseLocation();
        let primary_height = MainThreadMarker::new()
            .and_then(|mtm| NSScreen::screens(mtm).firstObject())
            .map(|s| s.frame().size.height)
            .unwrap_or(900.0);
        let cursor = Point {
            x: loc.x as f32,
            y: (primary_height - loc.y) as f32,
        };
        (caret, Some(cursor))
    }

    fn apply_launch_at_login(&self, enabled: bool) -> Result<(), String> {
        let Some(home) = std::env::var_os("HOME") else {
            return Err("HOME environment variable unset".into());
        };
        let agent_dir = Path::new(&home).join("Library/LaunchAgents");
        let plist_path = agent_dir.join("io.github.rainvice.snipark.plist");
        if !enabled {
            if plist_path.exists() {
                let _ = fs::remove_file(&plist_path);
            }
            return Ok(());
        }
        fs::create_dir_all(&agent_dir).map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>io.github.rainvice.snipark</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#,
            exe.display()
        );
        fs::write(&plist_path, plist).map_err(|e| e.to_string())
    }
}

/// P07: Hides Dock icon on macOS so Snipark runs as a pure menu-bar accessory utility.
pub fn configure_accessory_app() {
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
}

/// Runtime detection of Apple's macOS 26+ native Liquid Glass view (`NSGlassEffectView`).
pub fn has_native_liquid_glass() -> bool {
    AnyClass::get(c"NSGlassEffectView").is_some()
}

/// P09: Configures the GPUI NSWindow to float directly over native macOS fullscreen Spaces,
/// applies smooth rounded corners on the backing layer, and attaches native `NSGlassEffectView`
/// on macOS 26+ when Liquid Glass is enabled (falling back cleanly to GPUI's `NSVisualEffectView`
/// on macOS <= 15 with zero Screen Recording permission prompts).
pub fn configure_floating_window(raw: RawWindowHandle, is_bubble: bool, glass: &GlassSettings) {
    let RawWindowHandle::AppKit(handle) = raw else {
        return;
    };
    let ns_view_ptr = handle.ns_view.as_ptr().cast::<NSView>();
    if ns_view_ptr.is_null() {
        return;
    }
    let corner_radius: f64 = if is_bubble { 18.0 } else { 22.0 };
    // SAFETY: `ns_view` is a live AppKit NSView owned by GPUI's window on the main thread.
    unsafe {
        let ns_view = &*ns_view_ptr;
        if let Some(window) = ns_view.window() {
            window.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            window.setLevel(NSPOPUP_MENU_WINDOW_LEVEL);
            window.setHidesOnDeactivate(false);
            window.setHasShadow(true);

            if let Some(content_view) = window.contentView() {
                content_view.setWantsLayer(true);
                let layer: *mut AnyObject = msg_send![&*content_view, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setCornerRadius: corner_radius];
                    let _: () = msg_send![layer, setMasksToBounds: Bool::YES];
                }

                // Attach or detach real macOS 26+ native NSGlassEffectView behind GPUI's Metal surface.
                if let Some(glass_cls) = AnyClass::get(c"NSGlassEffectView") {
                    let subviews = content_view.subviews();
                    let mut existing: *mut AnyObject = std::ptr::null_mut();
                    for idx in 0..subviews.count() {
                        let sub = subviews.objectAtIndex(idx);
                        let sub_ptr: *const AnyObject = (&*sub as *const NSView).cast();
                        let is_kind: Bool = msg_send![sub_ptr, isKindOfClass: glass_cls];
                        if is_kind == Bool::YES {
                            existing = sub_ptr as *mut AnyObject;
                            break;
                        }
                    }

                    if glass.engine == GlassEngine::Solid {
                        if !existing.is_null() {
                            let _: () = msg_send![existing, removeFromSuperview];
                        }
                    } else {
                        let style: isize = if glass.core_legibility >= 45 { 0 } else { 1 };
                        if existing.is_null() {
                            let frame = content_view.bounds();
                            let glass_view: *mut AnyObject = msg_send![glass_cls, alloc];
                            let glass_view: *mut AnyObject =
                                msg_send![glass_view, initWithFrame: frame];
                            if !glass_view.is_null() {
                                let mask = NSAutoresizingMaskOptions::ViewWidthSizable
                                    | NSAutoresizingMaskOptions::ViewHeightSizable;
                                let _: () = msg_send![glass_view, setAutoresizingMask: mask];
                                let _: () = msg_send![glass_view, setCornerRadius: corner_radius];
                                let _: () = msg_send![glass_view, setStyle: style];
                                let _: () = msg_send![
                                    &*content_view,
                                    addSubview: glass_view,
                                    positioned: -1isize,
                                    relativeTo: std::ptr::null_mut::<AnyObject>()
                                ];
                                let _: () = msg_send![glass_view, release];
                            }
                        } else {
                            let _: () = msg_send![existing, setCornerRadius: corner_radius];
                            let _: () = msg_send![existing, setStyle: style];
                        }
                    }
                }
            }
        }
    }
}

pub fn configure_settings_window(raw: RawWindowHandle, is_glass: bool, _is_dark: bool) {
    let RawWindowHandle::AppKit(handle) = raw else {
        return;
    };
    let ns_view_ptr = handle.ns_view.as_ptr().cast::<NSView>();
    if ns_view_ptr.is_null() {
        return;
    }
    // SAFETY: `ns_view` is a live AppKit NSView owned by GPUI's window on the main thread.
    unsafe {
        let ns_view = &*ns_view_ptr;
        if let Some(window) = ns_view.window()
            && let Some(content_view) = window.contentView()
            && let Some(glass_cls) = AnyClass::get(c"NSGlassEffectView")
        {
            let subviews = content_view.subviews();
            let mut existing: *mut AnyObject = std::ptr::null_mut();
            for idx in 0..subviews.count() {
                let sub = subviews.objectAtIndex(idx);
                let sub_ptr: *const AnyObject = (&*sub as *const NSView).cast();
                let is_kind: Bool = msg_send![sub_ptr, isKindOfClass: glass_cls];
                if is_kind == Bool::YES {
                    existing = sub_ptr as *mut AnyObject;
                    break;
                }
            }

            if !is_glass {
                if !existing.is_null() {
                    let _: () = msg_send![existing, removeFromSuperview];
                }
            } else if existing.is_null() {
                let frame = content_view.bounds();
                let glass_view: *mut AnyObject = msg_send![glass_cls, alloc];
                let glass_view: *mut AnyObject = msg_send![glass_view, initWithFrame: frame];
                if !glass_view.is_null() {
                    let mask = NSAutoresizingMaskOptions::ViewWidthSizable
                        | NSAutoresizingMaskOptions::ViewHeightSizable;
                    let _: () = msg_send![glass_view, setAutoresizingMask: mask];
                    let _: () = msg_send![glass_view, setCornerRadius: 16.0f64];
                    let _: () = msg_send![glass_view, setStyle: 0isize];
                    let _: () = msg_send![
                        &*content_view,
                        addSubview: glass_view,
                        positioned: -1isize,
                        relativeTo: std::ptr::null_mut::<AnyObject>()
                    ];
                    let _: () = msg_send![glass_view, release];
                }
            }
        }
    }
}

pub fn force_activate_floating_window(raw: RawWindowHandle) -> bool {
    let RawWindowHandle::AppKit(handle) = raw else {
        return false;
    };
    let ns_view_ptr = handle.ns_view.as_ptr().cast::<NSView>();
    if ns_view_ptr.is_null() {
        return false;
    }
    // SAFETY: `ns_view` is a live AppKit NSView owned by GPUI's window on the main thread.
    let ns_view = unsafe { &*ns_view_ptr };
    if let Some(window) = ns_view.window() {
        window.orderFrontRegardless();
        window.makeKeyAndOrderFront(None);
        return true;
    }
    false
}

pub fn native_window_token(raw: RawWindowHandle) -> Option<usize> {
    let RawWindowHandle::AppKit(handle) = raw else {
        return None;
    };
    let ns_view_ptr = handle.ns_view.as_ptr().cast::<NSView>();
    if ns_view_ptr.is_null() {
        return None;
    }
    // SAFETY: `ns_view` is a live AppKit NSView owned by GPUI's window on the main thread;
    // the returned integer address is only compared against AppKit's live `keyWindow` pointer.
    let ns_view = unsafe { &*ns_view_ptr };
    ns_view
        .window()
        .map(|w| objc2::rc::Retained::as_ptr(&w) as usize)
}

pub fn is_any_floating_window_foreground(tokens: &[usize]) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return true;
    };
    let app = NSApplication::sharedApplication(mtm);
    if !app.isActive() {
        return false;
    }
    let Some(key_win) = app.keyWindow() else {
        return false;
    };
    let key_ptr = objc2::rc::Retained::as_ptr(&key_win) as usize;
    tokens.contains(&key_ptr)
}

pub fn spawn_clipboard_listener(
    tx: SyncSender<ListenerEvent>,
    stop_flag: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("snipark-mac-clipboard".into())
        .spawn(move || {
            let pb = NSPasteboard::generalPasteboard();
            let mut last_count = pb.changeCount();

            while !stop_flag.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                let current = pb.changeCount();
                if current == last_count {
                    continue;
                }
                last_count = current;
                if let Some(snap) = read_macos_pasteboard(&pb, current)
                    && tx.try_send(ListenerEvent::Snapshot(snap)).is_ok()
                {
                    wake();
                }
            }
        })
        .unwrap_or_else(|_| std::thread::spawn(|| {}))
}

fn read_macos_pasteboard(pb: &NSPasteboard, change_count: isize) -> Option<ClipboardSnapshot> {
    let type_names: Vec<String> = pb
        .types()
        .map(|arr| arr.iter().map(|t| t.to_string()).collect())
        .unwrap_or_default();

    let is_sensitive = type_names.iter().any(|t| {
        t == "org.nspasteboard.ConcealedType"
            || t == "org.nspasteboard.AutoGeneratedType"
            || t == "org.nspasteboard.TransientType"
            || t == "com.agilebits.onepassword"
    });

    let (source_app, source_method, source_confidence) = detect_macos_source(pb);

    let mut reps = Vec::new();

    // Priority 1: File URL
    // SAFETY: Static AppKit pasteboard type constants.
    unsafe {
        if let Some(file_url_str) = pb.stringForType(NSPasteboardTypeFileURL) {
            let raw = file_url_str.to_string();
            let ns_url = NSURL::URLWithString(&NSString::from_str(&raw));
            let path = ns_url
                .and_then(|u| u.path())
                .map(|p| p.to_string())
                .unwrap_or(raw);
            let name = Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&path)
                .to_string();
            reps.push(Representation::file_list(vec![FileRef { path, name }]));
        }

        // Priority 2: Single lossless image (PNG first, fallback TIFF -> PNG)
        if reps.is_empty() {
            if let Some(png_data) = pb.dataForType(NSPasteboardTypePNG) {
                let bytes = png_data.to_vec();
                if !bytes.is_empty() {
                    reps.push(Representation::image_bytes(bytes, 0, 0, "image/png"));
                }
            } else if let Some(tiff_data) = pb.dataForType(NSPasteboardTypeTIFF) {
                let raw = tiff_data.to_vec();
                if let Ok(img) = image::load_from_memory(&raw) {
                    let mut png = Vec::new();
                    if img
                        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                        .is_ok()
                    {
                        reps.push(Representation::image_bytes(
                            png,
                            img.width(),
                            img.height(),
                            "image/png",
                        ));
                    }
                }
            }
        }

        // Priority 3: UTF-8 string + optional HTML/RTF
        if reps.is_empty()
            && let Some(text) = pb.stringForType(NSPasteboardTypeString)
        {
            reps.push(Representation::plain_text(text.to_string()));
            if let Some(html) = pb.stringForType(NSPasteboardTypeHTML) {
                reps.push(Representation::html(html.to_string()));
            }
            if let Some(rtf) = pb.stringForType(NSPasteboardTypeRTF) {
                reps.push(Representation::rtf(rtf.to_string()));
            }
        }
    }

    // Discard torn read if changeCount mutated mid-read
    if pb.changeCount() != change_count || reps.is_empty() {
        return None;
    }

    Some(ClipboardSnapshot {
        representations: reps,
        captured_at: Utc::now(),
        source_app,
        source_method,
        source_confidence,
        is_sensitive,
        operation_token: None,
        sequence_number: Some(change_count.max(0) as u64),
    })
}

fn detect_macos_source(pb: &NSPasteboard) -> (Option<SourceApp>, SourceMethod, SourceConfidence) {
    let source_type = NSString::from_str("org.nspasteboard.source");
    if let Some(declared) = pb.stringForType(&source_type) {
        let bundle_id = declared.to_string();
        if !bundle_id.trim().is_empty() {
            let short = bundle_id
                .rsplit('.')
                .next()
                .unwrap_or(&bundle_id)
                .to_string();
            return (
                Some(SourceApp {
                    app_key: bundle_id,
                    display_name: short,
                    icon_key: None,
                }),
                SourceMethod::PasteboardDeclared,
                SourceConfidence::Exact,
            );
        }
    }

    let ws = NSWorkspace::sharedWorkspace();
    if let Some(app) = ws.frontmostApplication() {
        let bundle = app
            .bundleIdentifier()
            .map(|b| b.to_string())
            .unwrap_or_else(|| format!("pid:{}", app.processIdentifier()));
        let name = app
            .localizedName()
            .map(|n| n.to_string())
            .unwrap_or_else(|| bundle.clone());
        return (
            Some(SourceApp {
                app_key: bundle,
                display_name: name,
                icon_key: None,
            }),
            SourceMethod::ForegroundWindow,
            SourceConfidence::Inferred,
        );
    }

    (None, SourceMethod::Unknown, SourceConfidence::Unknown)
}

fn default_display() -> DisplayWorkArea {
    DisplayWorkArea {
        id: "primary".into(),
        work_area: Rect::new(0.0, 25.0, 1440.0, 875.0),
        scale_factor: 2.0,
        is_primary: true,
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_caret_rect;

    #[test]
    fn normalize_caret_rect_filters_degenerate_and_clamps_minimum_size() {
        assert_eq!(normalize_caret_rect(0.0, 0.0, 0.0, 0.0), None);
        assert_eq!(normalize_caret_rect(0.0, 0.0, 2.0, 0.5), None);
        assert_eq!(normalize_caret_rect(f64::NAN, 10.0, 2.0, 14.0), None);
        assert_eq!(
            normalize_caret_rect(120.0, 240.0, 0.0, 12.0),
            Some(super::Rect::new(120.0, 240.0, 2.0, 16.0))
        );
        assert_eq!(
            normalize_caret_rect(120.0, 240.0, 8.0, 22.0),
            Some(super::Rect::new(120.0, 240.0, 8.0, 22.0))
        );
    }
}
