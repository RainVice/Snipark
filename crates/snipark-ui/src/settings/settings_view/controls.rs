use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnimationExt, AnyElement, App, BoxShadow, Entity, MouseButton, ObjectFit, RenderImage,
    SpringAnimation, SpringPlayback, Window, div, img, prelude::*, px, rgb, rgba,
};
use snipark_domain::{GlassSettings, Rect};

use crate::shared::config_store::SettingsTab;
use crate::shared::glass_controls::{StripCaptureParams, StripLensSession};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    GLASS_SHADOW_PAD, LENS_SHADOW_PAD, LensSpec, SPRING_GLASS_PRESS, SPRING_SLIDE_CAPSULE,
    SPRING_SOLID_SNAP, SPRING_TOGGLE_THUMB, spring_for_motion, synthesize_slider_lens_droplet,
    synthesize_switch_lens_droplet,
};
use crate::shared::text_input::TextInput;
use crate::shared::theme::{RADIUS_CARD, RADIUS_MENU_ITEM, ThemeTokens};
use crate::shared::ui_kit::{
    TrackPillMetric, drop_render_image, render_behind_text_glass_capsule,
    render_snell_lens_overlay, replace_render_image,
};

use super::SettingsWindowView;

// Fixed single-row segmented control metrics (zero Y-axis or height wobble during drag)
pub(super) const SEG_TRACK_H: f32 = 34.0;
pub(super) const SEG_TRACK_PAD: f32 = 3.0;
pub(super) const SEG_ITEM_H: f32 = 28.0;
pub(super) const SEG_LENS_H: f32 = 36.0;
pub(super) const SEG_STRIP_PAD: f32 = 8.0;

// Fixed Apple Liquid Glass toggle switch metrics
pub(super) const SWITCH_GLASS_W: f32 = 52.0;
pub(super) const SWITCH_GLASS_H: f32 = 28.0;
pub(super) const SWITCH_GLASS_THUMB_W: f32 = 28.0;
pub(super) const SWITCH_GLASS_THUMB_H: f32 = 22.0;
pub(super) const SWITCH_GLASS_THUMB_TOP: f32 = 3.0;
pub(super) const SWITCH_GLASS_LENS_W: f32 = 36.0;
pub(super) const SWITCH_GLASS_LENS_H: f32 = 26.0;
pub(super) const SWITCH_GLASS_TRAVEL: f32 = 18.0;
pub(super) const SWITCH_GLASS_CENTER_BASE: f32 = 17.0;

pub(super) const SWITCH_SOLID_W: f32 = 42.0;
pub(super) const SWITCH_SOLID_H: f32 = 24.0;
pub(super) const SWITCH_SOLID_THUMB_W: f32 = 20.0;
pub(super) const SWITCH_SOLID_THUMB_H: f32 = 20.0;
pub(super) const SWITCH_SOLID_TRAVEL: f32 = 18.0;

// Fixed Apple Liquid Glass slider metrics
pub(super) const SLIDER_TRACK_W: f32 = 172.0;
pub(super) const SLIDER_TRACK_H: f32 = 28.0;
pub(super) const SLIDER_BAR_H: f32 = 6.0;
pub(super) const SLIDER_GLASS_KNOB_W: f32 = 26.0;
pub(super) const SLIDER_GLASS_KNOB_H: f32 = 16.0;
pub(super) const SLIDER_GLASS_LENS_W: f32 = 36.0;
pub(super) const SLIDER_GLASS_LENS_H: f32 = 22.0;
pub(super) const SLIDER_SOLID_KNOB_SIZE: f32 = 16.0;

pub(super) type ToggleClickHandler = Rc<dyn Fn(&mut App) + 'static>;
pub(super) type SliderChangeHandler = Rc<dyn Fn(u8, &mut App) + 'static>;
pub(super) type SegmentClickHandler = Rc<dyn Fn(&mut App) + 'static>;
pub(super) type SegmentRectStore = Rc<RefCell<HashMap<String, Vec<TrackPillMetric>>>>;

#[derive(Clone, Copy, Debug)]
pub(super) struct SegmentTrackGeometry {
    pub(super) items_origin_x: f32,
    pub(super) items_origin_y: f32,
    pub(super) items_width: f32,
}

pub(super) struct ActiveToggleDrag {
    pub(super) id: &'static str,
    pub(super) track_left: f32,
    pub(super) travel: f32,
    pub(super) thumb_center_offset: f32,
    pub(super) start_x: f32,
    pub(super) initial_checked: bool,
    pub(super) current_t: f32,
    pub(super) moved: bool,
    pub(super) allow_drag: bool,
    pub(super) on_toggle: ToggleClickHandler,
    pub(super) lens_key: Option<(i32, bool, GlassSettings)>,
    pub(super) lens_img: Option<Arc<RenderImage>>,
}

pub(super) struct ActiveSliderDrag {
    pub(super) id: &'static str,
    pub(super) track_left: f32,
    pub(super) track_width: f32,
    pub(super) min: u8,
    pub(super) max: u8,
    pub(super) step: u8,
    pub(super) current_ratio: f32,
    pub(super) last_emitted: u8,
    pub(super) on_change: SliderChangeHandler,
    pub(super) lens_key: Option<(i32, bool, GlassSettings)>,
    pub(super) lens_img: Option<Arc<RenderImage>>,
}

pub(super) struct ActiveSegmentDrag {
    pub(super) control_id: &'static str,
    pub(super) items_origin_x: f32,
    pub(super) rects: Vec<TrackPillMetric>,
    pub(super) initial_idx: usize,
    pub(super) hover_idx: usize,
    pub(super) center_x: f32,
    pub(super) pill_w: f32,
    pub(super) start_x: f32,
    pub(super) moved: bool,
    pub(super) commits: Vec<SegmentClickHandler>,
    pub(super) lens: StripLensSession,
}

pub(super) enum ActiveControlDrag {
    Toggle(ActiveToggleDrag),
    Slider(ActiveSliderDrag),
    Segment(ActiveSegmentDrag),
}

