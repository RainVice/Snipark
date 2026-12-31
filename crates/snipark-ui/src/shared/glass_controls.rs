use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnimationExt, AnyElement, App, BoxShadow, Context, ElementId, Hsla, MouseButton, ObjectFit,
    RenderImage, SharedString, SpringAnimation, SpringPlayback, Window, div, img, prelude::*, px,
    rgb, rgba,
};
use snipark_domain::{GlassEngine, GlassSettings, Rect, ThemeMode};
use snipark_platform::{BackdropRgba, capture_own_window_region_rgba};

use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    DockGlassSpec, LENS_SHADOW_PAD, LensSpec, SPRING_GLASS_PRESS, SPRING_SLIDE_CAPSULE,
    SPRING_SOLID_SNAP, SliderBackdropStrip, spring_for_motion, synthesize_dock_glass_surface,
    synthesize_segmented_lens_droplet, synthesize_slider_lens_droplet,
};
use crate::shared::theme::ThemeTokens;
use crate::shared::ui_kit::{
    TrackPillMetric, drop_render_image, raw_window_handle_of, render_behind_text_glass_capsule,
    render_snell_lens_overlay, replace_render_image, resolve_adaptive_dark,
    resolve_track_drag_position,
};

/// Resolved Liquid Glass / Solid visual palette for interactive controls (tracks, resting pills,
/// sliders, hover chips, and icons) shared identically across Settings, Clipboard, and Capture.
#[derive(Clone)]
pub struct GlassControlPalette {
    pub is_dark: bool,
    pub is_glass: bool,
    pub track_bg: Hsla,
    pub pill_bg: Hsla,
    pub pill_border: Hsla,
    pub hover_bg: Hsla,
    pub active_btn_bg: Hsla,
    pub ink_primary: Hsla,
    pub ink_muted: Hsla,
    pub ink_disabled: Hsla,
    pub slider_bar_bg: Hsla,
    pub slider_fill_bg: Hsla,
    pub slider_knob_bg: Hsla,
    pub slider_knob_border: Hsla,
    pub control_shadow: Vec<BoxShadow>,
}

impl GlassControlPalette {
    pub fn resolve(is_dark: bool, is_glass: bool) -> Self {
        let theme = if is_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let track_bg: Hsla = if is_dark {
            rgba(0xFFFFFF18).into()
        } else {
            rgba(0x0F172A12).into()
        };
        let pill_bg: Hsla = if is_glass {
            if is_dark {
                rgba(0xFFFFFF2E).into()
            } else {
                rgba(0xFFFFFFEA).into()
            }
        } else {
            theme.solid_card_bg
        };
        let pill_border: Hsla = if is_glass {
            if is_dark {
                rgba(0xFFFFFF36).into()
            } else {
                rgba(0xFFFFFFF2).into()
            }
        } else {
            theme.border
        };
        let hover_bg: Hsla = if is_dark {
            rgba(0xFFFFFF1E).into()
        } else {
            rgba(0x0F172A12).into()
        };
        let active_btn_bg: Hsla = if is_dark {
            rgba(0xFFFFFF2A).into()
        } else {
            rgba(0xFFFFFFDD).into()
        };
        let ink_primary: Hsla = if is_dark {
            rgb(0xF8FAFC).into()
        } else {
            rgb(0x0F172A).into()
        };
        let ink_muted: Hsla = if is_dark {
            rgba(0xCBD5E1C8).into()
        } else {
            rgba(0x334155C8).into()
        };
        let ink_disabled: Hsla = if is_dark {
            rgba(0x94A3B858).into()
        } else {
            rgba(0x64748B58).into()
        };
        let slider_bar_bg: Hsla = if is_dark {
            rgba(0xFFFFFF26).into()
        } else {
            rgba(0x0F172A1C).into()
        };
        let slider_fill_bg: Hsla = if is_dark {
            rgb(0x60A5FA).into()
        } else {
            rgb(0x2563EB).into()
        };
        let slider_knob_bg: Hsla = rgb(0xFFFFFF).into();
        let slider_knob_border: Hsla = if is_dark {
            rgba(0xFFFFFF44).into()
        } else {
            rgba(0x0F172A1C).into()
        };

        Self {
            is_dark,
            is_glass,
            track_bg,
            pill_bg,
            pill_border,
            hover_bg,
            active_btn_bg,
            ink_primary,
            ink_muted,
            ink_disabled,
            slider_bar_bg,
            slider_fill_bg,
            slider_knob_bg,
            slider_knob_border,
            control_shadow: theme.control_lift_shadow(),
        }
    }
}

/// Geometry and animation specification for [`glass_resting_pill`].
pub struct RestingPillSpec<'a> {
    pub id_prefix: &'a str,
    pub x: f32,
    pub width: f32,
    pub height: f32,
    pub top_offset: f32,
    pub dragging: bool,
    pub hide_when_dragging: bool,
    pub palette: &'a GlassControlPalette,
}

/// Renders the signature Settings-grade Liquid Glass resting sliding capsule inside a track.
/// - Spring-slides smoothly between slots when clicking (honoring `prefers_reduced_motion`).
/// - Tracks the pointer 1:1 while dragging, or hides cleanly (`hide_when_dragging`) when the
///   real Snell's-law water droplet takes over on top.
pub fn glass_resting_pill(spec: RestingPillSpec<'_>) -> AnyElement {
    let reduce_motion = snipark_platform::prefers_reduced_motion();
    let slide_spring = spring_for_motion(SPRING_SLIDE_CAPSULE, reduce_motion);
    let press_spring = spring_for_motion(SPRING_GLASS_PRESS, reduce_motion);

    let bg = if spec.hide_when_dragging {
        gpui::transparent_black()
    } else {
        spec.palette.pill_bg
    };
    let border = if spec.hide_when_dragging {
        gpui::transparent_black()
    } else {
        spec.palette.pill_border
    };
    let mut pill = div()
        .absolute()
        .top(px(spec.top_offset))
        .h(px(spec.height))
        .rounded_full()
        .bg(bg)
        .border_1()
        .border_color(border);
    if !spec.hide_when_dragging {
        pill = pill.shadow(spec.palette.control_shadow.clone());
    }
    let swell_amp = if reduce_motion { 0.0 } else { 3.0 };
    let pill = pill.with_spring(
        SharedString::from(format!("{}-swell", spec.id_prefix)),
        SpringAnimation::new(press_spring).to(if spec.dragging && !spec.hide_when_dragging {
            1.0
        } else {
            0.0
        }),
        move |el, p| {
            let sw = p * swell_amp;
            el.top(px(spec.top_offset - sw * 0.5))
                .h(px(spec.height + sw))
        },
    );

    if spec.dragging {
        pill.map_element(|el| el.left(px(spec.x)).w(px(spec.width.max(18.0))))
            .into_any_element()
    } else {
        let target_w = spec.width.max(18.0);
        pill.with_spring(
            SharedString::from(format!("{}-w", spec.id_prefix)),
            SpringAnimation::new(slide_spring).to(target_w),
            |el, cur_w| el.map_element(|d| d.w(px(cur_w.max(18.0)))),
        )
        .with_spring(
            SharedString::from(format!("{}-x", spec.id_prefix)),
            SpringAnimation::new(slide_spring).to(spec.x),
            |el, cur_x| el.map_element(|inner| inner.map_element(|d| d.left(px(cur_x)))),
        )
        .into_any_element()
    }
}

