//! Shared Liquid Glass interactive UI control primitives extracted from Settings & Clipboard
//! so Settings, Clipboard, and Capture/Pin reuse ONE single source of truth with identical
//! Q-elastic spring physics, resting pearl/crystal capsules, non-magnifying (`1.00×`) dragging
//! capsules, and Liquid Glass sliders while preserving 3-way zero cross-imports.

use std::sync::Arc;

use gpui::{
    AnimationExt, AnyElement, BoxShadow, Hsla, IntoElement, ObjectFit, ParentElement, RenderImage,
    SharedString, SpringAnimation, SpringConfig, SpringPlayback, Styled, StyledImage, div, img,
    prelude::FluentBuilder, px, rgb, rgba,
};

use crate::shared::liquid_glass::{
    LENS_SHADOW_PAD, SPRING_GLASS_PRESS, SPRING_SLIDE_CAPSULE, SPRING_SOLID_SNAP,
};
use crate::shared::theme::ThemeTokens;

/// Shared Liquid Glass / Solid visual palette matching the Settings page controls 1:1.
#[derive(Clone)]
pub struct GlassControlPalette {
    pub is_dark: bool,
    pub is_glass: bool,
    pub track_bg: Hsla,
    pub rest_pill_bg: Hsla,
    pub rest_pill_rim: Hsla,
    pub hover_bg: Hsla,
    pub active_btn_bg: Hsla,
    pub active_btn_rim: Hsla,
    pub ink_primary: Hsla,
    pub ink_muted: Hsla,
    pub ink_disabled: Hsla,
    pub slider_bar_bg: Hsla,
    pub slider_fill_bg: Hsla,
    pub control_shadow: Vec<BoxShadow>,
    pub spring_slide: SpringConfig,
    pub spring_press: SpringConfig,
}

impl GlassControlPalette {
    /// Resolves the canonical Settings-page Liquid Glass / Solid control palette for `is_dark`.
    pub fn resolve(is_dark: bool, is_glass: bool) -> Self {
        let theme = if is_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let (track_bg, rest_pill_bg, rest_pill_rim) = if !is_glass {
            (theme.input_bg, theme.solid_card_bg, theme.divider)
        } else if is_dark {
            (
                rgba(0x00000057).into(),
                rgba(0xFFFFFF26).into(),
                rgba(0xFFFFFF2C).into(),
            )
        } else {
            (
                rgba(0x0F172A12).into(),
                rgba(0xFFFFFFEE).into(),
                rgba(0x0F172A12).into(),
            )
        };
        let hover_bg = if !is_glass {
            theme.row_hover_bg
        } else if is_dark {
            rgba(0xFFFFFF1C).into()
        } else {
            rgba(0x0F172A12).into()
        };
        let (active_btn_bg, active_btn_rim) = if !is_glass {
            (theme.accent.opacity(0.18), theme.accent.opacity(0.45))
        } else if is_dark {
            (rgba(0xFFFFFF2E).into(), rgba(0xFFFFFF38).into())
        } else {
            (rgba(0xFFFFFFEE).into(), rgba(0x0F172A18).into())
        };
        let slider_bar_bg = if is_dark {
            rgba(0xFFFFFF28).into()
        } else {
            rgba(0x0F172A20).into()
        };
        Self {
            is_dark,
            is_glass,
            track_bg,
            rest_pill_bg,
            rest_pill_rim,
            hover_bg,
            active_btn_bg,
            active_btn_rim,
            ink_primary: if is_dark {
                rgb(0xF8FAFC).into()
            } else {
                rgb(0x0F172A).into()
            },
            ink_muted: if is_dark {
                rgba(0xE2E8F0A8).into()
            } else {
                rgba(0x0F172A94).into()
            },
            ink_disabled: if is_dark {
                rgba(0x94A3B859).into()
            } else {
                rgba(0x64748B66).into()
            },
            slider_bar_bg,
            slider_fill_bg: theme.accent,
            control_shadow: theme.control_lift_shadow(),
            spring_slide: if is_glass {
                SPRING_SLIDE_CAPSULE
            } else {
                SPRING_SOLID_SNAP
            },
            spring_press: if is_glass {
                SPRING_GLASS_PRESS
            } else {
                SPRING_SOLID_SNAP
            },
        }
    }
}