impl ActiveControlDrag {
    /// Frees any cached Snell lens `RenderImage` from GPUI's GPU sprite atlas immediately.
    pub(super) fn drop_lens_image(&mut self, window: Option<&mut Window>, cx: &mut App) {
        match self {
            Self::Toggle(t) => drop_render_image(&mut t.lens_img, window, cx),
            Self::Slider(s) => drop_render_image(&mut s.lens_img, window, cx),
            Self::Segment(seg) => seg.lens.release(window, cx),
        }
    }
}

#[derive(Default)]
pub(super) struct SettingsDragController {
    pub(super) active: Option<ActiveControlDrag>,
    pub(super) pressed_btn: Option<&'static str>,
    pub(super) next_drag_epoch: u64,
    pub(super) toggle_tracks: HashMap<&'static str, (f32, f32)>,
    pub(super) slider_tracks: HashMap<&'static str, (f32, f32)>,
    pub(super) segment_tracks: HashMap<&'static str, SegmentTrackGeometry>,
}

#[derive(Clone)]
pub(super) struct SettingsVisualStyle {
    pub(super) view: Entity<SettingsWindowView>,
    pub(super) theme: ThemeTokens,
    pub(super) glass: GlassSettings,
    pub(super) is_glass: bool,
    pub(super) capture_excluded: bool,
    pub(super) reduce_motion: bool,
    pub(super) segment_rects: SegmentRectStore,
    pub(super) drag: Rc<RefCell<SettingsDragController>>,
}

pub(super) struct SegmentChoice {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) active: bool,
    pub(super) on_select: SegmentClickHandler,
}

#[derive(Clone, Copy)]
pub(super) struct SliderRowSpec {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) value: u8,
    pub(super) min: u8,
    pub(super) max: u8,
    pub(super) step: u8,
}

pub(super) fn snap_slider_value(min: u8, max: u8, step: u8, ratio: f32) -> u8 {
    let clamped_r = ratio.clamp(0.0, 1.0);
    let span = f32::from(max.saturating_sub(min));
    let raw = f32::from(min) + clamped_r * span;
    let step_f = f32::from(step.max(1));
    let snapped = f32::from(min) + ((raw - f32::from(min)) / step_f).round() * step_f;
    (snapped.round() as i32).clamp(i32::from(min), i32::from(max)) as u8
}

pub(super) fn tab_icon_badge(tab: SettingsTab, box_size: f32, icon_size: f32) -> AnyElement {
    div()
        .flex_shrink_0()
        .size(px(box_size))
        .rounded(px(6.0))
        .bg(tab.badge_color())
        .flex()
        .items_center()
        .justify_center()
        .shadow(vec![
            BoxShadow::new(px(0.0), px(1.0), rgba(0x00000028).into()).blur_radius(px(2.0)),
        ])
        .child(icon(tab.icon(), icon_size, gpui::white()))
        .into_any_element()
}

pub(super) fn section_label(theme: ThemeTokens, label: &'static str) -> AnyElement {
    div()
        .px(px(4.0))
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(theme.text_tertiary)
        .child(label)
        .into_any_element()
}

/// Grouped setting card with inset `16px` hairline dividers between rows (never nested).
/// Uses `overflow_visible` so dragged Snell's-law refraction droplets breathe cleanly beyond card edges.
pub(super) fn setting_card(style: &SettingsVisualStyle, rows: Vec<AnyElement>) -> AnyElement {
    let theme = style.theme;
    let mut container = div()
        .w_full()
        .min_w_0()
        .py(px(2.0))
        .rounded(px(RADIUS_CARD))
        .bg(if style.is_glass {
            theme.settings_glass_card_bg
        } else {
            theme.solid_card_bg
        })
        .border_1()
        .border_color(if style.is_glass {
            theme.settings_glass_rim
        } else {
            theme.border
        })
        .when(style.is_glass, |el| el.shadow(theme.control_lift_shadow()))
        .flex()
        .flex_col();

    for (idx, row) in rows.into_iter().enumerate() {
        if idx > 0 {
            container = container.child(
                div()
                    .w_full()
                    .px(px(16.0))
                    .child(div().h(px(1.0)).w_full().bg(theme.divider)),
            );
        }
        container = container.child(row);
    }
    container.into_any_element()
}

/// Standard inset container (`16px` horizontal, `12px` vertical) for custom rows inside `setting_card`.
pub(super) fn card_body_row() -> gpui::Div {
    div().w_full().min_w_0().px(px(16.0)).py(px(12.0))
}

/// Standard inset muted/secondary notice or empty-state text row inside `setting_card`.
pub(super) fn card_notice_row(
    text: &'static str,
    color: gpui::Hsla,
    leading_icon: Option<(Icon, gpui::Hsla)>,
) -> AnyElement {
    let mut row = card_body_row()
        .text_size(px(11.5))
        .line_height(px(16.5))
        .text_color(color);
    if let Some((ic, ic_color)) = leading_icon {
        row = row
            .flex()
            .items_start()
            .gap(px(8.0))
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(2.0))
                    .child(icon(ic, 13.0, ic_color)),
            )
            .child(div().flex_1().min_w_0().child(text));
    } else {
        row = row.child(text);
    }
    row.into_any_element()
}

pub(super) fn card_control_row(
    theme: ThemeTokens,
    label: &'static str,
    control: impl IntoElement,
) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(11.0))
        .child(
            div()
                .min_w_0()
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .child(label),
        )
        .child(control)
        .into_any_element()
}

/// Shared jelly press-swell animation for opaque pearl resting thumbs on toggles and sliders.
fn render_pearl_thumb_swell(
    anim_id: gpui::SharedString,
    is_dragging: bool,
    reduce_motion: bool,
    border_rgba: u32,
    theme: ThemeTokens,
) -> AnyElement {
    let press_spring = spring_for_motion(SPRING_GLASS_PRESS, reduce_motion);
    let dx_amp = if reduce_motion { 0.0 } else { 3.5 };
    let dy_amp = if reduce_motion { 0.0 } else { 2.2 };
    div()
        .size_full()
        .rounded_full()
        .bg(rgb(0xFFFFFF))
        .border_1()
        .border_color(rgba(border_rgba))
        .shadow(theme.control_lift_shadow())
        .with_spring(
            anim_id,
            SpringAnimation::new(press_spring).to(if is_dragging { 1.0 } else { 0.0 }),
            move |el, p| {
                let dx = p * dx_amp;
                let dy = p * dy_amp;
                el.mt(px(-dy))
                    .mb(px(-dy))
                    .ml(px(-dx))
                    .mr(px(-dx))
                    .opacity((1.0 - p * 1.45).clamp(0.0, 1.0))
            },
        )
        .into_any_element()
}