/// Visual tone for [`glass_action_button`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassButtonTone {
    /// Translucent Tahoe Liquid Glass pill button with specular hairline rim and lift shadow.
    Glass,
    /// Luminous accent-tinted Liquid Glass primary pill button with crisp white typography.
    Accent,
}

/// Renders a macOS 26 Tahoe Liquid Glass pill action button (falling back cleanly to crisp
/// elevated Solid buttons when `is_glass == false`).
pub fn glass_action_button<F>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: GlassButtonTone,
    is_glass: bool,
    leading_icon: Option<Icon>,
    theme: ThemeTokens,
    on_click: F,
) -> AnyElement
where
    F: Fn(&mut Window, &mut App) + 'static,
{
    let (bg, hover_bg, border, text_color, icon_color) = match (tone, is_glass) {
        (GlassButtonTone::Glass, true) => (
            theme.glass_btn_bg,
            theme.glass_btn_hover_bg,
            theme.glass_btn_rim,
            theme.text_primary,
            theme.text_secondary,
        ),
        (GlassButtonTone::Glass, false) => (
            theme.chip_bg,
            theme.row_hover_bg,
            theme.border,
            theme.text_primary,
            theme.text_secondary,
        ),
        (GlassButtonTone::Accent, true) => {
            let bg: Hsla = if theme.is_dark {
                rgba(0x3B82F6D8).into()
            } else {
                rgba(0x2563EBD9).into()
            };
            let hover: Hsla = if theme.is_dark {
                rgba(0x60A5FAEC).into()
            } else {
                rgba(0x1D4ED8EB).into()
            };
            let rim: Hsla = if theme.is_dark {
                rgba(0xFFFFFF44).into()
            } else {
                rgba(0xFFFFFF58).into()
            };
            (bg, hover, rim, theme.text_on_accent, theme.text_on_accent)
        }
        (GlassButtonTone::Accent, false) => (
            theme.accent_solid,
            theme.accent_solid.opacity(0.90),
            gpui::transparent_black(),
            theme.text_on_accent,
            theme.text_on_accent,
        ),
    };

    div()
        .id(id)
        .flex_shrink_0()
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .px(px(11.0))
        .py(px(4.5))
        .when(is_glass, |el| {
            el.rounded_full().shadow(theme.control_lift_shadow())
        })
        .when(!is_glass, |el| el.rounded(px(7.0)))
        .bg(bg)
        .border_1()
        .border_color(border)
        .hover(move |s| s.bg(hover_bg))
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(text_color)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .when_some(leading_icon, |el, ic| el.child(icon(ic, 12.0, icon_color)))
        .child(label.into())
        .into_any_element()
}

/// Measured track origin and span for a draggable Liquid Glass segmented control.
#[derive(Clone, Copy, Debug)]
pub struct SegmentTrackGeometry {
    pub items_origin_x: f32,
    pub items_origin_y: f32,
    pub items_width: f32,
}

/// Callback invoked when a segmented control option is committed (either via click or drag release).
pub type SegmentSelectHandler = Rc<dyn Fn(&mut App) + 'static>;

/// Live press-drag-release session for a single Liquid Glass segmented control.
pub struct ActiveGlassSegmentDrag {
    pub control_id: String,
    pub items_origin_x: f32,
    pub rects: Vec<TrackPillMetric>,
    pub initial_idx: usize,
    pub hover_idx: usize,
    pub center_x: f32,
    pub pill_w: f32,
    pub start_x: f32,
    pub moved: bool,
    pub commits: Vec<SegmentSelectHandler>,
    pub lens: StripLensSession,
}

/// Shared layout metric & drag state controller backing draggable optical Liquid Glass segmented
/// controls across OCR Result Window, Clipboard Preview Bubble, and MainPanel embedded preview.
#[derive(Default)]
pub struct SegmentedDragController {
    pub rects: HashMap<String, Vec<TrackPillMetric>>,
    pub tracks: HashMap<String, SegmentTrackGeometry>,
    pub active: Option<ActiveGlassSegmentDrag>,
    pub next_epoch: u64,
}

/// Reference-counted handle to [`SegmentedDragController`] owned by each window view.
pub type SegmentedDragState = Rc<RefCell<SegmentedDragController>>;

/// Creates a fresh [`SegmentedDragState`] for a window view.
pub fn new_segmented_drag_state() -> SegmentedDragState {
    Rc::new(RefCell::new(SegmentedDragController::default()))
}

impl SegmentedDragController {
    /// Returns `true` while the user is actively dragging a segmented control in this view.
    pub fn is_dragging(&self) -> bool {
        self.active.is_some()
    }

    /// Updates pointer drag geometry from window-local X coordinate. Returns `true` if visual
    /// state changed and the window should refresh.
    pub fn update_pointer_x(&mut self, pointer_x: f32) -> bool {
        let Some(seg) = self.active.as_mut() else {
            return false;
        };
        if !seg.moved && (pointer_x - seg.start_x).abs() >= 4.0 {
            seg.moved = true;
        }
        let rel_x = pointer_x - seg.items_origin_x;
        let total_w = seg
            .rects
            .last()
            .map(|m| m.left + m.width)
            .unwrap_or(seg.pill_w);
        let snap = resolve_track_drag_position(
            rel_x,
            total_w,
            &seg.rects,
            seg.initial_idx,
            seg.pill_w,
            seg.moved,
        );
        let next_cx = snap.center_x();
        if snap.hover_idx != seg.hover_idx
            || (next_cx - seg.center_x).abs() > 0.4
            || (snap.pill_width - seg.pill_w).abs() > 0.4
        {
            seg.hover_idx = snap.hover_idx;
            seg.center_x = next_cx;
            seg.pill_w = snap.pill_width;
            true
        } else {
            false
        }
    }

