use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::time::Duration;

use chrono::Utc;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool, ProtocolObject};
use objc2::{MainThreadMarker, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertStyle, NSApplication, NSApplicationActivationOptions,
    NSApplicationActivationPolicy, NSAutoresizingMaskOptions, NSEvent, NSPasteboard,
    NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeHTML, NSPasteboardTypePNG,
    NSPasteboardTypeRTF, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
    NSRunningApplication, NSScreen, NSView, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
};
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

use crate::macos_common::{
    AXUIElementCopyAttributeValue, AXUIElementCopyParameterizedAttributeValue,
    AXUIElementCreateSystemWide, AXUIElementSetMessagingTimeout, AXValueCreate, AXValueGetValue,
    CfRange, CfRef, CgRect, K_AX_ERROR_SUCCESS, K_AX_VALUE_CF_RANGE_TYPE, K_AX_VALUE_CGRECT_TYPE,
    NSPOPUP_MENU_WINDOW_LEVEL, SNIPARK_OP_TOKEN_PASTEBOARD_TYPE, activate_app_and_window, cf_str,
    nswindow_from_raw, position_nswindow_logical, primary_screen_height, with_nswindow_and_view,
};
pub(crate) use crate::macos_common::{
    has_accessibility_permission, open_accessibility_settings, request_accessibility_permission,
};
use crate::{ListenerEvent, TargetMetadata, classify_target_input_kind, png_header_dimensions};

const AX_TIMEOUT_SECS: f32 = 0.15;

// SAFETY: Standard macOS libSystem malloc pressure-relief C ABI symbol.
unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
}