struct DropletPopSpec {
    left_px: f32,
    top_px: f32,
    full_w: f32,
    full_h: f32,
    min_h: f32,
    reduce_motion: bool,
}

/// Shared Snell's-law droplet pop animation mounted ON TOP of toggle and slider tracks.
fn render_droplet_pop_overlay(
    anim_id: gpui::SharedString,
    lens_arc: Arc<RenderImage>,
    spec: DropletPopSpec,
) -> AnyElement {
    let press_spring = spring_for_motion(SPRING_GLASS_PRESS, spec.reduce_motion);
    let pop_x = if spec.reduce_motion { 0.0 } else { 4.5 };
    let pop_y = if spec.reduce_motion { 0.0 } else { 3.5 };
    div()
        .absolute()
        .left(px(spec.left_px))
        .top(px(spec.top_px))
        .w(px(spec.full_w))
        .h(px(spec.full_h))
        .child(img(lens_arc).size_full().object_fit(ObjectFit::Fill))
        .with_spring(
            anim_id,
            SpringAnimation::new(press_spring).to(1.0).from(0.0),
            move |el, p| {
                let dx = (1.0 - p) * -pop_x;
                let dy = (1.0 - p) * -pop_y;
                el.left(px(spec.left_px - dx))
                    .top(px(spec.top_px - dy))
                    .w(px((spec.full_w + dx * 2.0).max(16.0)))
                    .h(px((spec.full_h + dy * 2.0).max(spec.min_h)))
                    .opacity((p * 1.9).clamp(0.0, 1.0))
            },
        )
        .into_any_element()
}