    /// Ends any active drag, frees its cached Snell droplet GPU texture, and defers the commit
    /// callback for the landed segment (`hover_idx` after dragging, `initial_idx` on simple click).
    /// Returns `true` if a drag was active.
    pub fn finish_drag(&mut self, window: Option<&mut Window>, cx: &mut App) -> bool {
        let Some(mut seg) = self.active.take() else {
            return false;
        };
        seg.lens.release(window, cx);
        let target_idx = if seg.moved {
            seg.hover_idx
        } else {
            seg.initial_idx
        };
        if let Some(cb) = seg.commits.get(target_idx).cloned() {
            cx.defer(move |cx| cb(cx));
        }
        true
    }

    /// Cancels any in-flight drag without committing and frees cached GPU textures immediately.
    pub fn cancel_and_release(&mut self, window: Option<&mut Window>, cx: &mut App) {
        if let Some(mut seg) = self.active.take() {
            seg.lens.release(window, cx);
        }
    }
}

/// Single option inside [`render_glass_segmented_control`].
pub struct GlassSegmentItem {
    pub id: SharedString,
    pub label: SharedString,
    pub active: bool,
    pub on_select: SegmentSelectHandler,
}

/// Layout, optical glass, and drag parameters for [`render_glass_segmented_control`].
pub struct GlassSegmentedSpec<'a> {
    pub control_id: &'a str,
    pub height: f32,
    pub font_size: f32,
    pub item_px: f32,
    pub glass: GlassSettings,
    pub theme: ThemeTokens,
    pub capture_excluded: bool,
    pub shadow_pad_logical: f32,
    pub drag_state: Option<SegmentedDragState>,
}

