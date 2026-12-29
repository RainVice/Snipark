//! Shared macOS FFI, CoreFoundation/Accessibility RAII helpers, CoreGraphics multi-monitor
//! geometry, and AppKit window activation primitives shared by `macos_impl` and `macos_capture`.

use std::ffi::{CStr, c_char, c_void};

use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSRunningApplication, NSScreen, NSView,
    NSWindow, NSWorkspace,
};
use objc2_foundation::{
    NSCopying, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use raw_window_handle::RawWindowHandle;
use snipark_capture::PixelRect;
use snipark_domain::Rect;

pub(crate) const K_AX_ERROR_SUCCESS: i32 = 0;
pub(crate) const K_AX_VALUE_CGPOINT_TYPE: i32 = 1;
pub(crate) const K_AX_VALUE_CGSIZE_TYPE: i32 = 2;
pub(crate) const K_AX_VALUE_CGRECT_TYPE: i32 = 3;
pub(crate) const K_AX_VALUE_CF_RANGE_TYPE: i32 = 4;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
pub(crate) const NSPOPUP_MENU_WINDOW_LEVEL: isize = 101;
pub(crate) const SNIPARK_OP_TOKEN_PASTEBOARD_TYPE: &str = "io.github.rainvice.snipark.op-token";

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct CgPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct CgSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct CgRect {
    pub origin: CgPoint,
    pub size: CgSize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct CfRange {
    pub location: isize,
    pub length: isize,
}

// SAFETY: Standard macOS ApplicationServices Accessibility C API symbols.
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    pub(crate) fn AXUIElementCreateSystemWide() -> *const c_void;
    pub(crate) fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    pub(crate) fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout_sec: f32) -> i32;
    pub(crate) fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    pub(crate) fn AXUIElementCopyParameterizedAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        parameter: *const c_void,
        result: *mut *const c_void,
    ) -> i32;
    pub(crate) fn AXValueCreate(value_type: i32, value_ptr: *const c_void) -> *const c_void;
    pub(crate) fn AXValueGetValue(
        value: *const c_void,
        value_type: i32,
        value_ptr: *mut c_void,
    ) -> bool;
}

// SAFETY: Standard macOS CoreFoundation C API symbols.
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    pub(crate) fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
    pub(crate) fn CFArrayGetCount(array: *const c_void) -> isize;
    pub(crate) fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
    pub(crate) fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    pub(crate) fn CFDataGetLength(data: *const c_void) -> isize;
}

// SAFETY: Standard macOS CoreGraphics Display Services C API symbols.
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut u32,
        display_count: *mut u32,
    ) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CgRect;
    fn CGDisplayCopyDisplayMode(display: u32) -> *const c_void;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: *const c_void) -> usize;
    fn CGDisplayModeRelease(mode: *const c_void);
}

/// RAII wrapper releasing any retained CoreFoundation or Accessibility object on drop.
pub(crate) struct CfRef(pub(crate) *const c_void);

impl Drop for CfRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `CfRef` exclusively owns a retained non-null CoreFoundation/AX object.
            unsafe { CFRelease(self.0) };
        }
    }
}

pub(crate) fn cf_str(cstr: &CStr) -> Option<CfRef> {
    // SAFETY: `cstr` is a valid NUL-terminated UTF-8 string literal.
    let ptr = unsafe {
        CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8)
    };
    (!ptr.is_null()).then_some(CfRef(ptr))
}

/// Thread-safe CoreGraphics geometry descriptor for an active macOS display.
/// Uses a non-overlapping virtual pixel coordinate layout (`origin * max_scale`) so mixed-DPI
/// setups (e.g. 2× Retina primary + 1× external) never overlap in virtual pixel space.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MacDisplayGeometry {
    pub display_id: u32,
    pub is_primary: bool,
    pub logical_bounds: Rect,
    pub physical_bounds: PixelRect,
    pub scale_factor: f32,
}