/// Apple macOS 26 / iOS 26 fixed-height press-drag-release Liquid Glass segmented control.
/// Reuses `shared::glass_controls::StripLensSession` and `shared::ui_kit` so every replaced
/// GPU lens tile is released immediately without atlas leaks.
pub(super) fn segmented_control(
    control_id: &'static str,
    style: &SettingsVisualStyle,
    choices: Vec<SegmentChoice>,
    cx: &mut App,
) -> AnyElement {
    let theme = style.theme;
    let is_glass = style.is_glass;
    let glass = style.glass;
    let capture_excluded = style.capture_excluded;
    let reduce_motion = style.reduce_motion;
    let view_entity = style.view.clone();
    let item_count = choices.len();
    let active_idx = choices.iter().position(|c| c.active);

    struct SegDragRender {
        center_x: f32,
        pill_w: f32,
        lens: Option<Arc<RenderImage>>,
        has_strip: bool,
    }
    let (active_seg_drag, hide_rest_pill): (Option<SegDragRender>, bool) = {
        let mut ctrl = style.drag.borrow_mut();
        match ctrl.active.as_mut() {
            Some(ActiveControlDrag::Segment(seg)) if seg.control_id == control_id => {
                let hide = seg.lens.should_hide_resting_pill(is_glass);
                let lens_w = (seg.pill_w + 10.0).max(38.0);
                let has_strip = seg.lens.strip.is_some();
                let lens = seg.lens.resolve_segmented_droplet(
                    LensSpec {
                        track_w: 0.0,
                        track_h: SEG_TRACK_H,
                        center_x: SEG_TRACK_PAD + seg.center_x,
                        center_y: SEG_TRACK_H * 0.5,
                        lens_w,
                        lens_h: SEG_LENS_H,
                        is_dark: theme.is_dark,
                        accent_rgb: None,
                        settings: glass,
                        center_magnify: true,
                    },
                    None,
                    cx,
                );
                (
                    Some(SegDragRender {
                        center_x: seg.center_x,
                        pill_w: seg.pill_w,
                        lens,
                        has_strip,
                    }),
                    hide,
                )
            }
            _ => (None, false),
        }
    };
    let is_dragging = active_seg_drag.is_some();
    let highlighted_idx = if is_dragging {
        match style.drag.borrow().active.as_ref() {
            Some(ActiveControlDrag::Segment(s)) if s.control_id == control_id => Some(s.hover_idx),
            _ => active_idx,
        }
    } else {
        active_idx
    };

    let measured_row: Option<Vec<TrackPillMetric>> = {
        let map = style.segment_rects.borrow();
        map.get(control_id)
            .filter(|v| v.len() == item_count)
            .cloned()
    };
    let rest_pill = active_idx.and_then(|i| measured_row.as_ref().and_then(|v| v.get(i).copied()));
    let has_slider = rest_pill.is_some();
    let seg_spring = spring_for_motion(
        if is_glass {
            SPRING_SLIDE_CAPSULE
        } else {
            SPRING_SOLID_SNAP
        },
        reduce_motion,
    );

    let rest_pill_bg: gpui::Hsla = if !is_glass {
        theme.solid_card_bg
    } else if theme.is_dark {
        rgba(0xFFFFFF2E).into()
    } else {
        rgba(0xFFFFFFF0).into()
    };
    let rest_pill_border: gpui::Hsla = if !is_glass {
        theme.border
    } else if theme.is_dark {
        rgba(0xFFFFFF36).into()
    } else {
        rgba(0xFFFFFFF2).into()
    };
    let track_bg: gpui::Hsla = if !is_glass {
        theme.input_bg
    } else if theme.is_dark {
        rgba(0x00000057).into()
    } else {
        rgba(0x0F172A12).into()
    };

    let rects_store = style.segment_rects.clone();
    let drag_store_prepaint = style.drag.clone();
    let key_owned = control_id.to_string();

    let all_commits: Vec<SegmentClickHandler> =
        choices.iter().map(|c| c.on_select.clone()).collect();
    let drag_for_choices = style.drag.clone();
    let row_for_choices = measured_row.clone();

    let items_row = div()
        .relative()
        .h(px(SEG_ITEM_H))
        .flex()
        .items_center()
        .gap(px(2.0))
        .on_children_prepainted(move |bounds, window, _cx| {
            if bounds.is_empty() {
                return;
            }
            let origin_x = bounds[0].origin.x.as_f32();
            let origin_y = bounds[0].origin.y.as_f32();
            let total_w = bounds
                .last()
                .map(|b| (b.origin.x.as_f32() + b.size.width.as_f32()) - origin_x)
                .unwrap_or(0.0);
            drag_store_prepaint.borrow_mut().segment_tracks.insert(
                control_id,
                SegmentTrackGeometry {
                    items_origin_x: origin_x,
                    items_origin_y: origin_y,
                    items_width: total_w,
                },
            );
            let next: Vec<TrackPillMetric> = bounds
                .iter()
                .map(|b| TrackPillMetric {
                    left: b.origin.x.as_f32() - origin_x,
                    width: b.size.width.as_f32(),
                })
                .collect();
            let changed = {
                let map = rects_store.borrow();
                map.get(&key_owned).is_none_or(|prev| {
                    prev.len() != next.len()
                        || prev.iter().zip(next.iter()).any(|(a, b)| {
                            (a.left - b.left).abs() > 0.5 || (a.width - b.width).abs() > 0.5
                        })
                })
            };
            if changed {
                rects_store.borrow_mut().insert(key_owned.clone(), next);
                window.refresh();
            }
        })
        .children(choices.into_iter().enumerate().map(move |(idx, choice)| {
            let active = highlighted_idx == Some(idx);
            let on_click = choice.on_select;
            let commits_clone = all_commits.clone();
            let drag_c = drag_for_choices.clone();
            let rects_opt = row_for_choices.clone();
            let view_c = view_entity.clone();
            div()
                .id(gpui::SharedString::from(choice.id))
                .relative()
                .cursor_pointer()
                .h(px(SEG_ITEM_H))
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .when(is_glass, |el| el.rounded_full())
                .when(!is_glass, |el| el.rounded(px(6.0)))
                .bg(if active && !has_slider && !hide_rest_pill {
                    rest_pill_bg
                } else {
                    gpui::transparent_black()
                })
                .when(active && !has_slider && !hide_rest_pill, |el| {
                    el.shadow(theme.control_lift_shadow())
                })
                .hover(|s| {
                    if active || is_dragging {
                        s
                    } else {
                        s.bg(theme.row_hover_bg)
                    }
                })
                .text_size(px(12.0))
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(if active {
                    theme.text_primary
                } else {
                    theme.text_secondary
                })
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if let Some(rects) = rects_opt.as_ref()
                        && let Some(&metric) = rects.get(idx)
                    {
                        let center_x = metric.left + metric.width * 0.5;
                        let (drag_epoch, items_origin_x, items_origin_y, items_width) = {
                            let mut ctrl = drag_c.borrow_mut();
                            if let Some(mut prev) = ctrl.active.take() {
                                prev.drop_lens_image(Some(window), cx);
                            }
                            ctrl.next_drag_epoch = ctrl.next_drag_epoch.wrapping_add(1);
                            let epoch = ctrl.next_drag_epoch;
                            let geom = ctrl.segment_tracks.get(control_id).copied();
                            let ox = geom
                                .map(|g| g.items_origin_x)
                                .unwrap_or_else(|| ev.position.x.as_f32() - center_x);
                            let oy = geom
                                .map(|g| g.items_origin_y)
                                .unwrap_or_else(|| ev.position.y.as_f32() - SEG_ITEM_H * 0.5);
                            let iw = geom.map(|g| g.items_width).unwrap_or_else(|| {
                                rects
                                    .last()
                                    .map(|m| m.left + m.width)
                                    .unwrap_or(metric.width)
                            });
                            (epoch, ox, oy, iw)
                        };

                        let shadow_pad_logical = if window.is_maximized() {
                            0.0
                        } else {
                            GLASS_SHADOW_PAD
                        };
                        let track_rect = Rect::new(
                            items_origin_x - SEG_TRACK_PAD,
                            items_origin_y - SEG_TRACK_PAD,
                            items_width + SEG_TRACK_PAD * 2.0,
                            SEG_TRACK_H,
                        );
                        let start_x = ev.position.x.as_f32();
                        let rects_cloned = rects.clone();
                        let commits_c = commits_clone.clone();

                        view_c.update(cx, |this, cx| {
                            let lens = StripLensSession::begin_capture(
                                StripCaptureParams {
                                    epoch: drag_epoch,
                                    track_rect,
                                    pad: SEG_STRIP_PAD,
                                    shadow_pad_logical,
                                    capture_excluded,
                                    is_glass,
                                },
                                window,
                                cx,
                                |this, epoch, captured, cx| {
                                    let mut ctrl = this.drag.borrow_mut();
                                    if let Some(ActiveControlDrag::Segment(s)) =
                                        ctrl.active.as_mut()
                                        && s.lens.complete_capture(epoch, captured)
                                    {
                                        drop(ctrl);
                                        cx.notify();
                                    }
                                },
                            );
                            this.drag.borrow_mut().active =
                                Some(ActiveControlDrag::Segment(ActiveSegmentDrag {
                                    control_id,
                                    items_origin_x,
                                    rects: rects_cloned,
                                    initial_idx: idx,
                                    hover_idx: idx,
                                    center_x,
                                    pill_w: metric.width,
                                    start_x,
                                    moved: false,
                                    commits: commits_c,
                                    lens,
                                }));
                        });
                        window.refresh();
                    } else {
                        let cb = on_click.clone();
                        cx.defer(move |cx| cb(cx));
                    }
                })
                .child(choice.label)
        }));

    let lens_behind = active_seg_drag
        .as_ref()
        .filter(|d| !d.has_strip)
        .and_then(|d| {
            d.lens.clone().map(|img_arc| {
                render_behind_text_glass_capsule(
                    gpui::SharedString::from(format!("seg-lens-pop-{control_id}")),
                    img_arc,
                    d.center_x,
                    SEG_ITEM_H,
                    (d.pill_w + 10.0).max(38.0),
                    SEG_LENS_H,
                    reduce_motion,
                )
            })
        });
    let lens_on_top = active_seg_drag
        .as_ref()
        .filter(|d| d.has_strip)
        .and_then(|d| {
            d.lens.clone().map(|img_arc| {
                render_snell_lens_overlay(
                    gpui::SharedString::from(format!("seg-snell-pop-{control_id}")),
                    img_arc,
                    d.center_x,
                    SEG_ITEM_H,
                    (d.pill_w + 10.0).max(38.0),
                    SEG_LENS_H,
                    reduce_motion,
                )
            })
        });

    let rest_capsule = rest_pill.filter(|_| !hide_rest_pill).map(|metric| {
        let (target_left, target_w) = if let Some(d) = active_seg_drag.as_ref() {
            (d.center_x - d.pill_w * 0.5, d.pill_w)
        } else {
            (metric.left, metric.width)
        };
        let playback = if is_dragging {
            SpringPlayback::Completed
        } else {
            SpringPlayback::Running
        };
        let pill = div()
            .absolute()
            .top_0()
            .h(px(SEG_ITEM_H))
            .when(is_glass, |el| el.rounded_full())
            .when(!is_glass, |el| el.rounded(px(6.0)))
            .bg(rest_pill_bg)
            .border_1()
            .border_color(rest_pill_border)
            .shadow(theme.control_lift_shadow());

        pill.with_spring(
            gpui::SharedString::from(format!("seg-w-{control_id}")),
            SpringAnimation::new(seg_spring)
                .to(target_w.max(24.0))
                .playback(playback),
            |el, w| el.w(px(w.max(20.0))),
        )
        .with_spring(
            gpui::SharedString::from(format!("seg-x-{control_id}")),
            SpringAnimation::new(seg_spring)
                .to(target_left.max(0.0))
                .playback(playback),
            |el, x| el.map_element(|d| d.left(px(x.max(0.0)))),
        )
        .into_any_element()
    });

    div()
        .relative()
        .flex_shrink_0()
        .h(px(SEG_TRACK_H))
        .p(px(SEG_TRACK_PAD))
        .when(is_glass, |el| el.rounded_full())
        .when(!is_glass, |el| el.rounded(px(8.0)))
        .bg(track_bg)
        .border_1()
        .border_color(if is_glass {
            theme.settings_glass_rim
        } else {
            theme.divider
        })
        .flex()
        .items_center()
        .child(
            div()
                .relative()
                .h(px(SEG_ITEM_H))
                .flex()
                .items_center()
                .when_some(rest_capsule, |el, pill| el.child(pill))
                .when_some(lens_behind, |el, lens| el.child(lens))
                .child(items_row)
                .when_some(lens_on_top, |el, lens| el.child(lens)),
        )
        .into_any_element()
}