/// Renders an interactive macOS 26 Tahoe Liquid Glass segmented control:
/// - Recessed translucent glass track with specular hairline rim;
/// - Spring-animated resting capsule (`glass_resting_pill`) when idle;
/// - Press-and-drag lifts a real Snell's-law refractive water droplet (`StripLensSession` +
///   `render_snell_lens_overlay` / `render_behind_text_glass_capsule`) that optically bends the
///   underlying track and labels as the user slides across options, committing cleanly on release.
pub fn render_glass_segmented_control(
    spec: GlassSegmentedSpec<'_>,
    items: Vec<GlassSegmentItem>,
    cx: &mut App,
) -> AnyElement {
    const TRACK_PAD: f32 = 2.5;
    const STRIP_PAD: f32 = 8.0;

    let theme = spec.theme;
    let glass = spec.glass.clamped();
    let is_glass = glass.engine != GlassEngine::Solid;
    let reduce_motion = snipark_platform::prefers_reduced_motion();
    let item_h = (spec.height - TRACK_PAD * 2.0).max(18.0);
    let lens_h = (spec.height + 6.0).max(item_h + 10.0);
    let item_count = items.len();
    let active_idx = items.iter().position(|item| item.active);
    let palette = GlassControlPalette::resolve(theme.is_dark, is_glass);

    struct ActiveSegRender {
        center_x: f32,
        pill_w: f32,
        hover_idx: usize,
        has_strip: bool,
        hide_rest_pill: bool,
        lens: Option<Arc<RenderImage>>,
    }

    let active_drag: Option<ActiveSegRender> = spec.drag_state.as_ref().and_then(|state| {
        let mut ctrl = state.borrow_mut();
        let seg = ctrl.active.as_mut()?;
        if seg.control_id != spec.control_id {
            return None;
        }
        let lens_w = (seg.pill_w + 10.0).max(34.0);
        let lens = seg.lens.resolve_segmented_droplet(
            LensSpec {
                track_w: 0.0,
                track_h: 0.0,
                center_x: TRACK_PAD + seg.center_x,
                center_y: spec.height * 0.5,
                lens_w,
                lens_h,
                is_dark: theme.is_dark,
                accent_rgb: None,
                settings: glass,
                center_magnify: true,
            },
            None,
            cx,
        );
        Some(ActiveSegRender {
            center_x: seg.center_x,
            pill_w: seg.pill_w,
            hover_idx: seg.hover_idx,
            has_strip: seg.lens.has_strip(),
            hide_rest_pill: seg.lens.should_hide_resting_pill(is_glass),
            lens,
        })
    });

    let is_dragging = active_drag.is_some();
    let hide_rest_pill = active_drag.as_ref().is_some_and(|d| d.hide_rest_pill);
    let highlighted_idx = active_drag.as_ref().map(|d| d.hover_idx).or(active_idx);

    let measured: Option<Vec<TrackPillMetric>> = spec.drag_state.as_ref().and_then(|state| {
        state
            .borrow()
            .rects
            .get(spec.control_id)
            .filter(|v| v.len() == item_count)
            .cloned()
    });
    let rest_metric =
        active_idx.and_then(|idx| measured.as_ref().and_then(|v| v.get(idx).copied()));
    let has_slider = rest_metric.is_some();

    let track_bg: Hsla = if !is_glass {
        theme.input_bg
    } else if theme.is_dark {
        rgba(0x00000057).into()
    } else {
        rgba(0x0F172A12).into()
    };
    let track_rim: Hsla = if is_glass {
        theme.settings_glass_rim
    } else {
        theme.divider
    };
    let seg_spring = spring_for_motion(
        if is_glass {
            SPRING_SLIDE_CAPSULE
        } else {
            SPRING_SOLID_SNAP
        },
        reduce_motion,
    );

    let rest_capsule = rest_metric.filter(|_| !hide_rest_pill).map(|metric| {
        let (target_left, target_w) = if let Some(d) = active_drag.as_ref() {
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
            .h(px(item_h))
            .when(is_glass, |el| el.rounded_full())
            .when(!is_glass, |el| el.rounded(px(6.0)))
            .bg(palette.pill_bg)
            .border_1()
            .border_color(palette.pill_border)
            .shadow(palette.control_shadow.clone());

        pill.with_spring(
            SharedString::from(format!("{}-w", spec.control_id)),
            SpringAnimation::new(seg_spring)
                .to(target_w.max(20.0))
                .playback(playback),
            |el, w| el.w(px(w.max(18.0))),
        )
        .with_spring(
            SharedString::from(format!("{}-x", spec.control_id)),
            SpringAnimation::new(seg_spring)
                .to(target_left.max(0.0))
                .playback(playback),
            |el, x| el.map_element(|d| d.left(px(x.max(0.0)))),
        )
        .into_any_element()
    });

    let lens_behind = active_drag.as_ref().filter(|d| !d.has_strip).and_then(|d| {
        d.lens.clone().map(|img_arc| {
            render_behind_text_glass_capsule(
                SharedString::from(format!("seg-lens-pop-{}", spec.control_id)),
                img_arc,
                d.center_x,
                item_h,
                (d.pill_w + 10.0).max(34.0),
                lens_h,
                reduce_motion,
            )
        })
    });
    let lens_on_top = active_drag.as_ref().filter(|d| d.has_strip).and_then(|d| {
        d.lens.clone().map(|img_arc| {
            render_snell_lens_overlay(
                SharedString::from(format!("seg-snell-pop-{}", spec.control_id)),
                img_arc,
                d.center_x,
                item_h,
                (d.pill_w + 10.0).max(34.0),
                lens_h,
                reduce_motion,
            )
        })
    });

    let mut items_row = div()
        .relative()
        .h(px(item_h))
        .flex()
        .items_center()
        .gap(px(2.0));

    let control_id_owned = spec.control_id.to_string();
    if let Some(state_prepaint) = spec.drag_state.clone() {
        let key_owned = control_id_owned.clone();
        items_row = items_row.on_children_prepainted(move |bounds, window, _cx| {
            if bounds.is_empty() {
                return;
            }
            let origin_x = bounds[0].origin.x.as_f32();
            let origin_y = bounds[0].origin.y.as_f32();
            let total_w = bounds
                .last()
                .map(|b| (b.origin.x.as_f32() + b.size.width.as_f32()) - origin_x)
                .unwrap_or(0.0);
            let next: Vec<TrackPillMetric> = bounds
                .iter()
                .map(|b| TrackPillMetric {
                    left: b.origin.x.as_f32() - origin_x,
                    width: b.size.width.as_f32(),
                })
                .collect();
            let changed = {
                let mut ctrl = state_prepaint.borrow_mut();
                ctrl.tracks.insert(
                    key_owned.clone(),
                    SegmentTrackGeometry {
                        items_origin_x: origin_x,
                        items_origin_y: origin_y,
                        items_width: total_w,
                    },
                );
                let differs = ctrl.rects.get(&key_owned).is_none_or(|prev| {
                    prev.len() != next.len()
                        || prev.iter().zip(next.iter()).any(|(a, b)| {
                            (a.left - b.left).abs() > 0.5 || (a.width - b.width).abs() > 0.5
                        })
                });
                if differs {
                    ctrl.rects.insert(key_owned.clone(), next);
                }
                differs
            };
            if changed {
                window.refresh();
            }
        });
    }

    let all_commits: Vec<SegmentSelectHandler> =
        items.iter().map(|i| Rc::clone(&i.on_select)).collect();
    let pill_bg = palette.pill_bg;
    let pill_border = palette.pill_border;
    let hover_bg = theme.row_hover_bg;
    let text_primary = theme.text_primary;
    let text_secondary = theme.text_secondary;
    let font_size = spec.font_size;
    let item_px = spec.item_px;
    let track_h = spec.height;
    let capture_excluded = spec.capture_excluded;
    let shadow_pad_logical = spec.shadow_pad_logical;

    for (idx, item) in items.into_iter().enumerate() {
        let active = highlighted_idx == Some(idx);
        let on_select = item.on_select;
        let drag_opt = spec.drag_state.clone();
        let rects_opt = measured.clone();
        let commits_clone = all_commits.clone();
        let ctrl_id_click = control_id_owned.clone();

        items_row = items_row.child(
            div()
                .id(item.id)
                .relative()
                .cursor_pointer()
                .h(px(item_h))
                .px(px(item_px))
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .when(is_glass, |el| el.rounded_full())
                .when(!is_glass, |el| el.rounded(px(6.0)))
                .bg(if active && !has_slider && !hide_rest_pill {
                    pill_bg
                } else {
                    gpui::transparent_black()
                })
                .when(active && !has_slider && !hide_rest_pill, |el| {
                    el.border_1()
                        .border_color(pill_border)
                        .shadow(theme.control_lift_shadow())
                })
                .hover(move |s| {
                    if active || is_dragging {
                        s
                    } else {
                        s.bg(hover_bg).text_color(text_primary)
                    }
                })
                .text_size(px(font_size))
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(if active { text_primary } else { text_secondary })
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    cx.stop_propagation();
                    if let Some(drag_state) = drag_opt.as_ref()
                        && let Some(rects) = rects_opt.as_ref()
                        && let Some(&metric) = rects.get(idx)
                    {
                        let center_x = metric.left + metric.width * 0.5;
                        let (drag_epoch, items_origin_x, items_origin_y, items_width) = {
                            let mut ctrl = drag_state.borrow_mut();
                            ctrl.cancel_and_release(Some(window), cx);
                            ctrl.next_epoch = ctrl.next_epoch.wrapping_add(1);
                            let epoch = ctrl.next_epoch;
                            let geom = ctrl.tracks.get(&ctrl_id_click).copied();
                            let ox = geom
                                .map(|g| g.items_origin_x)
                                .unwrap_or_else(|| ev.position.x.as_f32() - center_x);
                            let oy = geom
                                .map(|g| g.items_origin_y)
                                .unwrap_or_else(|| ev.position.y.as_f32() - item_h * 0.5);
                            let iw = geom.map(|g| g.items_width).unwrap_or_else(|| {
                                rects
                                    .last()
                                    .map(|m| m.left + m.width)
                                    .unwrap_or(metric.width)
                            });
                            (epoch, ox, oy, iw)
                        };

                        let track_rect = Rect::new(
                            items_origin_x - TRACK_PAD,
                            items_origin_y - TRACK_PAD,
                            items_width + TRACK_PAD * 2.0,
                            track_h,
                        );
                        let drag_ready = Rc::clone(drag_state);
                        let lens = StripLensSession::begin_capture_shared(
                            StripCaptureParams {
                                epoch: drag_epoch,
                                track_rect,
                                pad: STRIP_PAD,
                                shadow_pad_logical,
                                capture_excluded,
                                is_glass,
                            },
                            window,
                            move |epoch, captured, window, _cx| {
                                let completed = {
                                    let mut ctrl = drag_ready.borrow_mut();
                                    ctrl.active
                                        .as_mut()
                                        .is_some_and(|s| s.lens.complete_capture(epoch, captured))
                                };
                                if completed {
                                    window.refresh();
                                }
                            },
                        );

                        drag_state.borrow_mut().active = Some(ActiveGlassSegmentDrag {
                            control_id: ctrl_id_click.clone(),
                            items_origin_x,
                            rects: rects.clone(),
                            initial_idx: idx,
                            hover_idx: idx,
                            center_x,
                            pill_w: metric.width,
                            start_x: ev.position.x.as_f32(),
                            moved: false,
                            commits: commits_clone.clone(),
                            lens,
                        });
                        window.refresh();
                    } else {
                        let cb = Rc::clone(&on_select);
                        cx.defer(move |cx| cb(cx));
                    }
                })
                .child(item.label),
        );
    }

    div()
        .relative()
        .flex_shrink_0()
        .h(px(spec.height))
        .p(px(TRACK_PAD))
        .when(is_glass, |el| el.rounded_full())
        .when(!is_glass, |el| el.rounded(px(8.0)))
        .bg(track_bg)
        .border_1()
        .border_color(track_rim)
        .flex()
        .items_center()
        .child(
            div()
                .relative()
                .h(px(item_h))
                .flex()
                .items_center()
                .when_some(rest_capsule, |el, pill| el.child(pill))
                .when_some(lens_behind, |el, lens| el.child(lens))
                .child(items_row)
                .when_some(lens_on_top, |el, lens| el.child(lens)),
        )
        .into_any_element()
}