/// Renders the shared Settings-page Q-elastic resting pearl/crystal sliding capsule:
/// - Smooth `SPRING_SLIDE_CAPSULE` on both X position and width (instant `Completed` during drag,
///   elastic `Running` rebound on click or release).
/// - `SPRING_GLASS_PRESS` swell-out transition when pressed in Liquid Glass mode.
/// - Reused by Settings segmented controls, Capture 8-slot tool track, and Capture property pills.
#[allow(clippy::too_many_arguments)]
pub fn glass_resting_pill(
    id_prefix: &str,
    target_x: f32,
    target_w: f32,
    height: f32,
    top_offset: f32,
    is_dragging: bool,
    hide_rest_pill: bool,
    palette: &GlassControlPalette,
) -> AnyElement {
    let playback = if is_dragging {
        SpringPlayback::Completed
    } else {
        SpringPlayback::Running
    };
    let base_pill = div()
        .size_full()
        .when(palette.is_glass, |p| p.rounded_full())
        .when(!palette.is_glass, |p| p.rounded(px(6.0)))
        .bg(palette.rest_pill_bg)
        .border_1()
        .border_color(if is_dragging && !palette.is_glass {
            palette.slider_fill_bg.opacity(0.45)
        } else {
            palette.rest_pill_rim
        })
        .shadow(palette.control_shadow.clone());

    let inner_visual = if hide_rest_pill {
        base_pill.into_any_element()
    } else {
        base_pill
            .with_spring(
                SharedString::from(format!("{id_prefix}-swell")),
                SpringAnimation::new(palette.spring_press).to(if is_dragging && palette.is_glass {
                    1.0
                } else {
                    0.0
                }),
                |el, p| {
                    let dx = p * 3.0;
                    let dy = p * 2.0;
                    let op = (1.0 - p * 1.35).clamp(0.0, 1.0);
                    el.mt(px(-dy))
                        .mb(px(-dy))
                        .ml(px(-dx))
                        .mr(px(-dx))
                        .opacity(op)
                },
            )
            .into_any_element()
    };

    div()
        .absolute()
        .top(px(top_offset))
        .h(px(height))
        .opacity(if hide_rest_pill { 0.0 } else { 1.0 })
        .child(
            div().h(px(height)).child(inner_visual).with_spring(
                SharedString::from(format!("{id_prefix}-w")),
                SpringAnimation::new(palette.spring_slide)
                    .to(target_w.max(24.0))
                    .playback(playback),
                |el, w| el.w(px(w.max(20.0))),
            ),
        )
        .with_spring(
            SharedString::from(format!("{id_prefix}-x")),
            SpringAnimation::new(palette.spring_slide)
                .to(target_x)
                .playback(playback),
            |el, x| el.left(px(x.max(0.0))),
        )
        .into_any_element()
}

/// Renders the shared behind-text translucent Liquid Glass dragging capsule (used on macOS/Linux
/// when own-window strip capture is unavailable) with `SPRING_GLASS_PRESS` elastic pop-in and
/// `LENS_SHADOW_PAD` soft drop shadow.
#[allow(clippy::too_many_arguments)]
pub fn glass_drag_capsule_layer(
    spring_id: impl Into<SharedString>,
    center_x: f32,
    top_px: f32,
    lens_w: f32,
    lens_h: f32,
    capsule_img: Arc<RenderImage>,
) -> AnyElement {
    let left_px = center_x - lens_w * 0.5;
    div()
        .absolute()
        .left(px(left_px))
        .top(px(top_px))
        .w(px(lens_w))
        .h(px(lens_h))
        .child(
            div()
                .absolute()
                .left(px(-LENS_SHADOW_PAD))
                .right(px(-LENS_SHADOW_PAD))
                .top(px(-LENS_SHADOW_PAD))
                .bottom(px(-LENS_SHADOW_PAD))
                .child(img(capsule_img).size_full().object_fit(ObjectFit::Fill)),
        )
        .with_spring(
            spring_id.into(),
            SpringAnimation::new(SPRING_GLASS_PRESS).to(1.0).from(0.0),
            move |el, p| {
                let swell_x = (1.0 - p) * -3.5;
                let swell_y = (1.0 - p) * -2.5;
                el.left(px(left_px - swell_x))
                    .top(px(top_px - swell_y))
                    .w(px((lens_w + swell_x * 2.0).max(20.0)))
                    .h(px((lens_h + swell_y * 2.0).max(18.0)))
                    .opacity((p * 1.9).clamp(0.0, 1.0))
            },
        )
        .into_any_element()
}

/// Renders the shared Settings-page real crystal-clear Snell's-law Liquid Glass water droplet
/// **ON TOP OF** track icons, text labels, or slider bars (reused identically by Settings
/// `segmented_control`, Clipboard category strip, and Capture tool track / property pills / slider).
#[allow(clippy::too_many_arguments)]
pub fn glass_snell_droplet_layer(
    spring_id: impl Into<SharedString>,
    center_x: f32,
    top_px: f32,
    lens_w: f32,
    lens_h: f32,
    droplet_img: Arc<RenderImage>,
) -> AnyElement {
    let left_px = center_x - lens_w * 0.5;
    div()
        .absolute()
        .left(px(left_px))
        .top(px(top_px))
        .w(px(lens_w))
        .h(px(lens_h))
        .child(
            div()
                .absolute()
                .left(px(-LENS_SHADOW_PAD))
                .right(px(-LENS_SHADOW_PAD))
                .top(px(-LENS_SHADOW_PAD))
                .bottom(px(-LENS_SHADOW_PAD))
                .child(img(droplet_img).size_full().object_fit(ObjectFit::Fill)),
        )
        .with_spring(
            spring_id.into(),
            SpringAnimation::new(SPRING_GLASS_PRESS).to(1.0).from(0.0),
            move |el, p| {
                let swell_x = (1.0 - p) * -2.5;
                let swell_y = (1.0 - p) * -2.0;
                el.left(px(left_px - swell_x))
                    .top(px(top_px - swell_y))
                    .w(px((lens_w + swell_x * 2.0).max(20.0)))
                    .h(px((lens_h + swell_y * 2.0).max(18.0)))
                    .opacity((p * 2.2).clamp(0.0, 1.0))
            },
        )
        .into_any_element()
}