pub(super) fn radio_card_row(
    id: String,
    label: &'static str,
    active: bool,
    theme: ThemeTokens,
    on_select: impl Fn(&mut App) + 'static,
) -> AnyElement {
    div()
        .id(gpui::SharedString::from(id))
        .mx(px(4.0))
        .my(px(2.0))
        .min_w_0()
        .cursor_pointer()
        .rounded(px(RADIUS_MENU_ITEM))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(12.0))
        .py(px(10.0))
        .hover(|s| s.bg(theme.row_hover_bg))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            on_select(cx);
        })
        .child(
            div()
                .min_w_0()
                .text_size(px(13.0))
                .font_weight(if active {
                    gpui::FontWeight::MEDIUM
                } else {
                    gpui::FontWeight::NORMAL
                })
                .text_color(theme.text_primary)
                .child(label),
        )
        .child(
            div()
                .flex_shrink_0()
                .size(px(18.0))
                .rounded_full()
                .bg(if active {
                    theme.accent_solid
                } else {
                    gpui::transparent_black()
                })
                .border_1()
                .border_color(if active {
                    theme.accent_solid
                } else {
                    theme.border
                })
                .flex()
                .items_center()
                .justify_center()
                .when(active, |el| {
                    el.child(icon(Icon::Check, 11.0, theme.text_on_accent))
                }),
        )
        .into_any_element()
}