/// Geometry and image specification for [`glass_drag_capsule_layer`] and
/// [`glass_snell_droplet_layer`].
pub struct DropletLayerSpec {
    pub anim_id: SharedString,
    pub center_x: f32,
    pub top: f32,
    pub lens_w: f32,
    pub lens_h: f32,
    pub lens_img: Arc<RenderImage>,
}

/// Renders the translucent behind-text Liquid Glass drag capsule (macOS/Linux fallback when
/// real own-window Snell strip capture is unavailable).
pub fn glass_drag_capsule_layer(spec: DropletLayerSpec) -> AnyElement {
    let reduce_motion = snipark_platform::prefers_reduced_motion();
    let press_spring = spring_for_motion(SPRING_GLASS_PRESS, reduce_motion);
    let sx_amp = if reduce_motion { 0.0 } else { 4.0 };
    let sy_amp = if reduce_motion { 0.0 } else { 3.0 };
    let left_px = spec.center_x - spec.lens_w * 0.5;
    let top = spec.top;
    let lens_w = spec.lens_w;
    let lens_h = spec.lens_h;

    div()
        .absolute()
        .left(px(left_px))
        .top(px(top))
        .w(px(lens_w))
        .h(px(lens_h))
        .child(
            div()
                .absolute()
                .left(px(-LENS_SHADOW_PAD))
                .right(px(-LENS_SHADOW_PAD))
                .top(px(-LENS_SHADOW_PAD))
                .bottom(px(-LENS_SHADOW_PAD))
                .child(img(spec.lens_img).size_full().object_fit(ObjectFit::Fill)),
        )
        .with_spring(
            spec.anim_id,
            SpringAnimation::new(press_spring).to(1.0).from(0.0),
            move |el, p| {
                let swell_x = (1.0 - p) * -sx_amp;
                let swell_y = (1.0 - p) * -sy_amp;
                el.left(px(left_px - swell_x))
                    .top(px(top - swell_y))
                    .w(px((lens_w + swell_x * 2.0).max(20.0)))
                    .h(px((lens_h + swell_y * 2.0).max(20.0)))
                    .opacity((p * 1.9).clamp(0.0, 1.0))
            },
        )
        .into_any_element()
}

/// Renders the real Apple iOS 26 / macOS 26 Snell's-law Liquid Glass water droplet ON TOP of
/// segmented control labels, category tabs, or capture toolbar icons.
pub fn glass_snell_droplet_layer(spec: DropletLayerSpec) -> AnyElement {
    let reduce_motion = snipark_platform::prefers_reduced_motion();
    let press_spring = spring_for_motion(SPRING_GLASS_PRESS, reduce_motion);
    let sx_amp = if reduce_motion { 0.0 } else { 2.5 };
    let sy_amp = if reduce_motion { 0.0 } else { 2.0 };
    let left_px = spec.center_x - spec.lens_w * 0.5;
    let top = spec.top;
    let lens_w = spec.lens_w;
    let lens_h = spec.lens_h;

    div()
        .absolute()
        .left(px(left_px))
        .top(px(top))
        .w(px(lens_w))
        .h(px(lens_h))
        .child(
            div()
                .absolute()
                .left(px(-LENS_SHADOW_PAD))
                .right(px(-LENS_SHADOW_PAD))
                .top(px(-LENS_SHADOW_PAD))
                .bottom(px(-LENS_SHADOW_PAD))
                .child(img(spec.lens_img).size_full().object_fit(ObjectFit::Fill)),
        )
        .with_spring(
            spec.anim_id,
            SpringAnimation::new(press_spring).to(1.0).from(0.0),
            move |el, p| {
                let swell_x = (1.0 - p) * -sx_amp;
                let swell_y = (1.0 - p) * -sy_amp;
                el.left(px(left_px - swell_x))
                    .top(px(top - swell_y))
                    .w(px((lens_w + swell_x * 2.0).max(20.0)))
                    .h(px((lens_h + swell_y * 2.0).max(20.0)))
                    .opacity((p * 2.2).clamp(0.0, 1.0))
            },
        )
        .into_any_element()
}

/// Geometry, state, and palette specification for [`glass_slider_visual`].
pub struct SliderVisualSpec<'a> {
    pub id_prefix: &'a str,
    pub track_w: f32,
    pub track_h: f32,
    pub bar_h: f32,
    pub knob_w: f32,
    pub knob_h: f32,
    pub lens_w: f32,
    pub lens_h: f32,
    pub ratio: f32,
    pub dragging: bool,
    pub hide_rest_knob: bool,
    pub droplet_img: Option<Arc<RenderImage>>,
    pub palette: &'a GlassControlPalette,
}