/// Queries the true Retina backing pixel dimensions `(pixel_w, pixel_h)` of `display_id` via
/// `CGDisplayCopyDisplayMode` (unlike `CGDisplayPixelsWide`, which returns logical points!).
fn display_backing_pixels_cg(display_id: u32, logical_w: f64, logical_h: f64) -> (u32, u32) {
    // SAFETY: `CGDisplayCopyDisplayMode` returns an owned `CGDisplayModeRef` (or null) that is
    // unconditionally released via `CGDisplayModeRelease` immediately after reading dimensions.
    unsafe {
        let mode = CGDisplayCopyDisplayMode(display_id);
        if !mode.is_null() {
            let pw = CGDisplayModeGetPixelWidth(mode);
            let ph = CGDisplayModeGetPixelHeight(mode);
            CGDisplayModeRelease(mode);
            if pw > 0 && ph > 0 {
                return (pw as u32, ph as u32);
            }
        }
    }
    (
        logical_w.round().max(1.0) as u32,
        logical_h.round().max(1.0) as u32,
    )
}

/// Enumerates all active displays using thread-safe CoreGraphics APIs (safe on both main and
/// background worker threads, enabling D34 Live Refresh on macOS!).
pub(crate) fn list_active_displays_cg() -> Vec<MacDisplayGeometry> {
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    // SAFETY: `ids` has capacity for 32 `CGDirectDisplayID` entries and `count` is a valid out-ptr.
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    // SAFETY: `CGMainDisplayID` is a thread-safe CoreGraphics query.
    let main_id = unsafe { CGMainDisplayID() };

    let active_ids: Vec<u32> = if err == 0 && count > 0 {
        ids[..(count as usize).min(ids.len())].to_vec()
    } else if main_id != 0 {
        vec![main_id]
    } else {
        Vec::new()
    };

    let mut raw_entries: Vec<(u32, bool, Rect, u32, u32, f32)> =
        Vec::with_capacity(active_ids.len());
    let mut max_scale = 1.0f32;
    for display_id in active_ids {
        // SAFETY: `CGDisplayBounds` returns global top-left logical points for `display_id`.
        let cg = unsafe { CGDisplayBounds(display_id) };
        if cg.size.width < 1.0 || cg.size.height < 1.0 {
            continue;
        }
        let (pw, ph) = display_backing_pixels_cg(display_id, cg.size.width, cg.size.height);
        let scale = ((pw as f64 / cg.size.width.max(1.0)) as f32).clamp(1.0, 4.0);
        max_scale = max_scale.max(scale);
        raw_entries.push((
            display_id,
            display_id == main_id,
            Rect::new(
                cg.origin.x as f32,
                cg.origin.y as f32,
                cg.size.width as f32,
                cg.size.height as f32,
            ),
            pw,
            ph,
            scale,
        ));
    }

    raw_entries
        .into_iter()
        .map(
            |(display_id, is_primary, logical_bounds, pw, ph, scale_factor)| {
                // Use `max_scale` for virtual physical origins so mixed-DPI monitors (e.g. 2x
                // Retina primary `[0..3024)` + 1x secondary at logical `x=1512`) never overlap!
                // When all monitors share one scale, `max_scale == scale_factor` seamlessly.
                let phys_x = (logical_bounds.origin.x * max_scale).round() as i32;
                let phys_y = (logical_bounds.origin.y * max_scale).round() as i32;
                MacDisplayGeometry {
                    display_id,
                    is_primary,
                    logical_bounds,
                    physical_bounds: PixelRect::new(phys_x, phys_y, pw, ph),
                    scale_factor,
                }
            },
        )
        .collect()
}

pub(crate) fn primary_screen_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm)
        .firstObject()
        .map(|s| s.frame().size.height)
        .unwrap_or_else(|| {
            // SAFETY: Thread-safe fallback query of main display height in logical points.
            let h = unsafe { CGDisplayBounds(CGMainDisplayID()).size.height };
            if h > 0.0 { h } else { 900.0 }
        })
}

/// Borrows both GPUI's live `NSView` (`GPUIView`) and its owning `NSWindow` for the duration of `f`.
pub(crate) fn with_nswindow_and_view<R>(
    raw: RawWindowHandle,
    f: impl FnOnce(&NSWindow, &NSView) -> R,
) -> Option<R> {
    let RawWindowHandle::AppKit(handle) = raw else {
        return None;
    };
    let ns_view_ptr = handle.ns_view.as_ptr().cast::<NSView>();
    if ns_view_ptr.is_null() {
        return None;
    }
    // SAFETY: `ns_view` is a live AppKit `GPUIView` owned by GPUI's window on the main thread
    // for the synchronous duration of `f`.
    let ns_view = unsafe { &*ns_view_ptr };
    let window = ns_view.window()?;
    Some(f(&window, ns_view))
}