/// Apple iOS 26 / macOS 26 interactive press-drag-release Liquid Glass toggle switch.
/// Properly frees replaced Snell lens GPU images via `replace_render_image`.
pub(super) fn toggle_card_row(
    id: &'static str,
    label: &'static str,
    description: Option<&'static str>,
    checked: bool,
    style: &SettingsVisualStyle,
    on_toggle: impl Fn(&mut App) + 'static,
    cx: &mut App,
) -> AnyElement {
    let theme = style.theme;
    let is_glass = style.is_glass;
    let glass = style.glass;
    let reduce_motion = style.reduce_motion;
    let spring_id = gpui::SharedString::from(format!("switch-knob-{id}"));
    let on_toggle_rc: ToggleClickHandler = Rc::new(on_toggle);

    let active_drag: Option<(f32, Option<Arc<RenderImage>>)> = {
        let mut ctrl = style.drag.borrow_mut();
        match ctrl.active.as_mut() {
            Some(ActiveControlDrag::Toggle(t)) if t.id == id => {
                let lens_img = if is_glass {
                    let key = ((t.current_t * 100.0).round() as i32, theme.is_dark, glass);
                    if t.lens_key != Some(key) {
                        let next_img = synthesize_switch_lens_droplet(
                            t.current_t,
                            LensSpec {
                                track_w: SWITCH_GLASS_W,
                                track_h: SWITCH_GLASS_H,
                                center_x: 0.0,
                                center_y: SWITCH_GLASS_H * 0.5,
                                lens_w: SWITCH_GLASS_LENS_W,
                                lens_h: SWITCH_GLASS_LENS_H,
                                is_dark: theme.is_dark,
                                accent_rgb: None,
                                settings: glass,
                                center_magnify: true,
                            },
                        );
                        replace_render_image(&mut t.lens_img, next_img, None, cx);
                        t.lens_key = Some(key);
                    }
                    t.lens_img.clone()
                } else {
                    None
                };
                Some((t.current_t, lens_img))
            }
            _ => None,
        }
    };
    let is_dragging = active_drag.is_some();
    let live_t = active_drag
        .as_ref()
        .map(|(t, _)| *t)
        .unwrap_or(if checked { 1.0 } else { 0.0 });
    let visual_checked = if is_dragging { live_t >= 0.5 } else { checked };
    let playback = if is_dragging {
        SpringPlayback::Completed
    } else {
        SpringPlayback::Running
    };
    let thumb_spring = spring_for_motion(
        if is_glass {
            SPRING_TOGGLE_THUMB
        } else {
            SPRING_SOLID_SNAP
        },
        reduce_motion,
    );

    let switch_track = if is_glass {
        let target_x = live_t.clamp(0.0, 1.0) * SWITCH_GLASS_TRAVEL;
        let lens_img = active_drag.and_then(|(_, img_arc)| img_arc);
        let lens_center_x = SWITCH_GLASS_CENTER_BASE + live_t * SWITCH_GLASS_TRAVEL;
        let lens_left_px = lens_center_x - SWITCH_GLASS_LENS_W * 0.5 - LENS_SHADOW_PAD;
        let lens_top_px = 1.0 - LENS_SHADOW_PAD;
        let lens_full_w = SWITCH_GLASS_LENS_W + LENS_SHADOW_PAD * 2.0;
        let lens_full_h = SWITCH_GLASS_LENS_H + LENS_SHADOW_PAD * 2.0;

        div()
            .flex_shrink_0()
            .relative()
            .w(px(SWITCH_GLASS_W))
            .h(px(SWITCH_GLASS_H))
            .rounded_full()
            .bg(if visual_checked {
                theme.accent_solid
            } else {
                theme.toggle_track_off
            })
            .child(
                div()
                    .absolute()
                    .top(px(SWITCH_GLASS_THUMB_TOP))
                    .w(px(SWITCH_GLASS_THUMB_W))
                    .h(px(SWITCH_GLASS_THUMB_H))
                    .child(render_pearl_thumb_swell(
                        gpui::SharedString::from(format!("switch-swell-{id}")),
                        is_dragging,
                        reduce_motion,
                        0x0F172A18,
                        theme,
                    ))
                    .with_spring(
                        spring_id,
                        SpringAnimation::new(thumb_spring)
                            .to(target_x)
                            .playback(playback),
                        |el, x| el.left(px(3.0 + x.clamp(0.0, SWITCH_GLASS_TRAVEL))),
                    ),
            )
            .when_some(lens_img, |el, lens_arc| {
                el.child(render_droplet_pop_overlay(
                    gpui::SharedString::from(format!("switch-lens-pop-{id}")),
                    lens_arc,
                    DropletPopSpec {
                        left_px: lens_left_px,
                        top_px: lens_top_px,
                        full_w: lens_full_w,
                        full_h: lens_full_h,
                        min_h: 16.0,
                        reduce_motion,
                    },
                ))
            })
    } else {
        let target_x = live_t.clamp(0.0, 1.0) * SWITCH_SOLID_TRAVEL;
        div()
            .flex_shrink_0()
            .relative()
            .w(px(SWITCH_SOLID_W))
            .h(px(SWITCH_SOLID_H))
            .rounded_full()
            .bg(if visual_checked {
                theme.accent_solid
            } else {
                theme.toggle_track_off
            })
            .child(
                div()
                    .absolute()
                    .top(px(2.0))
                    .w(px(SWITCH_SOLID_THUMB_W))
                    .h(px(SWITCH_SOLID_THUMB_H))
                    .rounded_full()
                    .bg(gpui::white())
                    .shadow(theme.control_lift_shadow())
                    .with_spring(
                        spring_id,
                        SpringAnimation::new(thumb_spring)
                            .to(target_x)
                            .playback(playback),
                        |el, x| el.left(px(2.0 + x.clamp(0.0, SWITCH_SOLID_TRAVEL))),
                    ),
            )
    };

    let drag_prepaint = style.drag.clone();
    let drag_down = style.drag.clone();
    let track_wrapper = div()
        .flex_shrink_0()
        .on_children_prepainted(move |bounds, _, _| {
            if let Some(b) = bounds.first() {
                drag_prepaint
                    .borrow_mut()
                    .toggle_tracks
                    .insert(id, (b.origin.x.as_f32(), b.size.width.as_f32()));
            }
        })
        .child(switch_track);

    div()
        .id(id)
        .mx(px(4.0))
        .my(px(2.0))
        .min_w_0()
        .cursor_pointer()
        .rounded(px(RADIUS_MENU_ITEM))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .px(px(12.0))
        .py(px(10.0))
        .hover(|s| s.bg(theme.row_hover_bg))
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let px_x = ev.position.x.as_f32();
            let mut ctrl = drag_down.borrow_mut();
            if let Some(mut prev) = ctrl.active.take() {
                prev.drop_lens_image(Some(window), cx);
            }
            let fallback_w = if is_glass {
                SWITCH_GLASS_W
            } else {
                SWITCH_SOLID_W
            };
            let (track_left, track_w) = ctrl
                .toggle_tracks
                .get(id)
                .copied()
                .unwrap_or((px_x - fallback_w * 0.5, fallback_w));
            let allow_drag = px_x >= track_left - 12.0 && px_x <= track_left + track_w + 12.0;
            ctrl.active = Some(ActiveControlDrag::Toggle(ActiveToggleDrag {
                id,
                track_left,
                travel: if is_glass {
                    SWITCH_GLASS_TRAVEL
                } else {
                    SWITCH_SOLID_TRAVEL
                },
                thumb_center_offset: if is_glass {
                    SWITCH_GLASS_CENTER_BASE
                } else {
                    12.0
                },
                start_x: px_x,
                initial_checked: checked,
                current_t: if checked { 1.0 } else { 0.0 },
                moved: false,
                allow_drag,
                on_toggle: on_toggle_rc.clone(),
                lens_key: None,
                lens_img: None,
            }));
            drop(ctrl);
            window.refresh();
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child(label),
                )
                .when_some(description, |el, desc| {
                    el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(11.5))
                            .line_height(px(16.5))
                            .text_color(theme.text_tertiary)
                            .child(desc),
                    )
                }),
        )
        .child(track_wrapper)
        .into_any_element()
}