/// Renders the Settings-grade Apple Liquid Glass slider bar + fill + Q-elastic capsule thumb +
/// optional Snell's-law water droplet lens while dragging.
pub fn glass_slider_visual(spec: SliderVisualSpec<'_>) -> AnyElement {
    let reduce_motion = snipark_platform::prefers_reduced_motion();
    let slide_spring = spring_for_motion(SPRING_SLIDE_CAPSULE, reduce_motion);
    let press_spring = spring_for_motion(SPRING_GLASS_PRESS, reduce_motion);

    let r = spec.ratio.clamp(0.0, 1.0);
    let fill_w = (spec.track_w * r).clamp(if r > 0.001 { 4.0 } else { 0.0 }, spec.track_w);
    let bar_top = (spec.track_h - spec.bar_h) * 0.5;
    let max_knob_x = (spec.track_w - spec.knob_w).max(0.0);
    let knob_x = (spec.track_w * r - spec.knob_w * 0.5).clamp(0.0, max_knob_x);
    let knob_top = (spec.track_h - spec.knob_h) * 0.5;
    let show_droplet = spec.dragging && spec.palette.is_glass && spec.droplet_img.is_some();

    let bar_fill = div()
        .h_full()
        .rounded_full()
        .bg(spec.palette.slider_fill_bg);

    let knob_base = div()
        .absolute()
        .top(px(knob_top))
        .w(px(spec.knob_w))
        .h(px(spec.knob_h))
        .rounded_full()
        .bg(if show_droplet || spec.hide_rest_knob {
            gpui::transparent_black()
        } else {
            spec.palette.slider_knob_bg
        })
        .border_1()
        .border_color(if show_droplet || spec.hide_rest_knob {
            gpui::transparent_black()
        } else {
            spec.palette.slider_knob_border
        })
        .when(!show_droplet && !spec.hide_rest_knob, |el| {
            el.shadow(spec.palette.control_shadow.clone())
        });

    let knob_swell_x = if reduce_motion { 0.0 } else { 4.0 };
    let knob_swell_y = if reduce_motion { 0.0 } else { 2.0 };
    let kw = spec.knob_w;
    let kh = spec.knob_h;
    let knob_base = knob_base.with_spring(
        SharedString::from(format!("{}-knob-swell", spec.id_prefix)),
        SpringAnimation::new(press_spring).to(
            if spec.dragging && !show_droplet && !spec.hide_rest_knob {
                1.0
            } else {
                0.0
            },
        ),
        move |el, p| {
            let sx = p * knob_swell_x;
            let sy = p * knob_swell_y;
            el.top(px(knob_top - sy * 0.5))
                .w(px(kw + sx))
                .h(px(kh + sy))
        },
    );

    let mut container = div()
        .relative()
        .w(px(spec.track_w))
        .h(px(spec.track_h))
        .flex()
        .items_center()
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(bar_top))
                .w(px(spec.track_w))
                .h(px(spec.bar_h))
                .rounded_full()
                .bg(spec.palette.slider_bar_bg)
                .overflow_hidden()
                .child(if spec.dragging {
                    bar_fill.w(px(fill_w)).into_any_element()
                } else {
                    bar_fill
                        .with_spring(
                            SharedString::from(format!("{}-fill", spec.id_prefix)),
                            SpringAnimation::new(slide_spring).to(fill_w),
                            |el, cur_w| el.w(px(cur_w.max(0.0))),
                        )
                        .into_any_element()
                }),
        )
        .child(if spec.dragging {
            knob_base
                .map_element(|d| d.left(px(knob_x)))
                .into_any_element()
        } else {
            knob_base
                .with_spring(
                    SharedString::from(format!("{}-thumb", spec.id_prefix)),
                    SpringAnimation::new(slide_spring).to(knob_x),
                    move |el, cur_x| el.map_element(|d| d.left(px(cur_x.clamp(0.0, max_knob_x)))),
                )
                .into_any_element()
        });

    if show_droplet && let Some(droplet) = spec.droplet_img {
        let drop_cx =
            (spec.track_w * r).clamp(spec.lens_w * 0.25, spec.track_w - spec.lens_w * 0.25);
        let drop_top = (spec.track_h - spec.lens_h) * 0.5;
        container = container.child(glass_snell_droplet_layer(DropletLayerSpec {
            anim_id: SharedString::from(format!("{}-snell-pop", spec.id_prefix)),
            center_x: drop_cx,
            top: drop_top,
            lens_w: spec.lens_w,
            lens_h: spec.lens_h,
            lens_img: droplet,
        }));
    }

    container.into_any_element()
}

// ---------------------------------------------------------------------------
// Shared Leak-Free Snell Strip Lens Session (Capture, Settings, Clipboard)
// ---------------------------------------------------------------------------

/// Cache key identifying a rendered Snell droplet frame.
pub type StripLensKey = (i32, i32, bool, bool, GlassSettings);

/// Shared leak-free 2-frame own-window strip capture & cached Snell droplet state.
/// Automatically frees replaced GPU atlas tiles via `replace_render_image` / `drop_render_image`,
/// eliminating GPU texture leaks across Capture, Settings, and Clipboard drags.
pub struct StripLensSession {
    pub drag_epoch: u64,
    pub strip_capture_pending: bool,
    pub strip: Option<BackdropRgba>,
    pub strip_w: f32,
    pub strip_h: f32,
    pub pad_l: f32,
    pub pad_t: f32,
    pub lens_key: Option<StripLensKey>,
    pub lens_img: Option<Arc<RenderImage>>,
}

/// Parameters configuring a 2-frame deferred own-window strip capture for Snell Liquid Glass
/// drag droplets (`StripLensSession::begin_capture`).
#[derive(Debug, Clone, Copy)]
pub struct StripCaptureParams {
    pub epoch: u64,
    pub track_rect: Rect,
    pub pad: f32,
    pub shadow_pad_logical: f32,
    pub capture_excluded: bool,
    pub is_glass: bool,
}

impl StripLensSession {
    /// Initializes a new drag session and schedules a 2-frame deferred own-window strip capture
    /// on platforms that support custom glass backdrops (`Windows`), invoking `on_ready` directly
    /// with `(epoch, captured, window, cx)`.
    pub fn begin_capture_shared(
        params: StripCaptureParams,
        window: &mut Window,
        on_ready: impl FnOnce(u64, Option<BackdropRgba>, &mut Window, &mut App) + 'static,
    ) -> Self {
        let win_w = window.bounds().size.width.as_f32().max(1.0);
        let win_h = window.bounds().size.height.as_f32().max(1.0);
        let track_rect = params.track_rect;
        let pad = params.pad;
        let cap_x = (track_rect.origin.x - pad).max(0.0);
        let cap_y = (track_rect.origin.y - pad).max(0.0);
        let cap_r = (track_rect.origin.x + track_rect.size.width + pad).min(win_w);
        let cap_b = (track_rect.origin.y + track_rect.size.height + pad).min(win_h);
        let cap_w = (cap_r - cap_x).max(8.0);
        let cap_h = (cap_b - cap_y).max(8.0);
        let pad_l = track_rect.origin.x - cap_x;
        let pad_t = track_rect.origin.y - cap_y;

        let needs_capture = params.is_glass && snipark_platform::uses_custom_glass_backdrop();
        if needs_capture && let Some(raw_handle) = raw_window_handle_of(window) {
            let cap_rect = Rect::new(cap_x, cap_y, cap_w, cap_h);
            let scale = window.scale_factor();
            let epoch = params.epoch;
            let shadow_pad_logical = params.shadow_pad_logical;
            let capture_excluded = params.capture_excluded;
            window.on_next_frame(move |window, _cx| {
                window.on_next_frame(move |window, cx| {
                    let captured = capture_own_window_region_rgba(
                        raw_handle,
                        shadow_pad_logical,
                        scale,
                        capture_excluded,
                        Some(cap_rect),
                    );
                    on_ready(epoch, captured, window, cx);
                });
            });
        }

        Self {
            drag_epoch: params.epoch,
            strip_capture_pending: needs_capture,
            strip: None,
            strip_w: cap_w,
            strip_h: cap_h,
            pad_l,
            pad_t,
            lens_key: None,
            lens_img: None,
        }
    }

