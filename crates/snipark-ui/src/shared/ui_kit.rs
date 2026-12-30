use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, AnyElement, AnyView, App, Context, Div, ElementId, Hsla, InteractiveElement,
    MouseButton, ObjectFit, RenderImage, ScrollDelta, SharedString, SpringAnimation, Stateful,
    Window, WindowBackgroundAppearance, WindowControlArea, div, img, prelude::*, px,
};
use raw_window_handle::RawWindowHandle;
use snipark_domain::{GlassEngine, GlassSettings, ThemeMode};

use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    LENS_SHADOW_PAD, RealtimeGlassProfile, SPRING_GLASS_PRESS, WindowGlassSpec,
    backdrop_fingerprint, measure_average_luminance, spring_for_motion,
    synthesize_live_window_glass,
};
use crate::shared::theme::{RADIUS_CHIP, RADIUS_ROW, ThemeTokens};

/// Immediately drops an optional `RenderImage` from GPUI's GPU/CPU sprite atlas.
pub fn drop_render_image(
    slot: &mut Option<Arc<RenderImage>>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    if let Some(old) = slot.take() {
        cx.drop_image(old, window);
    }
}

/// Replaces an optional `RenderImage`, immediately freeing the previous atlas tile.
pub fn replace_render_image(
    slot: &mut Option<Arc<RenderImage>>,
    next: Option<Arc<RenderImage>>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    if let Some(old) = std::mem::replace(slot, next) {
        cx.drop_image(old, window);
    }
}

/// Attaches native window-drag behavior without scattered platform `#[cfg]` blocks:
/// uses `WindowControlArea::Drag` on all platforms and `window.start_window_move()` on macOS.
pub fn attach_window_drag<E: InteractiveElement>(el: E) -> E {
    let el = el.window_control_area(WindowControlArea::Drag);
    if snipark_platform::is_macos() {
        el.on_mouse_down(MouseButton::Left, |ev, window, _| {
            if ev.click_count == 1 {
                window.start_window_move();
            }
        })
    } else {
        el
    }
}

/// Extracts a window's [`RawWindowHandle`] cleanly in one place.
pub fn raw_window_handle_of(window: &Window) -> Option<RawWindowHandle> {
    raw_window_handle::HasWindowHandle::window_handle(window)
        .ok()
        .map(|h| h.as_raw())
}

/// Canonical GPUI `WindowBackgroundAppearance` for floating Liquid Glass windows
/// (`MainPanelView`, `PreviewBubbleView`, `OcrResultWindowView`) across Windows, macOS, and Linux.
pub fn floating_window_background(engine: GlassEngine) -> WindowBackgroundAppearance {
    if snipark_platform::is_windows() {
        WindowBackgroundAppearance::Transparent
    } else if snipark_platform::is_macos() {
        if engine == GlassEngine::Solid {
            WindowBackgroundAppearance::Opaque
        } else if snipark_platform::has_native_liquid_glass() {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Blurred
        }
    } else if engine == GlassEngine::Solid {
        WindowBackgroundAppearance::Opaque
    } else {
        WindowBackgroundAppearance::Blurred
    }
}

/// Full-bleed absolute Liquid Glass `RenderImage` backdrop layer (e.g., Settings window).
pub fn render_glass_backdrop_layer(
    image: Option<Arc<RenderImage>>,
    radius: f32,
) -> Option<AnyElement> {
    let img_arc = image?;
    Some(
        div()
            .absolute()
            .inset_0()
            .when(radius > 0.0, |el| el.rounded(px(radius)).overflow_hidden())
            .child(img(img_arc).size_full().object_fit(ObjectFit::Fill))
            .into_any_element(),
    )
}

/// Outset absolute Liquid Glass `RenderImage` layer extending `pad` DIPs beyond a floating card
/// for soft anti-aliased shadows and elastic spring overshoot (MainPanel, PreviewBubble, popovers).
pub fn render_glass_backdrop_outset(
    image: Option<Arc<RenderImage>>,
    pad: f32,
) -> Option<AnyElement> {
    let img_arc = image?;
    Some(
        div()
            .absolute()
            .top(px(-pad))
            .bottom(px(-pad))
            .left(px(-pad))
            .right(px(-pad))
            .child(img(img_arc).size_full().object_fit(ObjectFit::Fill))
            .into_any_element(),
    )
}