pub(super) fn form_field_row(
    theme: ThemeTokens,
    label: &'static str,
    input: Entity<TextInput>,
    trailing: Option<AnyElement>,
    success_hint: Option<&'static str>,
    error_hint: Option<&'static str>,
) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .px(px(16.0))
        .py(px(11.0))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .child(label),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().flex_1().min_w_0().child(input))
                .when_some(trailing, |el, extra| el.child(extra)),
        )
        .when_some(error_hint, |el, hint| {
            el.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.5))
                    .text_color(theme.danger)
                    .child(icon(Icon::AlertTriangle, 11.5, theme.danger))
                    .child(div().min_w_0().w_full().child(hint)),
            )
        })
        .when_some(
            if error_hint.is_none() {
                success_hint
            } else {
                None
            },
            |el, hint| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(px(11.5))
                        .text_color(theme.success)
                        .child(icon(Icon::Check, 11.5, theme.success))
                        .child(div().min_w_0().w_full().child(hint)),
                )
            },
        )
        .into_any_element()
}

pub(super) fn stat_card_row(theme: ThemeTokens, label: &'static str, value: String) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(11.0))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(13.0))
                .text_color(theme.text_secondary)
                .child(label),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_family("monospace")
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.text_primary)
                .child(value),
        )
        .into_any_element()
}

/// Shared `28×28px` stepper button (`−` / `+`) for optical slider rows.
fn slider_stepper_button(
    id: gpui::SharedString,
    glyph: &'static str,
    enabled: bool,
    target_val: u8,
    is_glass: bool,
    theme: ThemeTokens,
    cb: SliderChangeHandler,
) -> AnyElement {
    div()
        .id(id)
        .size(px(28.0))
        .when(is_glass, |el| el.rounded_full())
        .when(!is_glass, |el| el.rounded(px(6.0)))
        .bg(theme.input_bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(if enabled {
            theme.text_primary
        } else {
            theme.text_muted
        })
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.row_hover_bg))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let cb_c = cb.clone();
                    cx.defer(move |cx| cb_c(target_val, cx));
                })
        })
        .child(glyph)
        .into_any_element()
}