    /// Initializes a new drag session tied to a GPUI view entity, forwarding the captured strip
    /// back into `&mut V` only if the entity is still alive.
    pub fn begin_capture<V: 'static>(
        params: StripCaptureParams,
        window: &mut Window,
        cx: &mut Context<V>,
        on_ready: impl FnOnce(&mut V, u64, Option<BackdropRgba>, &mut Context<V>) + 'static,
    ) -> Self {
        let weak_self = cx.entity().downgrade();
        Self::begin_capture_shared(params, window, move |epoch, captured, _window, cx| {
            let _ = weak_self.update(cx, |view, cx| {
                on_ready(view, epoch, captured, cx);
            });
        })
    }

    /// Returns `true` when an own-window backdrop strip has been captured for Snell refraction.
    pub fn has_strip(&self) -> bool {
        self.strip.is_some()
    }

    /// Completes the deferred strip capture if `epoch` matches this session.
    pub fn complete_capture(&mut self, epoch: u64, captured: Option<BackdropRgba>) -> bool {
        if self.drag_epoch != epoch {
            return false;
        }
        self.strip_capture_pending = false;
        self.strip = captured;
        self.lens_key = None;
        true
    }

    /// Returns whether the resting pill underneath should hide while the Snell droplet renders.
    pub fn should_hide_resting_pill(&self, is_glass: bool) -> bool {
        is_glass
            && (self.strip_capture_pending
                || self.strip.is_some()
                || !snipark_platform::uses_custom_glass_backdrop())
    }

    /// Resolves and caches a segmented/tool-track Snell droplet image, immediately dropping the
    /// previous GPU atlas tile whenever the quantized geometry or theme changes.
    /// `spec.center_x` and `spec.center_y` are track-local; `pad_l`/`pad_t` and captured strip
    /// dimensions are applied automatically.
    pub fn resolve_segmented_droplet(
        &mut self,
        spec: LensSpec,
        window: Option<&mut Window>,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let cfg = spec.settings.clamped();
        if cfg.engine == GlassEngine::Solid || self.strip_capture_pending {
            return None;
        }
        let strip_cx = self.pad_l + spec.center_x;
        let strip_cy = self.pad_t + spec.center_y;
        let has_strip = self.strip.is_some();
        let key: StripLensKey = (
            (strip_cx * 2.0).round() as i32,
            (spec.lens_w * 2.0).round() as i32,
            has_strip,
            spec.is_dark,
            cfg,
        );
        if self.lens_key != Some(key) {
            let next = synthesize_segmented_lens_droplet(
                self.strip.as_ref(),
                LensSpec {
                    track_w: self.strip_w,
                    track_h: self.strip_h,
                    center_x: strip_cx,
                    center_y: strip_cy,
                    settings: cfg,
                    ..spec
                },
            );
            replace_render_image(&mut self.lens_img, next, window, cx);
            self.lens_key = Some(key);
        }
        self.lens_img.clone()
    }

    /// Resolves and caches a slider Snell droplet image, immediately dropping the previous GPU
    /// atlas tile whenever ratio/width/theme changes.
    pub fn resolve_slider_droplet(
        &mut self,
        ratio: f32,
        spec: LensSpec,
        window: Option<&mut Window>,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let cfg = spec.settings.clamped();
        if cfg.engine == GlassEngine::Solid || self.strip_capture_pending {
            return None;
        }
        let has_strip = self.strip.is_some();
        let key: StripLensKey = (
            (ratio * 200.0).round() as i32,
            (spec.track_w * 2.0).round() as i32,
            has_strip,
            spec.is_dark,
            cfg,
        );
        if self.lens_key != Some(key) {
            let strip_arg = self.strip.as_ref().map(|s| SliderBackdropStrip {
                strip: s,
                strip_w: self.strip_w,
                strip_h: self.strip_h,
                pad_l: self.pad_l,
                pad_t: self.pad_t,
            });
            let next = synthesize_slider_lens_droplet(ratio, spec, strip_arg);
            replace_render_image(&mut self.lens_img, next, window, cx);
            self.lens_key = Some(key);
        }
        self.lens_img.clone()
    }

    /// Releases the cached GPU `RenderImage` and CPU strip buffer.
    pub fn release(&mut self, window: Option<&mut Window>, cx: &mut App) {
        drop_render_image(&mut self.lens_img, window, cx);
        self.strip = None;
        self.lens_key = None;
        self.strip_capture_pending = false;
    }
}

// ---------------------------------------------------------------------------
// Shared Cached Floating Dock Glass Surface (Overlay, Pin, Scroll HUD)
// ---------------------------------------------------------------------------

/// Quantized cache key for a floating Liquid Glass dock, side pill, or dropdown surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockGlassKey {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub r: i32,
    pub theme_mode: ThemeMode,
    pub os_dark: bool,
    pub glass: GlassSettings,
    pub scene_rev: u64,
}

/// Leak-free GPU cache entry for a single floating dock/pill/dropdown Liquid Glass island.
#[derive(Default)]
pub struct CachedDockGlass {
    pub key: Option<DockGlassKey>,
    pub image: Option<Arc<RenderImage>>,
    pub is_dark: bool,
}

impl CachedDockGlass {
    pub fn release(&mut self, window: Option<&mut Window>, cx: &mut App) {
        drop_render_image(&mut self.image, window, cx);
        self.key = None;
    }
}

/// Request describing a floating Liquid Glass dock/pill sampled from an in-RAM RGBA8 scene buffer.
pub struct DockSurfaceRequest<'a> {
    pub src_rgba: &'a [u8],
    pub src_w: u32,
    pub src_h: u32,
    pub image_rect: Rect,
    pub scale_x: f32,
    pub scale_y: f32,
    pub ui_rect: Rect,
    pub corner_radius: f32,
    pub shadow_pad: f32,
    pub theme_mode: ThemeMode,
    pub os_dark: bool,
    pub glass: GlassSettings,
    pub scene_rev: u64,
}