pub(crate) fn nswindow_from_raw(raw: RawWindowHandle) -> Option<Retained<NSWindow>> {
    let RawWindowHandle::AppKit(handle) = raw else {
        return None;
    };
    let ns_view_ptr = handle.ns_view.as_ptr().cast::<NSView>();
    if ns_view_ptr.is_null() {
        return None;
    }
    // SAFETY: `ns_view` is a live AppKit `GPUIView` owned by GPUI's window on the main thread.
    let ns_view = unsafe { &*ns_view_ptr };
    ns_view.window()
}

/// Positions `window` at exact global top-left logical coordinates `(x, y, w, h)` using AppKit's
/// bottom-left coordinate frame (`primary_h - (y + h)`), preserving top-left anchoring on resize.
pub(crate) fn position_nswindow_logical(
    window: &NSWindow,
    logical_bounds: Rect,
    mtm: MainThreadMarker,
) {
    let primary_h = primary_screen_height(mtm);
    let appkit_y =
        primary_h - (f64::from(logical_bounds.origin.y) + f64::from(logical_bounds.size.height));
    let frame = NSRect::new(
        NSPoint::new(f64::from(logical_bounds.origin.x), appkit_y),
        NSSize::new(
            f64::from(logical_bounds.size.width).max(1.0),
            f64::from(logical_bounds.size.height).max(1.0),
        ),
    );
    window.setFrame_display(frame, true);
}

/// Activates our `Accessory` app without pulling windows from other Spaces (never passes
/// `ActivateAllWindows`), orders `window` front in the active Space BEFORE activating the app so
/// macOS never yanks a Fullscreen Space back to Desktop 1, makes `window` key when requested, and
/// restores GPUI's `NSView` as first responder so keyboard events always reach GPUI after any
/// `setStyleMask:` call (`gpui_platform_macos-0.3.0/src/window.rs:643-647`).
pub(crate) fn activate_app_and_window(
    window: &NSWindow,
    ns_view: Option<&NSView>,
    make_key: bool,
) -> bool {
    if !make_key {
        window.orderFrontRegardless();
        return false;
    }

    // Order the current-Space window front FIRST so activating our Accessory app never focuses
    // an existing normal window (like Settings) living on Desktop Space 1.
    window.orderFrontRegardless();

    let current = NSRunningApplication::currentApplication();
    #[allow(deprecated)]
    let _ = current.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);

    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        // macOS 14+ introduced `[NSApplication activate]`; guard via `respondsToSelector:` for macOS 13.
        // SAFETY: `app` is the live shared `NSApplication` on the main thread.
        let responds_activate: Bool =
            unsafe { msg_send![&*app, respondsToSelector: sel!(activate)] };
        if responds_activate == Bool::YES {
            app.activate();
        } else {
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
    }

    window.orderFrontRegardless();
    window.makeKeyAndOrderFront(None);
    if let Some(view) = ns_view {
        let _ = window.makeFirstResponder(Some(view));
    }

    let app_active =
        MainThreadMarker::new().is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive());
    app_active && window.isKeyWindow()
}

pub(crate) fn has_accessibility_permission() -> bool {
    // SAFETY: `AXIsProcessTrusted` is a pure read-only Accessibility permission query.
    unsafe { AXIsProcessTrusted() }
}

pub(crate) fn request_accessibility_permission() -> bool {
    let key = NSString::from_str("AXTrustedCheckOptionPrompt");
    let val = NSNumber::numberWithBool(true);
    let key_copying = ProtocolObject::<dyn NSCopying>::from_ref(&*key);
    // SAFETY: `NSDictionary<NSString, NSNumber>` is toll-free bridged to `CFDictionaryRef` and
    // remains alive for the synchronous `AXIsProcessTrustedWithOptions` call.
    unsafe {
        let dict: Retained<NSDictionary<NSString, NSNumber>> =
            NSDictionary::dictionaryWithObject_forKey(&val, key_copying);
        AXIsProcessTrustedWithOptions(Retained::as_ptr(&dict).cast::<c_void>())
    }
}

pub(crate) fn open_accessibility_settings() {
    let url_str = NSString::from_str(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    );
    if let Some(url) = NSURL::URLWithString(&url_str) {
        let _ = NSWorkspace::sharedWorkspace().openURL(&url);
    }
}