/// Occluding full-panel overlay dismiss scrim that stops pointer propagation and dismisses on
/// BOTH left and right mouse down so clicks never leak into rows behind popovers or modals.
pub fn render_overlay_dismiss_scrim<F>(id: impl Into<ElementId>, on_dismiss: F) -> Stateful<Div>
where
    F: Fn(&mut Window, &mut App) + 'static,
{
    let cb_left = Rc::new(on_dismiss);
    let cb_right = cb_left.clone();
    div()
        .id(id)
        .absolute()
        .inset_0()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            cb_left(window, cx);
        })
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            cx.stop_propagation();
            cb_right(window, cx);
        })
}

/// Semantic fill tone for solid high-contrast buttons (`>= 4.5:1` WCAG AA in both Light & Dark).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SolidButtonTone {
    Primary,
    Danger,
}

/// Accessible solid action button using `theme.accent_solid` / `theme.danger_solid` + `text_on_accent`.
pub fn solid_button<F>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: SolidButtonTone,
    enabled: bool,
    leading_icon: Option<Icon>,
    theme: ThemeTokens,
    on_click: F,
) -> AnyElement
where
    F: Fn(&mut Window, &mut App) + 'static,
{
    let bg = match tone {
        SolidButtonTone::Primary => theme.accent_solid,
        SolidButtonTone::Danger => theme.danger_solid,
    };
    div()
        .id(id)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(RADIUS_ROW))
        .bg(bg)
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.text_on_accent)
        .opacity(if enabled { 1.0 } else { 0.45 })
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.opacity(0.90))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(window, cx);
                })
        })
        .when_some(leading_icon, |el, ic| {
            el.child(icon(ic, 12.5, theme.text_on_accent))
        })
        .child(label.into())
        .into_any_element()
}

/// Accessible secondary/subtle chip button with optional hairline rim, hover state, and disabled guard.
pub fn subtle_button<F>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    leading_icon: Option<Icon>,
    border_color: Option<Hsla>,
    theme: ThemeTokens,
    on_click: F,
) -> AnyElement
where
    F: Fn(&mut Window, &mut App) + 'static,
{
    div()
        .id(id)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .px(px(11.0))
        .py(px(6.0))
        .rounded(px(RADIUS_ROW))
        .bg(theme.chip_bg)
        .when_some(border_color, |el, c| el.border_1().border_color(c))
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.text_primary)
        .opacity(if enabled { 1.0 } else { 0.45 })
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.row_hover_bg))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(window, cx);
                })
        })
        .when_some(leading_icon, |el, ic| {
            el.child(icon(ic, 12.5, theme.text_secondary))
        })
        .child(label.into())
        .into_any_element()
}

/// Semantic tone for inline status / validation banners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerTone {
    Info,
    Success,
    Error,
}

/// Boxed window/app callback used by reusable banner and button builders.
pub type WindowActionCallback = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Accessible status banner with semantic icon, wrapped copy, and optional `24×24px` close button.
pub fn status_banner(
    tone: BannerTone,
    message: impl Into<SharedString>,
    theme: ThemeTokens,
    on_close: Option<WindowActionCallback>,
) -> AnyElement {
    let (bg, fg, ic) = match tone {
        BannerTone::Info => (theme.accent_soft, theme.accent, Icon::Sparkles),
        BannerTone::Success => (theme.success_soft, theme.success, Icon::Check),
        BannerTone::Error => (theme.danger_soft, theme.danger, Icon::AlertTriangle),
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(RADIUS_ROW))
        .bg(bg)
        .border_1()
        .border_color(fg.opacity(0.25))
        .child(div().flex_shrink_0().child(icon(ic, 13.5, fg)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .w_full()
                .text_size(px(12.0))
                .line_height(px(17.0))
                .text_color(fg)
                .child(message.into()),
        )
        .when_some(on_close, |el, close_cb| {
            el.child(
                div()
                    .id("status-banner-close")
                    .flex_shrink_0()
                    .cursor_pointer()
                    .size(px(24.0))
                    .rounded(px(RADIUS_CHIP))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(theme.row_hover_bg))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        close_cb(window, cx);
                    })
                    .child(icon(Icon::Close, 11.0, fg)),
            )
        })
        .into_any_element()
}