/// Resolves (or hits cache for) a floating Liquid Glass dock surface sampled from `req.src_rgba`,
/// returning `(Option<Arc<RenderImage>>, resolved_is_dark)` while dropping superseded GPU tiles.
pub fn resolve_dock_glass_surface(
    cache: &mut CachedDockGlass,
    req: DockSurfaceRequest<'_>,
    window: Option<&mut Window>,
    cx: &mut App,
) -> (Option<Arc<RenderImage>>, bool) {
    let clamped_glass = req.glass.clamped();
    if clamped_glass.engine == GlassEngine::Solid {
        if cache.image.is_some() {
            drop_render_image(&mut cache.image, window, cx);
        }
        cache.key = None;
        let dark = match req.theme_mode {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::System => req.os_dark,
        };
        cache.is_dark = dark;
        return (None, dark);
    }

    let key = DockGlassKey {
        x: req.ui_rect.origin.x.round() as i32,
        y: req.ui_rect.origin.y.round() as i32,
        w: req.ui_rect.size.width.round() as i32,
        h: req.ui_rect.size.height.round() as i32,
        r: req.corner_radius.round() as i32,
        theme_mode: req.theme_mode,
        os_dark: req.os_dark,
        glass: clamped_glass,
        scene_rev: req.scene_rev,
    };
    if cache.key == Some(key) {
        return (cache.image.clone(), cache.is_dark);
    }

    let pad = req.shadow_pad;
    let region_px = Rect::new(
        (req.ui_rect.origin.x - pad - req.image_rect.origin.x) * req.scale_x,
        (req.ui_rect.origin.y - pad - req.image_rect.origin.y) * req.scale_y,
        (req.ui_rect.size.width + pad * 2.0) * req.scale_x,
        (req.ui_rect.size.height + pad * 2.0) * req.scale_y,
    );
    let luma = sample_rgba_region_luma(req.src_rgba, req.src_w, req.src_h, region_px);
    let is_dark = resolve_adaptive_dark(req.theme_mode, Some(luma), req.os_dark, None);

    let next_img = synthesize_dock_glass_surface(
        req.src_rgba,
        req.src_w,
        req.src_h,
        region_px,
        DockGlassSpec {
            logical_width: req.ui_rect.size.width,
            logical_height: req.ui_rect.size.height,
            corner_radius: req.corner_radius,
            shadow_pad: pad,
            is_dark,
            settings: clamped_glass,
        },
    )
    .map(|(img, _)| img);

    replace_render_image(&mut cache.image, next_img.clone(), window, cx);
    cache.key = Some(key);
    cache.is_dark = is_dark;
    (next_img, is_dark)
}

/// Fast `8×8` grid BT.709 perceived luminance probe over an in-RAM RGBA8 image buffer.
pub fn sample_rgba_region_luma(src_rgba: &[u8], src_w: u32, src_h: u32, region_px: Rect) -> f32 {
    if src_w < 2 || src_h < 2 || src_rgba.len() < (src_w as usize * src_h as usize * 4) {
        return 0.5;
    }
    let max_x = (src_w - 1) as f32;
    let max_y = (src_h - 1) as f32;
    let mut sum = 0.0f32;
    let mut count = 0u32;
    const GRID: usize = 8;
    for gy in 0..GRID {
        let ty = (gy as f32 + 0.5) / GRID as f32;
        let py = (region_px.origin.y + region_px.size.height * ty)
            .floor()
            .clamp(0.0, max_y) as usize;
        for gx in 0..GRID {
            let tx = (gx as f32 + 0.5) / GRID as f32;
            let px = (region_px.origin.x + region_px.size.width * tx)
                .floor()
                .clamp(0.0, max_x) as usize;
            let idx = (py * src_w as usize + px) * 4;
            if idx + 2 < src_rgba.len() {
                let r = src_rgba[idx] as f32 / 255.0;
                let g = src_rgba[idx + 1] as f32 / 255.0;
                let b = src_rgba[idx + 2] as f32 / 255.0;
                sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                count += 1;
            }
        }
    }
    if count == 0 {
        0.5
    } else {
        (sum / count as f32).clamp(0.0, 1.0)
    }
}

/// Generates a clean smooth gradient RGBA8 fallback backdrop for floating Liquid Glass surfaces
/// (standalone editor, scroll HUD) when a live OS desktop capture is unavailable.
pub fn synthetic_fallback_backdrop(width: u32, height: u32, is_dark: bool) -> Vec<u8> {
    let w = width.max(4);
    let h = height.max(4);
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        let fy = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let fx = x as f32 / w.max(1) as f32;
            let t = (fx * 0.45 + fy * 0.55).clamp(0.0, 1.0);
            let (r, g, b) = if is_dark {
                (
                    (22.0 + t * 18.0) as u8,
                    (28.0 + t * 22.0) as u8,
                    (46.0 + t * 28.0) as u8,
                )
            } else {
                (
                    (232.0 + t * 14.0) as u8,
                    (238.0 + t * 12.0) as u8,
                    (248.0 + t * 6.0) as u8,
                )
            };
            let idx = ((y * w + x) as usize) * 4;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_drag(initial_idx: usize, start_x: f32) -> SegmentedDragController {
        let rects = vec![
            TrackPillMetric {
                left: 0.0,
                width: 60.0,
            },
            TrackPillMetric {
                left: 60.0,
                width: 60.0,
            },
            TrackPillMetric {
                left: 120.0,
                width: 80.0,
            },
        ];
        let metric = rects[initial_idx];
        SegmentedDragController {
            active: Some(ActiveGlassSegmentDrag {
                control_id: "trans-provider".to_string(),
                items_origin_x: 100.0,
                rects,
                initial_idx,
                hover_idx: initial_idx,
                center_x: metric.left + metric.width * 0.5,
                pill_w: metric.width,
                start_x,
                moved: false,
                commits: Vec::new(),
                lens: StripLensSession {
                    drag_epoch: 1,
                    strip_capture_pending: false,
                    strip: None,
                    strip_w: 200.0,
                    strip_h: 32.0,
                    pad_l: 8.0,
                    pad_t: 8.0,
                    lens_key: None,
                    lens_img: None,
                },
            }),
            ..Default::default()
        }
    }

    #[test]
    fn segmented_drag_ignores_micro_jitter_and_slides_across_slots() {
        let mut ctrl = sample_drag(0, 130.0);
        // Micro jitter (< 4px) keeps moved == false and stays on initial slot 0.
        let _ = ctrl.update_pointer_x(132.0);
        let seg = ctrl.active.as_ref().unwrap();
        assert!(!seg.moved);
        assert_eq!(seg.hover_idx, 0);

        // Sliding right across slot 1 into slot 2 switches hover_idx and tracks pointer center.
        assert!(ctrl.update_pointer_x(250.0));
        let seg = ctrl.active.as_ref().unwrap();
        assert!(seg.moved);
        assert_eq!(seg.hover_idx, 2);
        assert!(seg.center_x > 120.0);
    }
}