/// Attaches, updates, or detaches macOS 26+ native `NSGlassEffectView` behind GPUI's Metal surface.
fn sync_ns_glass_effect_view(
    content_view: &NSView,
    is_glass: bool,
    corner_radius: f64,
    style: isize,
) {
    let Some(glass_cls) = AnyClass::get(c"NSGlassEffectView") else {
        return;
    };
    let subviews = content_view.subviews();
    let mut existing: *mut AnyObject = std::ptr::null_mut();
    for idx in 0..subviews.count() {
        let sub = subviews.objectAtIndex(idx);
        let sub_ptr: *const AnyObject = Retained::as_ptr(&sub).cast();
        // SAFETY: `sub_ptr` is a live `NSView` subview and `glass_cls` is a valid runtime class.
        let is_kind: Bool = unsafe { msg_send![sub_ptr, isKindOfClass: glass_cls] };
        if is_kind == Bool::YES {
            existing = sub_ptr.cast_mut();
            break;
        }
    }

    if !is_glass {
        if !existing.is_null() {
            // SAFETY: `existing` is a live `NSGlassEffectView` subview of `content_view`.
            unsafe {
                let _: () = msg_send![existing, removeFromSuperview];
            }
        }
        return;
    }

    if existing.is_null() {
        let frame = content_view.bounds();
        // SAFETY: `glass_cls` is verified `NSGlassEffectView`; we init, configure, add as bottom
        // subview (`NSWindowOrderingMode::Below = -1`), and balance our +1 `alloc` ownership.
        unsafe {
            let glass_view: *mut AnyObject = msg_send![glass_cls, alloc];
            let glass_view: *mut AnyObject = msg_send![glass_view, initWithFrame: frame];
            if !glass_view.is_null() {
                let mask = NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable;
                let _: () = msg_send![glass_view, setAutoresizingMask: mask];
                let _: () = msg_send![glass_view, setCornerRadius: corner_radius];
                let _: () = msg_send![glass_view, setStyle: style];
                let _: () = msg_send![
                    content_view,
                    addSubview: glass_view,
                    positioned: -1isize,
                    relativeTo: std::ptr::null_mut::<AnyObject>()
                ];
                let _: () = msg_send![glass_view, release];
            }
        }
    } else {
        // SAFETY: `existing` is a live `NSGlassEffectView` subview of `content_view`.
        unsafe {
            let _: () = msg_send![existing, setCornerRadius: corner_radius];
            let _: () = msg_send![existing, setStyle: style];
        }
    }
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
    let mut rect = CgRect::default();
    // SAFETY: `rect` has exact C ABI layout matching `CGRect` (four `f64` fields on 64-bit macOS).
    let ok = unsafe {
        AXValueGetValue(
            bounds.0,
            K_AX_VALUE_CGRECT_TYPE,
            std::ptr::from_mut(&mut rect).cast::<c_void>(),
        )
    };
    if !ok {
        return None;
    }
    normalize_caret_rect(
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    )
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
            std::ptr::from_mut(&mut sel).cast::<c_void>(),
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
                std::ptr::from_ref(&probe).cast::<c_void>(),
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
    if !has_accessibility_permission() {
        return None;
    }

    let attr_focused = cf_str(c"AXFocusedUIElement")?;
    let attr_range = cf_str(c"AXSelectedTextRange")?;
    let attr_bounds = cf_str(c"AXBoundsForRange")?;

    // SAFETY: Caller owns the returned system-wide `AXUIElementRef` and releases it via `CfRef`.
    let sys_ptr = unsafe { AXUIElementCreateSystemWide() };
    if sys_ptr.is_null() {
        return None;
    }
    let sys = CfRef(sys_ptr);
    // Keep hotkey open responsive even if a foreground app's AX server hangs.
    // SAFETY: `sys.0` is a live `AXUIElementRef`.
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
    // SAFETY: `focused.0` is a live `AXUIElementRef`.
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

pub fn prefers_reduced_motion() -> bool {
    let ws = NSWorkspace::sharedWorkspace();
    // SAFETY: `accessibilityDisplayShouldReduceMotion` is a standard macOS 10.12+ readonly bool
    // property on `NSWorkspace`.
    let reduce: Bool = unsafe { msg_send![&*ws, accessibilityDisplayShouldReduceMotion] };
    reduce == Bool::YES
}

/// Releases freed idle allocator heap pages back to macOS when no windows are visible.
pub fn trim_idle_working_set() {
    // SAFETY: Passing NULL requests pressure relief across all malloc zones in this process.
    unsafe {
        let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn attach_non_file_payload(
    item: &NSPasteboardItem,
    payload: &ClipboardWritePayload,
    tiff_bytes: Option<&[u8]>,
    plain_only: bool,
) {
    // Always tag Snipark's private operation token on item 0 for race-free echo suppression.
    let op_type = NSString::from_str(SNIPARK_OP_TOKEN_PASTEBOARD_TYPE);
    let op_val = NSString::from_str(&payload.operation_token);
    let _ = item.setString_forType(&op_val, &op_type);

    if let Some(text) = &payload.plain_text {
        let ns_text = NSString::from_str(text);
        // SAFETY: `NSPasteboardTypeString` is a valid static AppKit pasteboard type.
        let _ = unsafe { item.setString_forType(&ns_text, NSPasteboardTypeString) };
    }

    if !plain_only && let Some(html) = &payload.html {
        let ns_html = NSString::from_str(html);
        // SAFETY: `NSPasteboardTypeHTML` is a valid static AppKit pasteboard type.
        let _ = unsafe { item.setString_forType(&ns_html, NSPasteboardTypeHTML) };
    }

    if !plain_only && let Some(rtf) = &payload.rtf {
        let ns_rtf = NSString::from_str(rtf);
        // SAFETY: `NSPasteboardTypeRTF` is a valid static AppKit pasteboard type.
        let _ = unsafe { item.setString_forType(&ns_rtf, NSPasteboardTypeRTF) };
    }

    if !plain_only && let Some(png) = &payload.image_png {
        let data = NSData::with_bytes(png);
        // SAFETY: `NSPasteboardTypePNG` is a valid static AppKit pasteboard type.
        let _ = unsafe { item.setData_forType(&data, NSPasteboardTypePNG) };

        if let Some(tiff) = tiff_bytes {
            let tiff_data = NSData::with_bytes(tiff);
            // SAFETY: `NSPasteboardTypeTIFF` is a valid static AppKit pasteboard type.
            let _ = unsafe { item.setData_forType(&tiff_data, NSPasteboardTypeTIFF) };
        }
    }
}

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
        // Prepare TIFF representation BEFORE mutating `NSPasteboard` so the clipboard listener
        // never observes a half-written pasteboard while PNG->TIFF encoding runs.
        let tiff_bytes = if !plain_only && let Some(png) = &payload.image_png {
            image::load_from_memory(png).ok().and_then(|img| {
                let mut tiff = Vec::new();
                img.write_to(
                    &mut std::io::Cursor::new(&mut tiff),
                    image::ImageFormat::Tiff,
                )
                .ok()
                .map(|()| tiff)
            })
        } else {
            None
        };

        autoreleasepool(|_| {
            let mut writers: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = Vec::new();

            if !plain_only && let Some(paths) = &payload.file_paths {
                let valid_paths: Vec<&str> = paths
                    .iter()
                    .map(String::as_str)
                    .filter(|p| !p.trim().is_empty())
                    .collect();
                for (idx, path) in valid_paths.iter().enumerate() {
                    let item = NSPasteboardItem::new();
                    let ns_path = NSString::from_str(path);
                    let url = NSURL::fileURLWithPath(&ns_path);
                    if let Some(url_str) = url.absoluteString() {
                        // SAFETY: `NSPasteboardTypeFileURL` is a valid static AppKit pasteboard type.
                        let _ =
                            unsafe { item.setString_forType(&url_str, NSPasteboardTypeFileURL) };
                    }
                    if idx == 0 {
                        attach_non_file_payload(&item, payload, tiff_bytes.as_deref(), plain_only);
                    }
                    writers.push(ProtocolObject::from_retained(item));
                }
            }

            if writers.is_empty() {
                let item = NSPasteboardItem::new();
                attach_non_file_payload(&item, payload, tiff_bytes.as_deref(), plain_only);
                writers.push(ProtocolObject::from_retained(item));
            }

            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let arr = NSArray::from_retained_slice(&writers);
            if !pb.writeObjects(&arr) {
                return Err("NSPasteboard writeObjects failed".into());
            }

            let seq = pb.changeCount().max(0) as u64;
            Ok(ClipboardWriteReceipt {
                operation_token: payload.operation_token.clone(),
                sequence_number: Some(seq),
            })
        })
    }

    fn paste_into_target(&self, expected_target: Option<&TargetWindowContext>) -> PasteResult {
        let Some(target) = expected_target else {
            return PasteResult::CopiedOnlyFallback("no verified target app".into());
        };

        if !has_accessibility_permission() {
            return PasteResult::CopiedOnlyFallback(
                "Accessibility permission not granted; manual Cmd+V required".into(),
            );
        }

        let _ = self.restore_target_focus(Some(target));

        // Poll briefly (10ms steps up to 150ms) until the target application regains frontmost
        // focus (Q10), returning immediately on fast transitions without hardcoded over-sleeping.
        let ws = NSWorkspace::sharedWorkspace();
        let mut focus_confirmed = false;
        for _ in 0..15 {
            let current_pid = ws
                .frontmostApplication()
                .map(|a| a.processIdentifier() as u32);
            if current_pid == Some(target.process_id) {
                focus_confirmed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !focus_confirmed {
            return PasteResult::CopiedOnlyFallback("target application focus changed".into());
        }

        // Use a dedicated private `CGEventSource` so physically held modifiers (e.g. Shift during
        // `Shift+Enter` or Cmd during `Cmd+1..9`) never contaminate our synthetic `Cmd+V`.
        let source = CGEventSource::new(CGEventSourceStateID::Private);
        // Keycode 9 is 'V' on ANSI macOS layouts; post Cmd+V down/up with clean Command-only flags.
        let Some(key_down) = CGEvent::new_keyboard_event(source.as_deref(), 9, true) else {
            return PasteResult::CopiedOnlyFallback("failed to create CGEvent key_down".into());
        };
        let Some(key_up) = CGEvent::new_keyboard_event(source.as_deref(), 9, false) else {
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
        let bundle_id = app.bundleIdentifier().map(|b| b.to_string());
        let input_kind = classify_target_input_kind(&TargetMetadata {
            process_name: name.as_deref(),
            bundle_id: bundle_id.as_deref(),
            ..Default::default()
        });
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
        let primary_height = primary_screen_height(mtm);
        let screen_number_key = NSString::from_str("NSScreenNumber");

        let mut out = Vec::new();
        for (idx, screen) in screens.iter().enumerate() {
            let vis = screen.visibleFrame();
            // Convert AppKit bottom-left origin into unified top-left logical coordinates
            let top_y = primary_height - (vis.origin.y + vis.size.height);
            let display_id = screen
                .deviceDescription()
                .objectForKey(&screen_number_key)
                .map(|number| {
                    // SAFETY: AppKit `NSScreenNumber` value in `deviceDescription` is an `NSNumber`.
                    let raw: u32 = unsafe { msg_send![&*number, unsignedIntValue] };
                    format!("cgdisplay:{raw}")
                })
                .unwrap_or_else(|| format!("screen-{idx}"));

            out.push(DisplayWorkArea {
                id: display_id,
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
            .map(primary_screen_height)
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
        let escaped_exe = xml_escape(&exe.to_string_lossy());
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>io.github.rainvice.snipark</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped_exe}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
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
/// ensures MainPanel can become active/key (removing `NonactivatingPanel` and restoring GPUI's
/// `NSView` as first responder while keeping `NonactivatingPanel` on PreviewBubbles), disables
/// AppKit's automatic utility pop animation, applies smooth rounded corners on the backing layer,
/// and attaches native `NSGlassEffectView` on macOS 26+ when Liquid Glass is enabled.
pub fn configure_floating_window(raw: RawWindowHandle, is_bubble: bool, glass: &GlassSettings) {
    let corner_radius: f64 = if is_bubble { 18.0 } else { 22.0 };
    let _ = with_nswindow_and_view(raw, |window, view| {
        if !is_bubble {
            let mut mask = window.styleMask();
            if mask.contains(NSWindowStyleMask::NonactivatingPanel) {
                mask.remove(NSWindowStyleMask::NonactivatingPanel);
                window.setStyleMask(mask);
                // Changing `styleMask` resigns first responder in AppKit; restore GPUI's view so
                // keyboard input keeps reaching `MainPanelView` (`gpui_platform_macos/src/window.rs:643-647`).
                let _ = window.makeFirstResponder(Some(view));
            }
        }

        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        window.setLevel(NSPOPUP_MENU_WINDOW_LEVEL);
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.setHidesOnDeactivate(false);
        window.setHasShadow(true);

        if let Some(content_view) = window.contentView() {
            content_view.setWantsLayer(true);
            // SAFETY: `content_view` is a live `NSView` with `wantsLayer = true`.
            unsafe {
                let layer: *mut AnyObject = msg_send![&*content_view, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setCornerRadius: corner_radius];
                    let _: () = msg_send![layer, setMasksToBounds: Bool::YES];
                }
            }
            let style: isize = if glass.core_legibility >= 45 { 0 } else { 1 };
            sync_ns_glass_effect_view(
                &content_view,
                glass.engine != GlassEngine::Solid,
                corner_radius,
                style,
            );
        }
    });
}

pub fn configure_settings_window(raw: RawWindowHandle, is_glass: bool, _is_dark: bool) {
    let Some(window) = nswindow_from_raw(raw) else {
        return;
    };
    // Allow Settings to follow the user to the active Space when summoned instead of jumping back
    // to Desktop Space 1.
    window.setCollectionBehavior(NSWindowCollectionBehavior::MoveToActiveSpace);

    if let Some(content_view) = window.contentView() {
        sync_ns_glass_effect_view(&content_view, is_glass, 16.0, 0);
    }
}

pub fn position_floating_window(raw: RawWindowHandle, logical_bounds: Rect, _scale_factor: f32) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(window) = nswindow_from_raw(raw) else {
        return;
    };
    position_nswindow_logical(&window, logical_bounds, mtm);
}

pub fn native_window_logical_origin(raw: RawWindowHandle) -> Option<(f32, f32)> {
    let mtm = MainThreadMarker::new()?;
    let window = nswindow_from_raw(raw)?;
    let frame = window.frame();
    let primary_h = primary_screen_height(mtm);
    let top_y = primary_h - (frame.origin.y + frame.size.height);
    Some((frame.origin.x as f32, top_y as f32))
}

pub fn force_activate_floating_window(raw: RawWindowHandle) -> bool {
    with_nswindow_and_view(raw, |window, view| {
        activate_app_and_window(window, Some(view), true)
    })
    .unwrap_or(false)
}

pub fn activate_settings_window(raw: RawWindowHandle) {
    let _ = with_nswindow_and_view(raw, |window, view| {
        let _ = activate_app_and_window(window, Some(view), true);
    });
}

pub fn show_fatal_error_dialog(title: &str, message: &str) {
    autoreleasepool(|_| {
        let Some(mtm) = MainThreadMarker::new() else {
            eprintln!("{title}: {message}");
            return;
        };
        let _ = NSApplication::sharedApplication(mtm);
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Critical);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(message));
        let _ = alert.runModal();
    });
}

pub fn reveal_floating_window(raw: RawWindowHandle, activate: bool) -> bool {
    with_nswindow_and_view(raw, |window, view| {
        activate_app_and_window(window, Some(view), activate)
    })
    .unwrap_or(false)
}

pub fn native_window_token(raw: RawWindowHandle) -> Option<usize> {
    nswindow_from_raw(raw).map(|w| Retained::as_ptr(&w) as usize)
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
    let key_ptr = Retained::as_ptr(&key_win) as usize;
    tokens.contains(&key_ptr)
}

pub fn sample_floating_pointer_click(tokens: &[usize], shadow_pad_logical: f32) -> (bool, bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return (false, false);
    };
    let pressed = NSEvent::pressedMouseButtons();
    // Bit 0 = left button, Bit 1 = right button.
    if (pressed & 0x3) == 0 {
        return (false, false);
    }

    let loc = NSEvent::mouseLocation();
    let pad = f64::from(shadow_pad_logical.max(0.0));
    let app = NSApplication::sharedApplication(mtm);
    let windows = app.windows();

    let mut inside_any = false;
    for win in windows.iter() {
        let tok = Retained::as_ptr(&win) as usize;
        if !tokens.contains(&tok) || !win.isVisible() {
            continue;
        }
        let frame = win.frame();
        let left = frame.origin.x + pad;
        let bottom = frame.origin.y + pad;
        let right = frame.origin.x + frame.size.width - pad;
        let top = frame.origin.y + frame.size.height - pad;
        if loc.x >= left && loc.x <= right && loc.y >= bottom && loc.y <= top {
            inside_any = true;
            break;
        }
    }
    (true, !inside_any)
}

pub fn spawn_clipboard_listener(
    tx: SyncSender<ListenerEvent>,
    stop_flag: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("snipark-mac-clipboard".into())
        .spawn(move || {
            let mut last_count =
                autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount());

            while !stop_flag.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(150));
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                // Drain Cocoa autoreleased objects every poll tick on this raw std::thread.
                let snap_opt = autoreleasepool(|_| {
                    let pb = NSPasteboard::generalPasteboard();
                    let current = pb.changeCount();
                    if current == last_count {
                        return None;
                    }
                    last_count = current;
                    read_macos_pasteboard(&pb, current)
                });
                if let Some(snap) = snap_opt
                    && tx.try_send(ListenerEvent::Snapshot(snap)).is_ok()
                {
                    wake();
                }
            }
        })
        .unwrap_or_else(|_| std::thread::spawn(|| {}))
}