/// Renders the shared Settings-page Liquid Glass slider interior (centered rounded bar +
/// `SPRING_SLIDE_CAPSULE` blue accent fill + 100% opaque white pearl resting knob with
/// `SPRING_GLASS_PRESS` swell-out on drag + real Snell's-law crystal Liquid Glass water droplet
/// mounted ON TOP of the bar while dragging).
#[allow(clippy::too_many_arguments)]
pub fn glass_slider_visual(
    id_prefix: &str,
    track_w: f32,
    track_h: f32,
    bar_h: f32,
    knob_w: f32,
    knob_h: f32,
    lens_w: f32,
    lens_h: f32,
    live_ratio: f32,
    is_dragging: bool,
    hide_rest_knob: bool,
    drag_droplet: Option<Arc<RenderImage>>,
    palette: &GlassControlPalette,
) -> AnyElement {
    let ratio = live_ratio.clamp(0.0, 1.0);
    let max_thumb_x = (track_w - knob_w).max(0.0);
    let thumb_target_x = (ratio * max_thumb_x).clamp(0.0, max_thumb_x);
    let playback = if is_dragging {
        SpringPlayback::Completed
    } else {
        SpringPlayback::Running
    };
    let hide_knob = is_dragging && (hide_rest_knob || drag_droplet.is_some());

    let knob_body = if palette.is_glass {
        div()
            .size_full()
            .rounded_full()
            .bg(rgb(0xFFFFFF))
            .border_1()
            .border_color(rgba(0x0F172A1A))
            .shadow(palette.control_shadow.clone())
            .with_spring(
                SharedString::from(format!("{id_prefix}-knob-swell")),
                SpringAnimation::new(SPRING_GLASS_PRESS).to(if is_dragging { 1.0 } else { 0.0 }),
                |el, p| {
                    let dx = p * 3.5;
                    let dy = p * 2.2;
                    el.mt(px(-dy))
                        .mb(px(-dy))
                        .ml(px(-dx))
                        .mr(px(-dx))
                        .opacity((1.0 - p * 1.45).clamp(0.0, 1.0))
                },
            )
            .into_any_element()
    } else {
        div()
            .size_full()
            .rounded_full()
            .bg(rgb(0xFFFFFF))
            .border_2()
            .border_color(palette.slider_fill_bg)
            .shadow(palette.control_shadow.clone())
            .into_any_element()
    };

    let drag_center_x = (track_w * ratio).clamp(0.0, track_w);
    let drag_top = (track_h - lens_h) * 0.5;

    div()
        .relative()
        .w(px(track_w))
        .h(px(track_h))
        .flex()
        .items_center()
        // Centered rounded groove + animated accent fill
        .child(
            div()
                .w_full()
                .h(px(bar_h))
                .rounded_full()
                .bg(palette.slider_bar_bg)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(palette.slider_fill_bg)
                        .with_spring(
                            SharedString::from(format!("{id_prefix}-fill")),
                            SpringAnimation::new(palette.spring_slide)
                                .to(track_w * ratio)
                                .playback(playback),
                            move |el, w| el.w(px(w.clamp(0.0, track_w))),
                        ),
                ),
        )
        // Opaque pearl resting knob (identical to Settings slider!)
        .child(
            div()
                .absolute()
                .top(px((track_h - knob_h) * 0.5))
                .w(px(knob_w))
                .h(px(knob_h))
                .opacity(if hide_knob { 0.0 } else { 1.0 })
                .child(knob_body)
                .with_spring(
                    SharedString::from(format!("{id_prefix}-thumb")),
                    SpringAnimation::new(palette.spring_slide)
                        .to(thumb_target_x)
                        .playback(playback),
                    move |el, x| el.left(px(x.clamp(0.0, max_thumb_x))),
                ),
        )
        // Real crystal-clear Snell Liquid Glass water droplet ON TOP of the blue bar!
        .when_some(drag_droplet, |el, droplet| {
            el.child(glass_snell_droplet_layer(
                format!("{id_prefix}-snell-pop"),
                drag_center_x,
                drag_top,
                lens_w,
                lens_h,
                droplet,
            ))
        })
        .into_any_element()
}