/// Apple iOS 26 / macOS 26 interactive press-drag-release Liquid Glass slider.
/// Uses `SliderRowSpec` (zero `too_many_arguments`) and frees replaced Snell lens GPU images.
pub(super) fn glass_param_row(
    spec: SliderRowSpec,
    style: &SettingsVisualStyle,
    on_change: impl Fn(u8, &mut App) + 'static,
    cx: &mut App,
) -> AnyElement {
    let theme = style.theme;
    let is_glass = style.is_glass;
    let glass = style.glass;
    let reduce_motion = style.reduce_motion;
    let id = spec.id;
    let knob_w = if is_glass {
        SLIDER_GLASS_KNOB_W
    } else {
        SLIDER_SOLID_KNOB_SIZE
    };
    let knob_h = if is_glass {
        SLIDER_GLASS_KNOB_H
    } else {
        SLIDER_SOLID_KNOB_SIZE
    };
    let spring_cfg = spring_for_motion(
        if is_glass {
            SPRING_TOGGLE_THUMB
        } else {
            SPRING_SOLID_SNAP
        },
        reduce_motion,
    );

    let cb: SliderChangeHandler = Rc::new(on_change);
    let cb_dec = cb.clone();
    let cb_inc = cb.clone();
    let cb_drag = cb.clone();

    let clamped = spec.value.clamp(spec.min, spec.max);
    let span = spec.max.saturating_sub(spec.min).max(1) as f32;
    let rest_ratio = ((clamped.saturating_sub(spec.min)) as f32 / span).clamp(0.0, 1.0);
    let can_dec = clamped > spec.min;
    let can_inc = clamped < spec.max;
    let step_val = spec.step.max(1);
    let dec_val = clamped.saturating_sub(step_val).max(spec.min);
    let inc_val = clamped.saturating_add(step_val).min(spec.max);

    let active_drag: Option<(f32, Option<Arc<RenderImage>>)> = {
        let mut ctrl = style.drag.borrow_mut();
        match ctrl.active.as_mut() {
            Some(ActiveControlDrag::Slider(s)) if s.id == id => {
                let lens_img = if is_glass {
                    let key = (
                        (s.current_ratio * 200.0).round() as i32,
                        theme.is_dark,
                        glass,
                    );
                    if s.lens_key != Some(key) {
                        let next_img = synthesize_slider_lens_droplet(
                            s.current_ratio,
                            LensSpec {
                                track_w: SLIDER_TRACK_W,
                                track_h: SLIDER_TRACK_H,
                                center_x: 0.0,
                                center_y: SLIDER_TRACK_H * 0.5,
                                lens_w: SLIDER_GLASS_LENS_W,
                                lens_h: SLIDER_GLASS_LENS_H,
                                is_dark: theme.is_dark,
                                accent_rgb: None,
                                settings: glass,
                                center_magnify: true,
                            },
                            None,
                        );
                        replace_render_image(&mut s.lens_img, next_img, None, cx);
                        s.lens_key = Some(key);
                    }
                    s.lens_img.clone()
                } else {
                    None
                };
                Some((s.current_ratio, lens_img))
            }
            _ => None,
        }
    };
    let is_dragging = active_drag.is_some();
    let live_ratio = active_drag.as_ref().map(|(r, _)| *r).unwrap_or(rest_ratio);
    let lens_img = active_drag.and_then(|(_, img_arc)| img_arc);
    let playback = if is_dragging {
        SpringPlayback::Completed
    } else {
        SpringPlayback::Running
    };

    let max_thumb_x = (SLIDER_TRACK_W - knob_w).max(0.0);
    let thumb_target_x = (max_thumb_x * live_ratio).clamp(0.0, max_thumb_x);
    let lens_center_x = SLIDER_TRACK_W * live_ratio;
    let lens_left_px = lens_center_x - SLIDER_GLASS_LENS_W * 0.5 - LENS_SHADOW_PAD;
    let lens_top_px = (SLIDER_TRACK_H - SLIDER_GLASS_LENS_H) * 0.5 - LENS_SHADOW_PAD;

    let fill_spring_id = gpui::SharedString::from(format!("{id}-fill"));
    let thumb_spring_id = gpui::SharedString::from(format!("{id}-thumb"));

    let drag_prepaint = style.drag.clone();
    let drag_down = style.drag.clone();

    let bar_bg: gpui::Hsla = if !is_glass {
        theme.input_bg
    } else if theme.is_dark {
        rgba(0xFFFFFF26).into()
    } else {
        rgba(0x0F172A1F).into()
    };

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(10.0))
        .child(
            div()
                .min_w_0()
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .child(spec.label),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(slider_stepper_button(
                    gpui::SharedString::from(format!("{id}-dec")),
                    "−",
                    can_dec,
                    dec_val,
                    is_glass,
                    theme,
                    cb_dec,
                ))
                .child(
                    div()
                        .flex_shrink_0()
                        .on_children_prepainted(move |bounds, _, _| {
                            if let Some(b) = bounds.first() {
                                drag_prepaint
                                    .borrow_mut()
                                    .slider_tracks
                                    .insert(id, (b.origin.x.as_f32(), b.size.width.as_f32()));
                            }
                        })
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!("{id}-track")))
                                .relative()
                                .cursor_pointer()
                                .w(px(SLIDER_TRACK_W))
                                .h(px(SLIDER_TRACK_H))
                                .flex()
                                .items_center()
                                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                                    let px_x = ev.position.x.as_f32();
                                    let (track_left, track_width) = {
                                        let ctrl = drag_down.borrow();
                                        ctrl.slider_tracks.get(id).copied().unwrap_or((
                                            px_x - SLIDER_TRACK_W * rest_ratio,
                                            SLIDER_TRACK_W,
                                        ))
                                    };
                                    let next_ratio = ((px_x - track_left) / track_width.max(1.0))
                                        .clamp(0.0, 1.0);
                                    let snapped =
                                        snap_slider_value(spec.min, spec.max, step_val, next_ratio);
                                    {
                                        let mut ctrl = drag_down.borrow_mut();
                                        if let Some(mut prev) = ctrl.active.take() {
                                            prev.drop_lens_image(Some(window), cx);
                                        }
                                        ctrl.active =
                                            Some(ActiveControlDrag::Slider(ActiveSliderDrag {
                                                id,
                                                track_left,
                                                track_width,
                                                min: spec.min,
                                                max: spec.max,
                                                step: step_val,
                                                current_ratio: next_ratio,
                                                last_emitted: snapped,
                                                on_change: cb_drag.clone(),
                                                lens_key: None,
                                                lens_img: None,
                                            }));
                                    }
                                    if snapped != clamped {
                                        let cb_c = cb_drag.clone();
                                        cx.defer(move |cx| cb_c(snapped, cx));
                                    }
                                    window.refresh();
                                })
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(SLIDER_BAR_H))
                                        .rounded_full()
                                        .bg(bar_bg)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .rounded_full()
                                                .bg(theme.accent_solid)
                                                .with_spring(
                                                    fill_spring_id,
                                                    SpringAnimation::new(spring_cfg)
                                                        .to(SLIDER_TRACK_W * live_ratio)
                                                        .playback(playback),
                                                    |el, w| el.w(px(w.clamp(0.0, SLIDER_TRACK_W))),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .top(px((SLIDER_TRACK_H - knob_h) * 0.5))
                                        .w(px(knob_w))
                                        .h(px(knob_h))
                                        .child(if is_glass {
                                            render_pearl_thumb_swell(
                                                gpui::SharedString::from(format!(
                                                    "{id}-knob-swell"
                                                )),
                                                is_dragging,
                                                reduce_motion,
                                                0x0F172A1A,
                                                theme,
                                            )
                                        } else {
                                            div()
                                                .size_full()
                                                .rounded_full()
                                                .bg(rgb(0xFFFFFF))
                                                .border_2()
                                                .border_color(theme.accent_solid)
                                                .shadow(theme.control_lift_shadow())
                                                .into_any_element()
                                        })
                                        .with_spring(
                                            thumb_spring_id,
                                            SpringAnimation::new(spring_cfg)
                                                .to(thumb_target_x)
                                                .playback(playback),
                                            move |el, x| el.left(px(x.clamp(0.0, max_thumb_x))),
                                        ),
                                )
                                .when_some(lens_img, |el, lens_arc| {
                                    el.child(render_droplet_pop_overlay(
                                        gpui::SharedString::from(format!("{id}-lens-pop")),
                                        lens_arc,
                                        DropletPopSpec {
                                            left_px: lens_left_px,
                                            top_px: lens_top_px,
                                            full_w: SLIDER_GLASS_LENS_W + LENS_SHADOW_PAD * 2.0,
                                            full_h: SLIDER_GLASS_LENS_H + LENS_SHADOW_PAD * 2.0,
                                            min_h: 14.0,
                                            reduce_motion,
                                        },
                                    ))
                                }),
                        ),
                )
                .child(slider_stepper_button(
                    gpui::SharedString::from(format!("{id}-inc")),
                    "+",
                    can_inc,
                    inc_val,
                    is_glass,
                    theme,
                    cb_inc,
                ))
                .child(
                    div()
                        .w(px(36.0))
                        .text_right()
                        .font_family("monospace")
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_secondary)
                        .child(format!("{clamped}%")),
                ),
        )
        .into_any_element()
}