fn read_macos_pasteboard(pb: &NSPasteboard, change_count: isize) -> Option<ClipboardSnapshot> {
    let op_token_type = NSString::from_str(SNIPARK_OP_TOKEN_PASTEBOARD_TYPE);
    let operation_token = pb
        .stringForType(&op_token_type)
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty());

    let type_names: Vec<String> = pb
        .types()
        .map(|arr| arr.iter().map(|t| t.to_string()).collect())
        .unwrap_or_default();

    let is_sensitive = type_names.iter().any(|t| {
        t == "org.nspasteboard.ConcealedType"
            || t == "org.nspasteboard.TransientType"
            || t == "org.nspasteboard.AutoGeneratedType"
            || t == "com.agilebits.onepassword"
    });

    let mut reps = Vec::new();

    // Priority 1: Multi-file URLs across all pasteboard items
    if let Some(items) = pb.pasteboardItems() {
        let mut files = Vec::new();
        for item in items.iter() {
            // SAFETY: `NSPasteboardTypeFileURL` is a valid static AppKit pasteboard type.
            if let Some(file_url_str) = unsafe { item.stringForType(NSPasteboardTypeFileURL) } {
                let raw = file_url_str.to_string();
                let ns_url = NSURL::URLWithString(&NSString::from_str(&raw));
                let path = ns_url
                    .and_then(|u| u.path())
                    .map(|p| p.to_string())
                    .unwrap_or(raw);
                if path.trim().is_empty() {
                    continue;
                }
                let name = Path::new(&path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&path)
                    .to_string();
                files.push(FileRef { path, name });
            }
        }
        if !files.is_empty() {
            reps.push(Representation::file_list(files));
        }
    }

    // Priority 2: Single lossless image (PNG first with IHDR dimensions, fallback TIFF -> PNG)
    // SAFETY: Static AppKit pasteboard type constants.
    unsafe {
        if reps.is_empty() {
            if let Some(png_data) = pb.dataForType(NSPasteboardTypePNG) {
                let bytes = png_data.to_vec();
                if !bytes.is_empty() {
                    let (w, h) = png_header_dimensions(&bytes).unwrap_or((0, 0));
                    reps.push(Representation::image_bytes(bytes, w, h, "image/png"));
                }
            } else if let Some(tiff_data) = pb.dataForType(NSPasteboardTypeTIFF) {
                let raw = tiff_data.to_vec();
                if let Ok(img) = image::load_from_memory(&raw) {
                    let (w, h) = (img.width(), img.height());
                    let mut png = Vec::new();
                    if img
                        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                        .is_ok()
                    {
                        reps.push(Representation::image_bytes(png, w, h, "image/png"));
                    }
                }
            }
        }

        // Priority 3: Text + optional HTML / RTF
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

    if reps.is_empty() {
        return None;
    }

    let ws = NSWorkspace::sharedWorkspace();
    let (source_app, source_method, source_confidence) =
        if let Some(app) = ws.frontmostApplication() {
            let bundle = app
                .bundleIdentifier()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let display = app
                .localizedName()
                .map(|n| n.to_string())
                .unwrap_or_else(|| "Unknown".into());
            (
                Some(SourceApp {
                    app_key: if bundle.is_empty() {
                        display.to_lowercase()
                    } else {
                        bundle.to_lowercase()
                    },
                    display_name: display,
                    icon_key: (!bundle.is_empty()).then_some(bundle),
                }),
                SourceMethod::ForegroundWindow,
                SourceConfidence::Inferred,
            )
        } else {
            (None, SourceMethod::Unknown, SourceConfidence::Unknown)
        };

    Some(ClipboardSnapshot {
        representations: reps,
        captured_at: Utc::now(),
        source_app,
        source_method,
        source_confidence,
        is_sensitive,
        operation_token,
        sequence_number: Some(change_count.max(0) as u64),
    })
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