/// Theme-aware floating tooltip with optional platform-formatted keyboard shortcut badge.
/// Replaces duplicate `CaptureTooltip`, `ScrollTooltip`, and `TextTooltip` across all views.
pub struct SimpleTooltip {
    label: SharedString,
    shortcut: Option<SharedString>,
    theme: ThemeTokens,
}

impl SimpleTooltip {
    pub fn new(label: impl Into<SharedString>, theme: ThemeTokens) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
            theme,
        }
    }

    pub fn with_shortcut(
        label: impl Into<SharedString>,
        shortcut: impl Into<SharedString>,
        theme: ThemeTokens,
    ) -> Self {
        let formatted = format_keycap_label(&shortcut.into());
        Self {
            label: label.into(),
            shortcut: (!formatted.is_empty()).then(|| SharedString::from(formatted)),
            theme,
        }
    }
}

impl Render for SimpleTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .px(px(8.0))
            .py(px(4.5))
            .rounded(px(7.0))
            .bg(theme.solid_card_bg)
            .border_1()
            .border_color(theme.border)
            .shadow(theme.popover_shadow())
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text_primary)
                    .child(self.label.clone()),
            )
            .when_some(self.shortcut.clone(), |el, sc| {
                el.child(
                    div()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(theme.keycap_bg)
                        .border_1()
                        .border_color(theme.keycap_border)
                        .font_family("monospace")
                        .text_size(px(10.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_secondary)
                        .child(sc),
                )
            })
    }
}

/// Builds a theme-aware GPUI `AnyView` tooltip from a text label.
pub fn simple_tooltip(label: impl Into<SharedString>, theme: ThemeTokens, cx: &mut App) -> AnyView {
    let lbl: SharedString = label.into();
    cx.new(move |_| SimpleTooltip::new(lbl, theme)).into()
}

/// Builds a theme-aware GPUI `AnyView` tooltip with a platform-aware shortcut pill.
pub fn simple_tooltip_with_shortcut(
    label: impl Into<SharedString>,
    shortcut: impl Into<SharedString>,
    theme: ThemeTokens,
    cx: &mut App,
) -> AnyView {
    let lbl: SharedString = label.into();
    let sc: SharedString = shortcut.into();
    cx.new(move |_| SimpleTooltip::with_shortcut(lbl, sc, theme))
        .into()
}

