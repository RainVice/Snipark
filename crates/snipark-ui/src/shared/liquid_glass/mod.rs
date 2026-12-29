mod controls;
mod dock;
mod math;
mod preview;
mod window;

use gpui::SpringConfig;

pub use controls::{
    LensSpec, PopoverGlassSpec, SliderBackdropStrip, compute_segment_drag_geometry,
    synthesize_popover_glass_image, synthesize_segmented_lens_droplet,
    synthesize_slider_lens_droplet, synthesize_switch_lens_droplet,
};
pub use dock::{
    DockGlassSpec, extract_backdrop_from_rgba_clamped, synthesize_dock_glass_surface,
    synthesize_exterior_selection_shadow,
};
pub use math::{backdrop_fingerprint, measure_average_luminance};
pub use preview::{
    LiveGlassPreviewFrame, PREVIEW_BUBBLE_H, PREVIEW_BUBBLE_LEFT, PREVIEW_BUBBLE_TOP,
    PREVIEW_BUBBLE_W, PREVIEW_PANEL_H, PREVIEW_PANEL_LEFT, PREVIEW_PANEL_TOP, PREVIEW_PANEL_W,
    PREVIEW_SHADOW_PAD, PREVIEW_STAGE_H, PREVIEW_STAGE_W, PreviewBackdropPreset,
    synthesize_settings_glass_preview,
};
pub use window::{
    MonitorGlassBackdrop, RealtimeGlassProfile, WindowGlassSpec, build_monitor_glass_backdrop,
    synthesize_liquid_glass_image, synthesize_live_window_glass, synthesize_realtime_window_glass,
};

/// Transparent outer margin (logical DIPs) around Windows floating glass windows so our
/// premultiplied/straight DirectComposition surface renders a genuine soft floating shadow,
/// silky anti-aliased rounded corners, AND bouncy Liquid Glass spring overshoot without clipping.
pub const GLASS_SHADOW_PAD: f32 = if snipark_platform::uses_custom_glass_backdrop() {
    20.0
} else {
    0.0
};

/// Soft floating drop-shadow padding (logical DIPs) around interactive Snell's-law Liquid Glass
/// convex lens droplets (segmented control, toggle switch, and slider thumbs while dragging).
pub const LENS_SHADOW_PAD: f32 = 8.0;

/// Soft floating drop-shadow padding around secondary-refraction Liquid Glass popover menus.
pub const OVERLAY_SHADOW_PAD: f32 = 12.0;

/// Bouncy, underdamped spring presets tuned for responsive Apple Liquid Glass feel
/// (~180–240ms settle with crisp elastic overshoot, zero sluggish tail).
pub const SPRING_PANEL_ENTER: SpringConfig = SpringConfig::new(880.0, 32.0, 1.0);
pub const SPRING_BUBBLE_ENTER: SpringConfig = SpringConfig::new(920.0, 33.0, 1.0);
pub const SPRING_POPOVER_ENTER: SpringConfig = SpringConfig::new(980.0, 34.0, 1.0);
pub const SPRING_SLIDE_CAPSULE: SpringConfig = SpringConfig::new(620.0, 23.0, 1.0);
pub const SPRING_TOGGLE_THUMB: SpringConfig = SpringConfig::new(660.0, 22.0, 1.0);
/// Tactile jelly press/release spring (`ζ ≈ 0.40`) driving button press squash, droplet swell,
/// and elastic rebound on release across all Liquid Glass controls.
pub const SPRING_GLASS_PRESS: SpringConfig = SpringConfig::new(760.0, 22.0, 1.0);
/// Crisper, subtly damped spring used when `GlassEngine::Solid` is selected.
pub const SPRING_SOLID_SNAP: SpringConfig = SpringConfig::new(1150.0, 56.0, 1.0);
/// Critically damped, near-instant spring used when OS reduced-motion is active (zero bounce).
pub const SPRING_REDUCED_MOTION: SpringConfig = SpringConfig::new(2400.0, 98.0, 1.0);

/// Scales timed transition durations when the OS prefers reduced motion.
/// Always returns at least `1` ms so GPUI `Animation` never divides by zero.
pub fn motion_duration_ms(normal_ms: u64, reduce_motion: bool) -> u64 {
    if reduce_motion {
        normal_ms.clamp(1, 60)
    } else {
        normal_ms.max(1)
    }
}

/// Replaces bouncy underdamped springs with a critically damped zero-overshoot settle when OS
/// reduced-motion is enabled.
pub fn spring_for_motion(spring: SpringConfig, reduce_motion: bool) -> SpringConfig {
    if reduce_motion {
        SPRING_REDUCED_MOTION
    } else {
        spring
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_motion_helpers_cap_duration_and_remove_spring_bounce() {
        assert_eq!(motion_duration_ms(180, false), 180);
        assert_eq!(motion_duration_ms(180, true), 60);
        assert_eq!(motion_duration_ms(40, true), 40);
        assert_eq!(motion_duration_ms(0, true), 1);

        assert_eq!(
            spring_for_motion(SPRING_PANEL_ENTER, false),
            SPRING_PANEL_ENTER
        );
        let reduced = spring_for_motion(SPRING_PANEL_ENTER, true);
        assert_eq!(reduced, SPRING_REDUCED_MOTION);
        let (_, damping_ratio) = reduced.canonical();
        assert!(
            damping_ratio >= 0.99,
            "reduced-motion spring must be critically damped (no bounce), got ζ={damping_ratio:.3}"
        );
    }
}