/// Converts a GPUI `Hsla` color into `[R, G, B]` `u8` channels for optical lens tinting.
pub fn hsla_to_rgb_u8(color: Hsla) -> [u8; 3] {
    let rgb = color.to_rgb();
    [
        (rgb.r * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgb.g * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgb.b * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

// ---------------------------------------------------------------------------
// Discrete Wheel & High-Frequency macOS Trackpad Accumulator
// ---------------------------------------------------------------------------

const TRACKPAD_STEP_THRESHOLD_PX: f32 = 14.0;
const TRACKPAD_GESTURE_GAP: Duration = Duration::from_millis(280);

/// Accumulates sub-notch `ScrollDelta::Pixels` ticks from 120Hz macOS trackpads so discrete
/// step controls (tool stroke width, corner radius, shadow blur, pin zoom/opacity) advance cleanly
/// once per `14px` instead of firing on every 1px micro-tick, while mouse-wheel `ScrollDelta::Lines`
/// steps immediately.
#[derive(Debug, Default, Clone)]
pub struct TrackWheelAccumulator {
    accum_y: f32,
    last_event: Option<Instant>,
}

impl TrackWheelAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.accum_y = 0.0;
        self.last_event = None;
    }

    pub fn feed_delta(&mut self, delta: ScrollDelta) -> i32 {
        self.feed_delta_at(delta, Instant::now())
    }

    pub fn feed_delta_at(&mut self, delta: ScrollDelta, now: Instant) -> i32 {
        if let Some(prev) = self.last_event
            && now.saturating_duration_since(prev) > TRACKPAD_GESTURE_GAP
        {
            self.accum_y = 0.0;
        }
        self.last_event = Some(now);

        match delta {
            ScrollDelta::Lines(p) => {
                self.accum_y = 0.0;
                if p.y > 0.01 {
                    p.y.ceil().clamp(1.0, 5.0) as i32
                } else if p.y < -0.01 {
                    p.y.floor().clamp(-5.0, -1.0) as i32
                } else {
                    0
                }
            }
            ScrollDelta::Pixels(p) => {
                let dy = p.y.as_f32();
                if dy.abs() < 0.01 {
                    return 0;
                }
                if (self.accum_y > 0.0 && dy < 0.0) || (self.accum_y < 0.0 && dy > 0.0) {
                    self.accum_y = 0.0;
                }
                self.accum_y += dy;
                let steps = (self.accum_y / TRACKPAD_STEP_THRESHOLD_PX).trunc() as i32;
                if steps != 0 {
                    self.accum_y -= steps as f32 * TRACKPAD_STEP_THRESHOLD_PX;
                }
                steps.clamp(-5, 5)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shared Segmented Control & Category Strip Drag-Lens Engine
// ---------------------------------------------------------------------------

/// Measured horizontal geometry `(left, width)` of a single tab or segment inside its track.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrackPillMetric {
    pub left: f32,
    pub width: f32,
}

/// Resolved drag state for a sliding glass pill across a segmented control or category track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackDragSnapshot {
    pub hover_idx: usize,
    pub pill_left: f32,
    pub pill_width: f32,
}

impl TrackDragSnapshot {
    pub fn center_x(self) -> f32 {
        self.pill_left + self.pill_width * 0.5
    }
}

/// Computes next `(hover_idx, pill_left, pill_width)` during a press-drag-release gesture over a
/// horizontal track of pills with smooth mercury width interpolation and strict boundary clamping.
pub fn resolve_track_drag_position(
    rel_x: f32,
    total_w: f32,
    rects: &[TrackPillMetric],
    initial_idx: usize,
    current_w: f32,
    moved: bool,
) -> TrackDragSnapshot {
    if rects.is_empty() {
        return TrackDragSnapshot {
            hover_idx: 0,
            pill_left: 0.0,
            pill_width: current_w.max(24.0),
        };
    }
    let safe_init = initial_idx.min(rects.len() - 1);
    let effective_total_w = if total_w > 0.0 {
        total_w
    } else {
        rects
            .last()
            .map(|r| r.left + r.width)
            .unwrap_or(current_w.max(24.0))
    };

    if !moved {
        let r = rects[safe_init];
        let w = r.width.max(24.0);
        let max_x = (effective_total_w - w).max(0.0);
        return TrackDragSnapshot {
            hover_idx: safe_init,
            pill_left: r.left.clamp(0.0, max_x),
            pill_width: w,
        };
    }

    let mut best_idx = safe_init;
    let mut best_dist = f32::INFINITY;
    for (idx, r) in rects.iter().enumerate() {
        let center = r.left + r.width * 0.5;
        let dist = (rel_x - center).abs();
        if dist < best_dist {
            best_dist = dist;
            best_idx = idx;
        }
    }

    let target_w = rects[best_idx].width.max(24.0);
    let next_w = if (target_w - current_w).abs() < 0.8 {
        target_w
    } else {
        current_w + (target_w - current_w) * 0.35
    };
    let max_x = (effective_total_w - next_w).max(0.0);
    let next_left = (rel_x - next_w * 0.5).clamp(0.0, max_x);
    TrackDragSnapshot {
        hover_idx: best_idx,
        pill_left: next_left,
        pill_width: next_w,
    }
}

/// Renders the translucent behind-text Liquid Glass capsule used on macOS/Linux (and fallback)
/// while dragging a segmented control or category pill.
pub fn render_behind_text_glass_capsule(
    anim_id: impl Into<ElementId>,
    lens_img: Arc<RenderImage>,
    center_x: f32,
    item_h: f32,
    lens_w: f32,
    lens_h: f32,
    reduce_motion: bool,
) -> AnyElement {
    render_lens_pop_layer(
        anim_id,
        lens_img,
        LensPopParams {
            center_x,
            item_h,
            lens_w,
            lens_h,
            pop_x: 4.0,
            pop_y: 3.0,
            fade_gain: 1.9,
            reduce_motion,
        },
    )
}

/// Renders the real Snell's-law refraction droplet mounted ON TOP of text labels on Windows
/// during a segmented control or category drag.
pub fn render_snell_lens_overlay(
    anim_id: impl Into<ElementId>,
    lens_img: Arc<RenderImage>,
    center_x: f32,
    item_h: f32,
    lens_w: f32,
    lens_h: f32,
    reduce_motion: bool,
) -> AnyElement {
    render_lens_pop_layer(
        anim_id,
        lens_img,
        LensPopParams {
            center_x,
            item_h,
            lens_w,
            lens_h,
            pop_x: 2.5,
            pop_y: 2.0,
            fade_gain: 2.2,
            reduce_motion,
        },
    )
}

struct LensPopParams {
    center_x: f32,
    item_h: f32,
    lens_w: f32,
    lens_h: f32,
    pop_x: f32,
    pop_y: f32,
    fade_gain: f32,
    reduce_motion: bool,
}

fn render_lens_pop_layer(
    anim_id: impl Into<ElementId>,
    lens_img: Arc<RenderImage>,
    p: LensPopParams,
) -> AnyElement {
    let left_px = p.center_x - p.lens_w * 0.5;
    let top_px = (p.item_h - p.lens_h) * 0.5;
    let spring = spring_for_motion(SPRING_GLASS_PRESS, p.reduce_motion);
    let sx_amp = if p.reduce_motion { 0.0 } else { p.pop_x };
    let sy_amp = if p.reduce_motion { 0.0 } else { p.pop_y };

    div()
        .absolute()
        .left(px(left_px))
        .top(px(top_px))
        .w(px(p.lens_w))
        .h(px(p.lens_h))
        .child(
            div()
                .absolute()
                .left(px(-LENS_SHADOW_PAD))
                .right(px(-LENS_SHADOW_PAD))
                .top(px(-LENS_SHADOW_PAD))
                .bottom(px(-LENS_SHADOW_PAD))
                .child(img(lens_img).size_full().object_fit(ObjectFit::Fill)),
        )
        .with_spring(
            anim_id,
            SpringAnimation::new(spring).to(1.0).from(0.0),
            move |el, prog| {
                let swell_x = (1.0 - prog) * -sx_amp;
                let swell_y = (1.0 - prog) * -sy_amp;
                el.left(px(left_px - swell_x))
                    .top(px(top_px - swell_y))
                    .w(px((p.lens_w + swell_x * 2.0).max(20.0)))
                    .h(px((p.lens_h + swell_y * 2.0).max(20.0)))
                    .opacity((prog * p.fade_gain).clamp(0.0, 1.0))
            },
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Shared Adaptive Polarity & 20 FPS Windows Live Penetration Helper
// ---------------------------------------------------------------------------

/// Resolves floating MainPanel / PreviewBubble / Settings / Capture dock adaptive dark vs light
/// polarity from desktop backdrop luminance (Apple Liquid Glass adaptive legibility).
pub fn resolve_adaptive_dark(
    theme_mode: ThemeMode,
    backdrop_luma: Option<f32>,
    os_dark: bool,
    prev_dark: Option<bool>,
) -> bool {
    match theme_mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => {
            let Some(luma) = backdrop_luma else {
                return os_dark;
            };
            if let Some(prev) = prev_dark {
                if !prev && luma < 0.40 {
                    true
                } else if prev && luma > 0.54 {
                    false
                } else {
                    prev
                }
            } else if luma < 0.44 {
                true
            } else if luma > 0.58 {
                false
            } else {
                os_dark
            }
        }
    }
}

/// Cache key identifying a quantized live-penetration glass frame.
pub type LiveGlassFrameKey = (u64, i32, i32, GlassSettings, bool, bool);

/// Background-thread request describing a single live-penetration glass synthesis step.
#[derive(Debug, Clone, Copy)]
pub struct LiveGlassFrameRequest {
    pub window_token: usize,
    pub width: f32,
    pub height: f32,
    pub corner_radius: f32,
    pub shadow_pad: f32,
    pub glass: GlassSettings,
    pub profile: RealtimeGlassProfile,
    pub theme_mode: ThemeMode,
    pub os_dark: bool,
    pub prev_dark: bool,
    /// Optional polarity override (e.g., PreviewBubble reusing MainPanel's resolved polarity).
    pub forced_dark: Option<bool>,
    /// Extra mode flag folded into the cache key (e.g., `is_maximized` for Settings).
    pub extra_flag: bool,
    pub last_key: Option<LiveGlassFrameKey>,
}

/// Result returned by [`capture_and_synthesize_live_frame`].
pub struct LiveGlassFrameResult {
    pub next_dark: bool,
    pub image: Option<Arc<RenderImage>>,
    pub key: Option<LiveGlassFrameKey>,
}

/// Captures the live desktop pixels behind `req.window_token` on a background thread, checks the
/// quantized `backdrop_fingerprint` to short-circuit static frames with near-0% CPU, resolves
/// adaptive dark/light contrast, and synthesizes a real-time Liquid Glass `RenderImage`.
pub fn capture_and_synthesize_live_frame(req: LiveGlassFrameRequest) -> LiveGlassFrameResult {
    let fallback_dark = req.forced_dark.unwrap_or(req.prev_dark);
    if req.glass.engine == GlassEngine::Solid {
        return LiveGlassFrameResult {
            next_dark: fallback_dark,
            image: None,
            key: req.last_key,
        };
    }

    let Some(raw) = snipark_platform::capture_window_backdrop_downsampled(req.window_token, 320)
    else {
        return LiveGlassFrameResult {
            next_dark: fallback_dark,
            image: None,
            key: req.last_key,
        };
    };

    let fp = backdrop_fingerprint(&raw);
    let next_dark = req.forced_dark.unwrap_or_else(|| {
        let luma = measure_average_luminance(&raw);
        resolve_adaptive_dark(req.theme_mode, Some(luma), req.os_dark, Some(req.prev_dark))
    });

    let key: LiveGlassFrameKey = (
        fp,
        req.width.round() as i32,
        req.height.round() as i32,
        req.glass,
        next_dark,
        req.extra_flag,
    );
    if req.last_key == Some(key) {
        return LiveGlassFrameResult {
            next_dark,
            image: None,
            key: req.last_key,
        };
    }

    let image = synthesize_live_window_glass(
        raw,
        WindowGlassSpec {
            width: req.width,
            height: req.height,
            corner_radius: req.corner_radius,
            shadow_pad: req.shadow_pad,
            is_dark: next_dark,
            settings: req.glass,
            profile: req.profile,
        },
    );
    let next_key = if image.is_some() {
        Some(key)
    } else {
        req.last_key
    };
    LiveGlassFrameResult {
        next_dark,
        image,
        key: next_key,
    }
}

// ---------------------------------------------------------------------------
// Platform-Aware Keycap Formatting
// ---------------------------------------------------------------------------

/// Formats a shortcut label for compact footer/menu/tooltip keycaps using native platform
/// conventions: compact symbols (`⌘⌃⌥⇧↩⌫`) on macOS, crisp text (`Ctrl+T`, `Shift+Enter`) on
/// Windows/Linux.
pub fn format_keycap_label(raw_label: &str) -> String {
    format_keycap_label_for_platform(raw_label, snipark_platform::is_macos())
}

pub fn format_keycap_label_for_platform(raw_label: &str, is_macos: bool) -> String {
    if !is_macos {
        return raw_label.to_string();
    }
    raw_label
        .replace("Shift+", "⇧")
        .replace("Ctrl+", "⌃")
        .replace("Cmd+", "⌘")
        .replace("Alt+", "⌥")
        .replace("Option+", "⌥")
        .replace("Enter", "↩")
        .replace("Backspace", "⌫")
        .replace("Delete", "⌦")
}

/// Renders a compact keycap + action label hint pair (used in MainPanel footer and HUD hints).
pub fn keycap_hint(
    theme: ThemeTokens,
    key: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(
            div()
                .px(px(5.0))
                .py(px(1.5))
                .rounded(px(4.0))
                .bg(theme.keycap_bg)
                .font_family("monospace")
                .text_size(px(10.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .child(key.into()),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme.text_tertiary)
                .child(label.into()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::point;

    use super::*;

    #[test]
    fn keycap_formatter_preserves_windows_labels_and_compacts_macos_glyphs() {
        assert_eq!(format_keycap_label_for_platform("Ctrl+T", false), "Ctrl+T");
        assert_eq!(
            format_keycap_label_for_platform("Shift+Enter", false),
            "Shift+Enter"
        );
        assert_eq!(format_keycap_label_for_platform("Alt+F9", false), "Alt+F9");

        assert_eq!(format_keycap_label_for_platform("Cmd+T", true), "⌘T");
        assert_eq!(format_keycap_label_for_platform("Ctrl+`", true), "⌃`");
        assert_eq!(format_keycap_label_for_platform("Shift+Enter", true), "⇧↩");
        assert_eq!(format_keycap_label_for_platform("Backspace", true), "⌫");
        assert_eq!(format_keycap_label_for_platform("⌃T", true), "⌃T");
    }

    #[test]
    fn track_wheel_accumulator_debounces_micro_pixel_ticks_and_passes_lines() {
        let mut acc = TrackWheelAccumulator::new();
        let t0 = Instant::now();
        assert_eq!(
            acc.feed_delta_at(ScrollDelta::Pixels(point(px(0.0), px(5.0))), t0),
            0
        );
        assert_eq!(
            acc.feed_delta_at(
                ScrollDelta::Pixels(point(px(0.0), px(5.0))),
                t0 + Duration::from_millis(8)
            ),
            0
        );
        assert_eq!(
            acc.feed_delta_at(
                ScrollDelta::Pixels(point(px(0.0), px(5.0))),
                t0 + Duration::from_millis(16)
            ),
            1
        );
        // Direction reversal clears remainder cleanly
        assert_eq!(
            acc.feed_delta_at(
                ScrollDelta::Pixels(point(px(0.0), px(-14.0))),
                t0 + Duration::from_millis(24)
            ),
            -1
        );
        // Discrete mouse wheel lines fire immediately
        assert_eq!(
            acc.feed_delta_at(
                ScrollDelta::Lines(point(0.0, 1.0)),
                t0 + Duration::from_millis(32)
            ),
            1
        );
    }

    #[test]
    fn track_drag_locks_until_moved_interpolates_width_and_clamps() {
        let rects = [
            TrackPillMetric {
                left: 0.0,
                width: 48.0,
            },
            TrackPillMetric {
                left: 50.0,
                width: 56.0,
            },
            TrackPillMetric {
                left: 108.0,
                width: 64.0,
            },
        ];
        let total_w = 172.0;

        let s0 = resolve_track_drag_position(90.0, total_w, &rects, 0, 48.0, false);
        assert_eq!(s0.hover_idx, 0);
        assert!((s0.pill_left - 0.0).abs() < 0.01);
        assert!((s0.pill_width - 48.0).abs() < 0.01);

        let s1 = resolve_track_drag_position(78.0, total_w, &rects, 0, 48.0, true);
        assert_eq!(s1.hover_idx, 1);
        assert!(s1.pill_width > 48.0 && s1.pill_width <= 56.0);
        assert!((s1.center_x() - 78.0).abs() < 0.01);

        let sl = resolve_track_drag_position(-40.0, total_w, &rects, 1, 56.0, true);
        assert_eq!(sl.hover_idx, 0);
        assert!((sl.pill_left - 0.0).abs() < 0.01);

        let sr = resolve_track_drag_position(400.0, total_w, &rects, 1, 56.0, true);
        assert_eq!(sr.hover_idx, 2);
        assert!((sr.pill_left - (total_w - sr.pill_width)).abs() < 0.01);
    }

    #[test]
    fn adaptive_dark_polarity_respects_thresholds_hysteresis_and_overrides() {
        assert!(resolve_adaptive_dark(
            ThemeMode::System,
            Some(0.09),
            false,
            None
        ));
        assert!(!resolve_adaptive_dark(
            ThemeMode::System,
            Some(0.91),
            true,
            None
        ));
        assert!(!resolve_adaptive_dark(
            ThemeMode::System,
            Some(0.50),
            false,
            None
        ));
        assert!(resolve_adaptive_dark(
            ThemeMode::System,
            Some(0.50),
            true,
            None
        ));
        assert!(resolve_adaptive_dark(
            ThemeMode::System,
            Some(0.48),
            false,
            Some(true)
        ));
        assert!(!resolve_adaptive_dark(
            ThemeMode::System,
            Some(0.75),
            false,
            Some(true)
        ));
        assert!(!resolve_adaptive_dark(
            ThemeMode::System,
            Some(0.45),
            true,
            Some(false)
        ));
        assert!(resolve_adaptive_dark(
            ThemeMode::System,
            Some(0.22),
            false,
            Some(false)
        ));
        assert!(!resolve_adaptive_dark(
            ThemeMode::Light,
            Some(0.05),
            true,
            Some(true)
        ));
        assert!(resolve_adaptive_dark(
            ThemeMode::Dark,
            Some(0.96),
            false,
            Some(false)
        ));
    }
}
