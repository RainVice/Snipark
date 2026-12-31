use std::sync::Arc;

use gpui::{
    AnimationExt, AnyElement, Context, Focusable, Hsla, MouseButton, MouseDownEvent, ObjectFit,
    RenderImage, SharedString, SpringAnimation, Window, div, img, prelude::*, px, rgb, rgba,
};
use snipark_capture::{
    AnnotationTool, AnnotationToolGroup, DEFAULT_PALETTE, MosaicMode, PixelBuffer, PixelRect,
    RgbaColor, ToolSizeMemory,
};
use snipark_domain::{GlassEngine, GlassSettings, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{is_macos, prefers_reduced_motion};

use super::CaptureOverlayView;
use super::session::{
    CAPTURE_STRIP_PAD, CaptureUiDrag, DOCK_GLASS_PAD, EDITOR_GLASS_PAD, MAIN_DOCK_H, PROP_DOCK_H,
    SEG_LENS_H, SIDE_PILL_H, SIDE_PILL_W, SIZE_SLIDER_W, SLIDER_BAR_H, SLIDER_KNOB_H,
    SLIDER_KNOB_W, SLIDER_LENS_H, SLIDER_LENS_W, SLIDER_STRIP_PAD, TOOL_LENS_H, TOOL_SLOT_DROP_W,
    TOOL_SLOT_GAP, TOOL_SLOT_SINGLE_W, TOOL_TRACK_H, tool_slot_rects_with_dims,
};
use crate::capture::shared_annotation::{tool_icon, tool_label_key};
use crate::shared::glass_controls::{
    DockSurfaceRequest, DropletLayerSpec, GlassControlPalette, RestingPillSpec, SliderVisualSpec,
    glass_drag_capsule_layer, glass_resting_pill, glass_slider_visual, glass_snell_droplet_layer,
    resolve_dock_glass_surface, synthetic_fallback_backdrop,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{LensSpec, SPRING_POPOVER_ENTER, spring_for_motion};
use crate::shared::theme::ThemeTokens;
use crate::shared::ui_kit::{simple_tooltip, simple_tooltip_with_shortcut};

/// Snapshot of read-only session & viewport metrics passed from `canvas.rs` to dock builders.
pub(super) struct OverlayDockSnapshot {
    pub win_w: f32,
    pub win_h: f32,
    pub img_rect: Rect,
    pub sx: f32,
    pub sy: f32,
    pub inv_sx: f32,
    pub inv_sy: f32,
    pub disp_phys: PixelRect,
    pub os_dark: bool,
    pub editor_shell_dark: bool,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
    pub locale: ResolvedLocale,
    pub annot_mode: bool,
    pub active_tool: AnnotationTool,
    pub active_color: RgbaColor,
    pub active_stroke: f32,
    pub active_font_size: f32,
    pub tool_sizes: ToolSizeMemory,
    pub shape_filled: bool,
    pub spotlight_ellipse: bool,
    pub mosaic_mode: MosaicMode,
    pub blur_smart_mode: bool,
    pub redact_smart_mode: bool,
    pub smart_redact_active: bool,
    pub smart_mosaic_loading: bool,
    pub smart_mosaic_total: usize,
    pub smart_mosaic_sensitive_total: usize,
    pub smart_mosaic_sensitive_unredacted: usize,
    pub magnifier_zoom: f32,
    pub group_last_tool: [AnnotationTool; 8],
    pub open_tool_dropdown: Option<AnnotationToolGroup>,
    pub corner_radius: u32,
    pub shadow_enabled: bool,
    pub aspect_locked: bool,
    pub refresh_holding: bool,
    pub refresh_count: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    pub has_selected_ann: bool,
    pub pending_text_pos: Option<(f32, f32)>,
    pub pin_shortcut: Option<SharedString>,
}

impl OverlayDockSnapshot {
    pub(super) fn phys_to_ui_x(&self, vx: f32) -> f32 {
        self.img_rect.left() + (vx - self.disp_phys.x as f32) * self.inv_sx
    }

    pub(super) fn phys_to_ui_y(&self, vy: f32) -> f32 {
        self.img_rect.top() + (vy - self.disp_phys.y as f32) * self.inv_sy
    }
}

fn rects_overlap(a: Rect, b: Rect) -> bool {
    a.left() < b.right() && a.right() > b.left() && a.top() < b.bottom() && a.bottom() > b.top()
}

fn union_rect(a: Rect, b: Rect) -> Rect {
    let l = a.left().min(b.left());
    let t = a.top().min(b.top());
    let r = a.right().max(b.right());
    let bt = a.bottom().max(b.bottom());
    Rect::new(l, t, (r - l).max(0.0), (bt - t).max(0.0))
}

impl CaptureOverlayView {
    /// Renders the right-side 4-control vertical Liquid Glass pill (Corner Radius, Aspect Lock,
    /// Shadow, Click/Hold Refresh) while avoiding overlap with `avoid_dock_rect` on short selections.
    pub(super) fn render_side_pill(
        &mut self,
        snap: &OverlayDockSnapshot,
        sel_phys: PixelRect,
        avoid_dock_rect: Option<Rect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let vis = sel_phys
            .intersection(snap.disp_phys)
            .unwrap_or(snap.disp_phys);
        let sel_l = snap.phys_to_ui_x(vis.x as f32);
        let sel_r = snap.phys_to_ui_x(vis.right() as f32);
        let sel_t = snap.phys_to_ui_y(vis.y as f32);

        let mut side_x = if sel_r + 10.0 + SIDE_PILL_W <= snap.win_w - 8.0 {
            sel_r + 10.0
        } else {
            (sel_r - SIDE_PILL_W - 10.0).max(8.0)
        };
        let mut side_y = sel_t.clamp(8.0, (snap.win_h - SIDE_PILL_H - 8.0).max(8.0));

        // Avoid colliding with MainDock / PropDock on short selections.
        if let Some(avoid) = avoid_dock_rect {
            let candidate = Rect::new(side_x, side_y, SIDE_PILL_W, SIDE_PILL_H);
            if rects_overlap(candidate, avoid) {
                let above_y = avoid.top() - SIDE_PILL_H - 8.0;
                let below_y = avoid.bottom() + 8.0;
                if above_y >= 8.0 {
                    side_y = above_y;
                } else if below_y + SIDE_PILL_H <= snap.win_h - 8.0 {
                    side_y = below_y;
                } else if sel_l - 10.0 - SIDE_PILL_W >= 8.0 {
                    side_x = sel_l - 10.0 - SIDE_PILL_W;
                }
            }
        }

        let (side_glass, side_dark) = resolve_dock_glass_surface(
            &mut self.side_dock_glass,
            DockSurfaceRequest {
                src_rgba: &self.display_image.rgba,
                src_w: self.display_image.width,
                src_h: self.display_image.height,
                image_rect: snap.img_rect,
                scale_x: snap.sx,
                scale_y: snap.sy,
                ui_rect: Rect::new(side_x, side_y, SIDE_PILL_W, SIDE_PILL_H),
                corner_radius: SIDE_PILL_W * 0.5,
                shadow_pad: DOCK_GLASS_PAD,
                theme_mode: snap.theme_mode,
                os_dark: snap.os_dark,
                glass: snap.glass,
                scene_rev: snap.refresh_count,
            },
            Some(window),
            cx,
        );

        let locale = snap.locale;
        let side_theme = if side_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let side_ink: Hsla = if side_dark {
            rgb(0xF1F5F9).into()
        } else {
            rgb(0x0F172A).into()
        };
        let side_hover_bg = if side_dark {
            rgba(0xFFFFFF22)
        } else {
            rgba(0x0F172A14)
        };
        let side_active_bg = if side_dark {
            rgba(0x38BDF838)
        } else {
            rgba(0x2563EB24)
        };
        let side_active_ink: Hsla = if side_dark {
            rgb(0x7DD3FC).into()
        } else {
            rgb(0x1D4ED8).into()
        };
        let refresh_active_bg = if side_dark {
            rgba(0x38BDF848)
        } else {
            rgba(0x0284C72E)
        };

        let side_btn = |id: &'static str, ic: Icon, active: bool, tip: TextKey| {
            div()
                .id(id)
                .relative()
                .w(px(32.0))
                .h(px(32.0))
                .rounded_full()
                .bg(if active {
                    side_active_bg.into()
                } else {
                    gpui::transparent_black()
                })
                .hover(move |st| {
                    st.bg(if active {
                        side_active_bg
                    } else {
                        side_hover_bg
                    })
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .tooltip(move |_w, cx| simple_tooltip(t(locale, tip), side_theme, cx))
                .child(icon(
                    ic,
                    15.0,
                    if active { side_active_ink } else { side_ink },
                ))
        };

        let mut side_pill = div()
            .id("cap-side-pill")
            .absolute()
            .left(px(side_x))
            .top(px(side_y))
            .w(px(SIDE_PILL_W))
            .h(px(SIDE_PILL_H))
            .rounded_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation());

        if let Some(glass_img) = side_glass {
            side_pill = side_pill.child(
                div()
                    .absolute()
                    .left(px(-DOCK_GLASS_PAD))
                    .top(px(-DOCK_GLASS_PAD))
                    .w(px(SIDE_PILL_W + DOCK_GLASS_PAD * 2.0))
                    .h(px(SIDE_PILL_H + DOCK_GLASS_PAD * 2.0))
                    .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
            );
        } else {
            side_pill = side_pill
                .bg(side_theme.solid_card_bg)
                .border_1()
                .border_color(side_theme.border)
                .shadow(side_theme.popover_shadow());
        }

        let corner_radius = snap.corner_radius;
        let radius_btn = side_btn(
            "cap-side-radius",
            Icon::CornerRadius,
            corner_radius > 0,
            TextKey::CaptureSideCornerRadius,
        )
        .on_scroll(cx.listener(Self::handle_corner_radius_wheel))
        .on_click(cx.listener(|v, _, _, cx| {
            let (next_r, lbl) = v.session.update(cx, |s, cx| {
                let r = s.toggle_corner_radius();
                cx.notify();
                (r, t(s.locale, TextKey::CaptureWheelRadiusLabel).to_string())
            });
            v.show_wheel_hud(lbl, format!("{next_r}px"), None, cx);
        }))
        .when(corner_radius > 0, |el| {
            el.child(
                div()
                    .absolute()
                    .right(px(1.0))
                    .bottom(px(0.0))
                    .px(px(3.0))
                    .rounded(px(4.0))
                    .bg(if side_dark {
                        rgba(0x0F172AE0)
                    } else {
                        rgba(0xFFFFFFE6)
                    })
                    .text_size(px(8.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(side_active_ink)
                    .child(format!("{corner_radius}")),
            )
        });

        let aspect_btn = side_btn(
            "cap-side-aspect",
            Icon::AspectRatio,
            snap.aspect_locked,
            TextKey::CaptureSideAspectRatio,
        )
        .on_click(cx.listener(|v, _, _, cx| {
            let (lbl, val) = v.session.update(cx, |s, cx| {
                let next = !s.selection.aspect_locked;
                s.selection.set_aspect_locked(next);
                cx.notify();
                (
                    t(s.locale, TextKey::CaptureSideAspectRatio).to_string(),
                    t(
                        s.locale,
                        if next {
                            TextKey::CaptureSideAspectLocked
                        } else {
                            TextKey::CmdUnlock
                        },
                    )
                    .to_string(),
                )
            });
            v.show_wheel_hud(lbl, val, None, cx);
        }));

        let shadow_btn = side_btn(
            "cap-side-shadow",
            Icon::DropShadow,
            snap.shadow_enabled,
            TextKey::CaptureSideShadow,
        )
        .on_scroll(cx.listener(Self::handle_shadow_wheel))
        .on_click(cx.listener(|v, _, _, cx| {
            let (enabled, blur, lbl) = v.session.update(cx, |s, cx| {
                let en = s.toggle_shadow();
                cx.notify();
                (
                    en,
                    s.shadow_blur,
                    t(s.locale, TextKey::CaptureWheelShadowLabel).to_string(),
                )
            });
            let val = if enabled {
                format!("{blur}px")
            } else {
                "0px".to_string()
            };
            v.show_wheel_hud(lbl, val, None, cx);
        }));

        let refresh_holding = snap.refresh_holding;
        let refresh_btn = div()
            .id("cap-side-refresh")
            .w(px(32.0))
            .h(px(32.0))
            .rounded_full()
            .bg(if refresh_holding {
                refresh_active_bg.into()
            } else {
                gpui::transparent_black()
            })
            .hover(move |st| {
                st.bg(if refresh_holding {
                    refresh_active_bg
                } else {
                    side_hover_bg
                })
            })
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .tooltip(move |_w, cx| {
                simple_tooltip(t(locale, TextKey::CaptureSideRefresh), side_theme, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    cx.stop_propagation();
                    v.start_refresh_hold(cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    cx.stop_propagation();
                    v.stop_refresh_hold(cx);
                }),
            )
            .child(icon(
                Icon::Refresh,
                15.0,
                if refresh_holding {
                    side_active_ink
                } else {
                    side_ink
                },
            ));

        side_pill
            .child(
                div()
                    .relative()
                    .size_full()
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_between()
                    .gap(px(4.0))
                    .child(radius_btn)
                    .child(aspect_btn)
                    .child(shadow_btn)
                    .child(refresh_btn),
            )
            .into_any_element()
    }

    /// Renders the unified Liquid Glass Main Dock, Secondary Property Island, and Floating Tool
    /// Group Dropdown (100% D35 `center_magnify: false` `1.00×` Snell droplets preserved!).
    /// Returns `(combined_dock_bounds, rendered_elements)` so callers prevent side-pill / OCR overlap.
    pub(super) fn render_main_and_prop_docks(
        &mut self,
        snap: &OverlayDockSnapshot,
        sel_phys: PixelRect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Rect, Vec<AnyElement>) {
        let mut out = Vec::with_capacity(3);
        let vis = sel_phys
            .intersection(snap.disp_phys)
            .unwrap_or(snap.disp_phys);
        let sel_l = snap.phys_to_ui_x(vis.x as f32);
        let sel_r = snap.phys_to_ui_x(vis.right() as f32);
        let sel_t = snap.phys_to_ui_y(vis.y as f32);
        let sel_b = snap.phys_to_ui_y(vis.bottom() as f32);
        let locale = snap.locale;
        let glass = snap.glass;
        let is_glass = glass.engine != GlassEngine::Solid;

        let fallback_rgba;
        let (dock_src_rgba, dock_src_w, dock_src_h, dock_src_rect, dock_sx, dock_sy): (
            &[u8],
            u32,
            u32,
            Rect,
            f32,
            f32,
        ) = if self.editor_only {
            if let Some(b) = self.editor_backdrop.as_deref() {
                (
                    &b.rgba,
                    b.width,
                    b.height,
                    Rect::new(0.0, 0.0, snap.win_w, snap.win_h),
                    b.width as f32 / snap.win_w.max(1.0),
                    b.height as f32 / snap.win_h.max(1.0),
                )
            } else {
                fallback_rgba = synthetic_fallback_backdrop(64, 64, snap.editor_shell_dark);
                (
                    &fallback_rgba,
                    64,
                    64,
                    Rect::new(0.0, 0.0, snap.win_w, snap.win_h),
                    64.0 / snap.win_w.max(1.0),
                    64.0 / snap.win_h.max(1.0),
                )
            }
        } else {
            let b: &PixelBuffer = self.display_image.as_ref();
            (&b.rgba, b.width, b.height, snap.img_rect, snap.sx, snap.sy)
        };

        let outer_margin = if self.editor_only {
            EDITOR_GLASS_PAD + 10.0
        } else {
            8.0
        };
        let max_avail_w = (snap.win_w - outer_margin * 2.0).max(360.0);
        let action_count = if self.editor_only { 5usize } else { 8usize };

        let full_tool_rects =
            tool_slot_rects_with_dims(TOOL_SLOT_SINGLE_W, TOOL_SLOT_DROP_W, TOOL_SLOT_GAP);
        let full_track_outer = full_tool_rects.last().map(|&(x, w)| x + w).unwrap_or(310.0) + 4.0;
        let full_actions_w =
            (action_count as f32) * 30.0 + (action_count as f32) * 2.0 + 4.0 + 32.0;
        let full_main_w = 7.0 * 2.0 + full_track_outer + 10.0 + full_actions_w + 4.0;

        let compact = (max_avail_w / full_main_w).clamp(0.70, 1.0);
        let (
            slot_single_w,
            slot_drop_w,
            slot_gap,
            act_btn_w,
            act_gap,
            copy_ml,
            copy_w,
            dock_px,
            cluster_gap,
        ) = if full_main_w <= max_avail_w {
            (
                TOOL_SLOT_SINGLE_W,
                TOOL_SLOT_DROP_W,
                TOOL_SLOT_GAP,
                30.0f32,
                2.0f32,
                4.0f32,
                32.0f32,
                7.0f32,
                10.0f32,
            )
        } else {
            (
                (TOOL_SLOT_SINGLE_W * compact).floor().max(22.0),
                (TOOL_SLOT_DROP_W * compact).floor().max(30.0),
                if compact < 0.88 { 1.0 } else { TOOL_SLOT_GAP },
                (30.0 * compact).floor().max(22.0),
                if compact < 0.88 { 1.0 } else { 2.0 },
                if compact < 0.88 { 2.0 } else { 4.0 },
                (32.0 * compact).floor().max(24.0),
                if compact < 0.88 { 5.0 } else { 7.0 },
                (10.0 * compact).floor().max(4.0),
            )
        };
        let drop_caret_w = (slot_drop_w * 0.33).floor().clamp(10.0, 14.0);
        let drop_main_w = (slot_drop_w - drop_caret_w).max(18.0);

        let tool_rects = tool_slot_rects_with_dims(slot_single_w, slot_drop_w, slot_gap);
        let track_inner_w = tool_rects.last().map(|&(x, w)| x + w).unwrap_or(310.0);
        let track_outer_w = track_inner_w + 4.0;
        let actions_w =
            (action_count as f32) * act_btn_w + (action_count as f32) * act_gap + copy_ml + copy_w;
        let main_w =
            (dock_px * 2.0 + track_outer_w + cluster_gap + actions_w + 4.0).min(max_avail_w);
        let main_x = if self.editor_only {
            ((snap.win_w - main_w) * 0.5).max(outer_margin)
        } else {
            (sel_r - main_w).max(sel_l).clamp(
                outer_margin,
                (snap.win_w - main_w - outer_margin).max(outer_margin),
            )
        };
        let stacked_h = if snap.annot_mode {
            MAIN_DOCK_H + 8.0 + PROP_DOCK_H
        } else {
            MAIN_DOCK_H
        };
        let (main_y, prop_above) = if self.editor_only {
            (
                (snap.win_h - EDITOR_GLASS_PAD - MAIN_DOCK_H - 12.0).max(EDITOR_GLASS_PAD + 44.0),
                true,
            )
        } else if sel_b + 10.0 + stacked_h <= snap.win_h - 6.0 {
            (sel_b + 10.0, false)
        } else if sel_t - 10.0 - stacked_h >= 6.0 {
            (sel_t - 10.0 - MAIN_DOCK_H, true)
        } else {
            ((snap.win_h - MAIN_DOCK_H - 14.0).max(8.0), true)
        };

        let mut combined_dock_rect = Rect::new(main_x, main_y, main_w, MAIN_DOCK_H);

        let (main_glass, dock_dark) = resolve_dock_glass_surface(
            &mut self.main_dock_glass,
            DockSurfaceRequest {
                src_rgba: dock_src_rgba,
                src_w: dock_src_w,
                src_h: dock_src_h,
                image_rect: dock_src_rect,
                scale_x: dock_sx,
                scale_y: dock_sy,
                ui_rect: combined_dock_rect,
                corner_radius: MAIN_DOCK_H * 0.5,
                shadow_pad: DOCK_GLASS_PAD,
                theme_mode: snap.theme_mode,
                os_dark: snap.os_dark,
                glass,
                scene_rev: snap.refresh_count,
            },
            Some(window),
            cx,
        );

        let main_theme = if dock_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let main_pal = GlassControlPalette::resolve(dock_dark, is_glass);
        let ink_primary = main_pal.ink_primary;
        let ink_muted = main_pal.ink_muted;
        let hover_pill_bg = main_pal.hover_bg;

        let track_x = main_x + dock_px;
        let track_y = main_y + (MAIN_DOCK_H - TOOL_TRACK_H) * 0.5;
        let tool_track_rect = Rect::new(track_x, track_y, track_outer_w, TOOL_TRACK_H);
        let track_left_abs = track_x + 2.0;
        let active_group_idx = snap.active_tool.group().index();

        struct ToolDragRender {
            hover_idx: usize,
            center_x: f32,
            lens_w: f32,
            lens: Option<Arc<RenderImage>>,
            has_strip: bool,
            hide_rest: bool,
        }
        let tool_drag_render: Option<ToolDragRender> = match &mut self.ui_drag {
            CaptureUiDrag::ToolTrack {
                hover_idx,
                center_x,
                pill_w,
                lens,
                ..
            } => {
                let lens_w = (*pill_w + 12.0).max(46.0);
                let has_strip = lens.strip.is_some();
                let hide_rest = lens.should_hide_resting_pill(is_glass);
                // D35: `center_magnify: false` keeps exact 1.00× crystal center + rim refraction!
                let lens_img = lens.resolve_segmented_droplet(
                    LensSpec {
                        track_w: track_outer_w,
                        track_h: TOOL_TRACK_H,
                        center_x: 2.0 + *center_x,
                        center_y: TOOL_TRACK_H * 0.5,
                        lens_w,
                        lens_h: TOOL_LENS_H,
                        is_dark: dock_dark,
                        accent_rgb: None,
                        settings: glass,
                        center_magnify: false,
                    },
                    Some(window),
                    cx,
                );
                Some(ToolDragRender {
                    hover_idx: *hover_idx,
                    center_x: *center_x,
                    lens_w,
                    lens: lens_img,
                    has_strip,
                    hide_rest,
                })
            }
            _ => None,
        };

        let dragging_tool = tool_drag_render.is_some();
        let rest_slot_idx = tool_drag_render
            .as_ref()
            .map(|r| r.hover_idx)
            .unwrap_or(active_group_idx);
        let (rest_x, rest_w) = tool_rects
            .get(rest_slot_idx)
            .copied()
            .unwrap_or((0.0, slot_single_w));
        let tool_top_px = (TOOL_TRACK_H - 4.0 - TOOL_LENS_H) * 0.5;

        let mut tool_inner = div()
            .relative()
            .h(px(TOOL_TRACK_H - 4.0))
            .flex()
            .items_center();

        if snap.annot_mode || dragging_tool {
            let hide_rest = tool_drag_render.as_ref().is_some_and(|r| r.hide_rest);
            tool_inner = tool_inner.child(glass_resting_pill(RestingPillSpec {
                id_prefix: "cap-tool-cap",
                x: rest_x,
                width: rest_w,
                height: TOOL_TRACK_H - 4.0,
                top_offset: 0.0,
                dragging: dragging_tool,
                hide_when_dragging: hide_rest,
                palette: &main_pal,
            }));
        }

        if let Some(ref td) = tool_drag_render
            && !td.has_strip
            && let Some(ref lens_arc) = td.lens
        {
            tool_inner = tool_inner.child(glass_drag_capsule_layer(DropletLayerSpec {
                anim_id: SharedString::from("cap-tool-drag-pop"),
                center_x: td.center_x,
                top: tool_top_px,
                lens_w: td.lens_w,
                lens_h: TOOL_LENS_H,
                lens_img: lens_arc.clone(),
            }));
        }

        let mut slots_row = div().relative().flex().items_center().gap(px(slot_gap));
        for &group in AnnotationToolGroup::ALL {
            let gidx = group.index();
            let (slot_x, slot_w) = tool_rects[gidx];
            let remembered = snap.group_last_tool[gidx];
            let is_open = snap.open_tool_dropdown == Some(group);
            let show_main_tips = snap.open_tool_dropdown.is_none();
            let is_highlighted = match tool_drag_render.as_ref() {
                Some(td) => td.hover_idx == gidx,
                None => snap.annot_mode && active_group_idx == gidx,
            };
            let ic = tool_icon(remembered);
            let label_key = tool_label_key(remembered);
            let slot_ink = if is_highlighted {
                ink_primary
            } else if dock_dark {
                rgba(0xF8FAFCC8).into()
            } else {
                rgba(0x0F172ACC).into()
            };

            let rects_for_main = tool_rects.clone();
            if group.has_dropdown() {
                let rects_for_caret = tool_rects.clone();
                slots_row = slots_row.child(
                    div()
                        .id(("cap-slot-drop", gidx))
                        .w(px(slot_w))
                        .h(px(TOOL_TRACK_H - 4.0))
                        .rounded_full()
                        .hover(move |st| {
                            if is_highlighted || dragging_tool {
                                st
                            } else {
                                st.bg(hover_pill_bg)
                            }
                        })
                        .flex()
                        .items_center()
                        .on_scroll(cx.listener(move |v, ev, window, cx| {
                            v.handle_tool_wheel(remembered, ev, window, cx);
                        }))
                        .child(
                            div()
                                .id(("cap-grp-main", gidx))
                                .w(px(drop_main_w))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .when(show_main_tips, |el| {
                                    el.tooltip(move |_w, cx| {
                                        simple_tooltip(t(locale, label_key), main_theme, cx)
                                    })
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        let lens = v.begin_ui_strip_capture(
                                            tool_track_rect,
                                            CAPTURE_STRIP_PAD,
                                            is_glass,
                                            window,
                                            cx,
                                        );
                                        v.ui_drag = CaptureUiDrag::ToolTrack {
                                            track_left: track_left_abs,
                                            rects: rects_for_main.clone(),
                                            start_x: ev.position.x.as_f32(),
                                            initial_idx: gidx,
                                            hover_idx: gidx,
                                            center_x: slot_x + slot_w * 0.5,
                                            pill_w: slot_w,
                                            moved: false,
                                            clicked_caret: false,
                                            lens,
                                        };
                                        cx.notify();
                                    }),
                                )
                                .child(icon(ic, 14.5, slot_ink)),
                        )
                        .child(
                            div()
                                .id(("cap-grp-caret", gidx))
                                .w(px(drop_caret_w))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .when(show_main_tips, |el| {
                                    el.tooltip(move |_w, cx| {
                                        simple_tooltip(
                                            t(locale, TextKey::CaptureToolMore),
                                            main_theme,
                                            cx,
                                        )
                                    })
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        let lens = v.begin_ui_strip_capture(
                                            tool_track_rect,
                                            CAPTURE_STRIP_PAD,
                                            is_glass,
                                            window,
                                            cx,
                                        );
                                        v.ui_drag = CaptureUiDrag::ToolTrack {
                                            track_left: track_left_abs,
                                            rects: rects_for_caret.clone(),
                                            start_x: ev.position.x.as_f32(),
                                            initial_idx: gidx,
                                            hover_idx: gidx,
                                            center_x: slot_x + slot_w * 0.5,
                                            pill_w: slot_w,
                                            moved: false,
                                            clicked_caret: true,
                                            lens,
                                        };
                                        cx.notify();
                                    }),
                                )
                                .child(icon(
                                    if is_open {
                                        Icon::ChevronUp
                                    } else {
                                        Icon::ChevronDown
                                    },
                                    9.0,
                                    if is_highlighted || is_open {
                                        slot_ink
                                    } else {
                                        ink_muted
                                    },
                                )),
                        ),
                );
            } else {
                slots_row = slots_row.child(
                    div()
                        .id(("cap-grp-single", gidx))
                        .w(px(slot_w))
                        .h(px(TOOL_TRACK_H - 4.0))
                        .rounded_full()
                        .hover(move |st| {
                            if is_highlighted || dragging_tool {
                                st
                            } else {
                                st.bg(hover_pill_bg)
                            }
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .when(show_main_tips, |el| {
                            el.tooltip(move |_w, cx| {
                                simple_tooltip(t(locale, label_key), main_theme, cx)
                            })
                        })
                        .on_scroll(cx.listener(move |v, ev, window, cx| {
                            v.handle_tool_wheel(remembered, ev, window, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let lens = v.begin_ui_strip_capture(
                                    tool_track_rect,
                                    CAPTURE_STRIP_PAD,
                                    is_glass,
                                    window,
                                    cx,
                                );
                                v.ui_drag = CaptureUiDrag::ToolTrack {
                                    track_left: track_left_abs,
                                    rects: rects_for_main.clone(),
                                    start_x: ev.position.x.as_f32(),
                                    initial_idx: gidx,
                                    hover_idx: gidx,
                                    center_x: slot_x + slot_w * 0.5,
                                    pill_w: slot_w,
                                    moved: false,
                                    clicked_caret: false,
                                    lens,
                                };
                                cx.notify();
                            }),
                        )
                        .child(icon(ic, 14.5, slot_ink)),
                );
            }
        }
        tool_inner = tool_inner.child(slots_row);

        // D35: Real 1.00× non-magnifying Snell's-law water droplet ON TOP of icons on Windows!
        if let Some(td) = tool_drag_render
            && td.has_strip
            && let Some(lens_arc) = td.lens
        {
            tool_inner = tool_inner.child(glass_snell_droplet_layer(DropletLayerSpec {
                anim_id: SharedString::from("cap-tool-snell-pop"),
                center_x: td.center_x,
                top: tool_top_px,
                lens_w: td.lens_w,
                lens_h: TOOL_LENS_H,
                lens_img: lens_arc,
            }));
        }

        let tool_track = div()
            .id("cap-tool-track")
            .relative()
            .w(px(track_outer_w))
            .h(px(TOOL_TRACK_H))
            .p(px(2.0))
            .rounded_full()
            .bg(main_pal.track_bg)
            .flex()
            .items_center()
            .child(tool_inner);

        let full_sc = if is_macos() { "Cmd+A" } else { "Ctrl+A" };
        let save_sc = if is_macos() { "Cmd+S" } else { "Ctrl+S" };
        let undo_sc = if is_macos() { "Cmd+Z" } else { "Ctrl+Z" };
        let redo_sc = if is_macos() { "Cmd+Shift+Z" } else { "Ctrl+Y" };
        let del_sc = if is_macos() { "Backspace" } else { "Delete" };
        let show_main_tips = snap.open_tool_dropdown.is_none();

        let action_btn = |id: &'static str,
                          ic: Icon,
                          tint: Hsla,
                          tip: TextKey,
                          shortcut: Option<SharedString>,
                          enabled: bool| {
            div()
                .id(id)
                .w(px(act_btn_w))
                .h(px(act_btn_w))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .when(enabled, |el| {
                    el.cursor_pointer().hover(move |st| st.bg(hover_pill_bg))
                })
                .when(show_main_tips, |el| {
                    el.tooltip(move |_w, cx| {
                        let lbl = t(locale, tip);
                        if let Some(ref sc) = shortcut {
                            simple_tooltip_with_shortcut(lbl, sc.as_ref(), main_theme, cx)
                        } else {
                            simple_tooltip(lbl, main_theme, cx)
                        }
                    })
                })
                .child(icon(ic, 14.5, tint))
        };

        let mut action_group = div().flex().items_center().gap(px(act_gap));
        if !self.editor_only {
            action_group = action_group
                .child(
                    action_btn(
                        "cap-full",
                        Icon::Maximize,
                        ink_primary,
                        TextKey::CaptureActionFullscreen,
                        Some(SharedString::from(full_sc)),
                        true,
                    )
                    .on_click(cx.listener(|v, _, _, cx| {
                        let dp = v.display_physical_bounds;
                        let trigger_smart = v.session.update(cx, |s, cx| {
                            s.open_tool_dropdown = None;
                            s.selection.toggle_display_or_all(dp);
                            s.invalidate_smart_mosaic();
                            cx.notify();
                            s.is_smart_redact_active()
                        });
                        if trigger_smart {
                            v.ensure_smart_mosaic_detected(cx);
                        }
                    })),
                )
                .child(
                    action_btn(
                        "cap-scroll",
                        Icon::ScrollVertical,
                        ink_primary,
                        TextKey::CaptureActionScroll,
                        Some(SharedString::from("L")),
                        true,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.trigger_scroll_mode(cx))),
                )
                .child(
                    action_btn(
                        "cap-record",
                        Icon::Video,
                        ink_primary,
                        TextKey::CaptureActionRecord,
                        None,
                        true,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.trigger_record_mode(cx))),
                );
        }

        let copy_circle_bg: Hsla = if dock_dark {
            rgb(0xF8FAFC).into()
        } else {
            rgb(0x0F172A).into()
        };
        let copy_circle_hover: Hsla = if dock_dark {
            rgb(0xE2E8F0).into()
        } else {
            rgb(0x1E293B).into()
        };
        let copy_icon_ink: Hsla = if dock_dark {
            rgb(0x0F172A).into()
        } else {
            rgb(0xF8FAFC).into()
        };
        let cancel_tint: Hsla = if dock_dark {
            rgb(0xFCA5A5).into()
        } else {
            rgb(0xDC2626).into()
        };

        action_group = action_group
            .child(
                action_btn(
                    "cap-ocr",
                    Icon::ScanText,
                    ink_primary,
                    TextKey::CaptureActionOcr,
                    None,
                    true,
                )
                .on_click(cx.listener(|v, _, _, cx| v.trigger_ocr(false, cx))),
            )
            .child(
                action_btn(
                    "cap-translate",
                    Icon::Languages,
                    ink_primary,
                    TextKey::CaptureActionTranslate,
                    None,
                    true,
                )
                .on_click(cx.listener(|v, _, _, cx| v.trigger_ocr(true, cx))),
            )
            .child(
                action_btn(
                    "cap-pin",
                    Icon::Pin,
                    ink_primary,
                    TextKey::CaptureActionPin,
                    snap.pin_shortcut.clone(),
                    true,
                )
                .on_click(cx.listener(move |v, _, window, cx| {
                    v.commit_pending_annotations_for_export(window, cx);
                    let coord = v.coordinator.clone();
                    coord.update(cx, |c, cx| {
                        c.pin_active_overlay_selection(true, cx);
                    });
                })),
            )
            .child(
                action_btn(
                    "cap-save",
                    Icon::Save,
                    ink_primary,
                    TextKey::CaptureActionSave,
                    Some(SharedString::from(save_sc)),
                    true,
                )
                .on_click(cx.listener(|v, _, window, cx| {
                    v.commit_pending_annotations_for_export(window, cx);
                    if let Some(exported) = v.session.read(cx).build_exported_image() {
                        let coord = v.coordinator.clone();
                        coord.update(cx, |c, cx| c.handle_save_image(exported, true, cx));
                    }
                })),
            )
            .child(
                action_btn(
                    "cap-cancel",
                    Icon::Close,
                    cancel_tint,
                    TextKey::CaptureActionCancel,
                    Some(SharedString::from("Esc")),
                    true,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    let coord = v.coordinator.clone();
                    coord.update(cx, |c, cx| c.close_all_overlays(cx));
                })),
            )
            .child(
                div()
                    .id("cap-copy")
                    .ml(px(copy_ml))
                    .w(px(copy_w))
                    .h(px(copy_w))
                    .rounded_full()
                    .bg(copy_circle_bg)
                    .hover(move |st| st.bg(copy_circle_hover))
                    .shadow(main_pal.control_shadow.clone())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(show_main_tips, |el| {
                        el.tooltip(move |_w, cx| {
                            simple_tooltip_with_shortcut(
                                t(locale, TextKey::CaptureActionCopy),
                                "Enter",
                                main_theme,
                                cx,
                            )
                        })
                    })
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.commit_pending_annotations_for_export(window, cx);
                        if let Some(exported) = v.session.read(cx).build_exported_image() {
                            let coord = v.coordinator.clone();
                            coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                        }
                    }))
                    .child(icon(Icon::Copy, 15.0, copy_icon_ink)),
            );

        let mut main_dock = div()
            .id("cap-main-dock")
            .absolute()
            .left(px(main_x))
            .top(px(main_y))
            .w(px(main_w))
            .h(px(MAIN_DOCK_H))
            .rounded_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation());

        if let Some(glass_img) = main_glass {
            main_dock = main_dock.child(
                div()
                    .absolute()
                    .left(px(-DOCK_GLASS_PAD))
                    .top(px(-DOCK_GLASS_PAD))
                    .w(px(main_w + DOCK_GLASS_PAD * 2.0))
                    .h(px(MAIN_DOCK_H + DOCK_GLASS_PAD * 2.0))
                    .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
            );
        } else {
            main_dock = main_dock
                .bg(main_theme.solid_card_bg)
                .border_1()
                .border_color(main_theme.border)
                .shadow(main_theme.popover_shadow());
        }

        main_dock = main_dock.child(
            div()
                .relative()
                .size_full()
                .px(px(dock_px))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(cluster_gap))
                .child(tool_track)
                .child(action_group),
        );
        out.push(main_dock.into_any_element());

        // Secondary Floating Property Liquid Glass Island
        if snap.annot_mode {
            let active_tool = snap.active_tool;
            let seg_spec: Option<(&'static str, Vec<&'static str>, usize)> = match active_tool {
                AnnotationTool::Rect | AnnotationTool::Ellipse => Some((
                    "shape-fill",
                    vec![
                        t(locale, TextKey::CaptureStyleHollow),
                        t(locale, TextKey::CaptureStyleFilled),
                    ],
                    usize::from(snap.shape_filled),
                )),
                AnnotationTool::Spotlight => Some((
                    "spot-shape",
                    vec![
                        t(locale, TextKey::CaptureToolRect),
                        t(locale, TextKey::CaptureToolEllipse),
                    ],
                    usize::from(snap.spotlight_ellipse),
                )),
                AnnotationTool::Mosaic => Some((
                    "mosaic-mode",
                    vec![
                        t(locale, TextKey::CaptureMosaicRect),
                        t(locale, TextKey::CaptureMosaicBrush),
                        t(locale, TextKey::CaptureMosaicSmart),
                    ],
                    snap.mosaic_mode.index(),
                )),
                AnnotationTool::Blur => Some((
                    "blur-mode",
                    vec![
                        t(locale, TextKey::CaptureMosaicRect),
                        t(locale, TextKey::CaptureMosaicSmart),
                    ],
                    usize::from(snap.blur_smart_mode),
                )),
                AnnotationTool::SolidRedact => Some((
                    "redact-mode",
                    vec![
                        t(locale, TextKey::CaptureMosaicRect),
                        t(locale, TextKey::CaptureMosaicSmart),
                    ],
                    usize::from(snap.redact_smart_mode),
                )),
                AnnotationTool::Magnifier => Some((
                    "mag-zoom",
                    vec!["2×", "3×", "4×"],
                    if snap.magnifier_zoom >= 3.5 {
                        2
                    } else if snap.magnifier_zoom >= 2.5 {
                        1
                    } else {
                        0
                    },
                )),
                _ => None,
            };
            let smart_pill: Option<(String, bool, bool)> = if snap.smart_redact_active {
                if snap.smart_mosaic_loading {
                    Some((
                        t(locale, TextKey::CaptureMosaicDetecting).to_string(),
                        false,
                        false,
                    ))
                } else if snap.smart_mosaic_sensitive_unredacted > 0 {
                    Some((
                        t_args(
                            locale,
                            TextKey::CaptureMosaicRedactSensitive,
                            &[("count", &snap.smart_mosaic_sensitive_unredacted.to_string())],
                        ),
                        true,
                        false,
                    ))
                } else if snap.smart_mosaic_sensitive_total > 0 {
                    Some((
                        t(locale, TextKey::CaptureMosaicAllSensitiveDone).to_string(),
                        false,
                        true,
                    ))
                } else if snap.smart_mosaic_total == 0 {
                    Some((
                        t(locale, TextKey::CaptureMosaicNoText).to_string(),
                        false,
                        false,
                    ))
                } else {
                    None
                }
            } else {
                None
            };
            let smart_pill_w = smart_pill
                .as_ref()
                .map(|(txt, _, _)| {
                    let text_px: f32 = txt
                        .chars()
                        .map(|c| if c.is_ascii() { 6.6 } else { 11.4 })
                        .sum();
                    (text_px + 22.0).clamp(64.0, 176.0).ceil()
                })
                .unwrap_or(0.0);
            let has_colors = active_tool.uses_color()
                || (active_tool == AnnotationTool::Select && snap.has_selected_ann);
            let slider_tool = if snap.pending_text_pos.is_some() {
                Some(AnnotationTool::Text)
            } else if active_tool.uses_stroke() && active_tool != AnnotationTool::Magnifier {
                Some(active_tool)
            } else {
                None
            };

            let base_seg_slot_w = seg_spec
                .as_ref()
                .map(|(_, labels, _)| {
                    let max_lbl_px = labels
                        .iter()
                        .map(|lbl| {
                            lbl.chars()
                                .map(|c| if c.is_ascii() { 6.6 } else { 11.5 })
                                .sum::<f32>()
                        })
                        .fold(0.0f32, f32::max);
                    (max_lbl_px + 18.0).clamp(36.0, 74.0).ceil()
                })
                .unwrap_or(0.0);
            let seg_count = seg_spec.as_ref().map(|(_, l, _)| l.len()).unwrap_or(0);
            let mut seg_slot_w = base_seg_slot_w;
            let mut sw_sz = 16.0f32;
            let mut sw_gap = 5.0f32;
            let mut slider_w = SIZE_SLIDER_W;
            let val_pill_w = 42.0f32;
            let mut prop_px = 10.0f32;
            let mut prop_gap = 10.0f32;
            let edit_ops_w = 88.0f32;

            let calc_prop_w =
                |s_slot: f32, sw_s: f32, sw_g: f32, sl_w: f32, p_px: f32, p_gap: f32| -> f32 {
                    let mut left_w = 0.0f32;
                    let mut left_groups = 0usize;
                    if seg_count > 0 {
                        left_w += s_slot * seg_count as f32 + 4.0;
                        left_groups += 1;
                    }
                    if smart_pill_w > 0.0 {
                        left_w += smart_pill_w;
                        left_groups += 1;
                    }
                    if has_colors {
                        let n = DEFAULT_PALETTE.len() as f32;
                        left_w += n * sw_s + (n - 1.0) * sw_g;
                        left_groups += 1;
                    }
                    if slider_tool.is_some() {
                        left_w += sl_w + 6.0 + val_pill_w;
                        left_groups += 1;
                    }
                    if left_groups > 1 {
                        left_w += (left_groups - 1) as f32 * p_gap;
                    }
                    let between_gap = if left_groups > 0 { p_gap } else { 0.0 };
                    p_px * 2.0 + left_w + between_gap + edit_ops_w + 6.0
                };

            let mut needed_prop_w =
                calc_prop_w(seg_slot_w, sw_sz, sw_gap, slider_w, prop_px, prop_gap);
            if needed_prop_w > max_avail_w {
                slider_w = 74.0;
                sw_sz = 14.0;
                sw_gap = 3.0;
                prop_px = 7.0;
                prop_gap = 6.0;
                if seg_count > 0 {
                    seg_slot_w = (seg_slot_w - 6.0).max(34.0);
                }
                needed_prop_w = calc_prop_w(seg_slot_w, sw_sz, sw_gap, slider_w, prop_px, prop_gap);
            }

            let seg_track_w = if seg_count > 0 {
                seg_slot_w * seg_count as f32 + 4.0
            } else {
                0.0
            };
            let swatches_w = if has_colors {
                let n = DEFAULT_PALETTE.len() as f32;
                n * sw_sz + (n - 1.0) * sw_gap
            } else {
                0.0
            };

            let prop_w = needed_prop_w.clamp(140.0, max_avail_w);
            let prop_x = (main_x + (main_w - prop_w) * 0.5).clamp(
                outer_margin,
                (snap.win_w - prop_w - outer_margin).max(outer_margin),
            );
            let prop_y = if prop_above {
                (main_y - PROP_DOCK_H - 8.0).max(8.0)
            } else {
                (main_y + MAIN_DOCK_H + 8.0).min((snap.win_h - PROP_DOCK_H - 8.0).max(8.0))
            };
            let prop_rect = Rect::new(prop_x, prop_y, prop_w, PROP_DOCK_H);
            combined_dock_rect = union_rect(combined_dock_rect, prop_rect);

            let (prop_glass, prop_dark) = resolve_dock_glass_surface(
                &mut self.prop_dock_glass,
                DockSurfaceRequest {
                    src_rgba: dock_src_rgba,
                    src_w: dock_src_w,
                    src_h: dock_src_h,
                    image_rect: dock_src_rect,
                    scale_x: dock_sx,
                    scale_y: dock_sy,
                    ui_rect: prop_rect,
                    corner_radius: PROP_DOCK_H * 0.5,
                    shadow_pad: DOCK_GLASS_PAD,
                    theme_mode: snap.theme_mode,
                    os_dark: snap.os_dark,
                    glass,
                    scene_rev: snap.refresh_count,
                },
                Some(window),
                cx,
            );

            let prop_theme = if prop_dark {
                ThemeTokens::dark()
            } else {
                ThemeTokens::light()
            };
            let prop_pal = GlassControlPalette::resolve(prop_dark, is_glass);
            let p_ink = prop_pal.ink_primary;
            let p_muted = prop_pal.ink_muted;
            let p_hover = prop_pal.hover_bg;
            let p_disabled = prop_pal.ink_disabled;

            struct SegDragRender {
                hover_idx: usize,
                center_x: f32,
                lens_w: f32,
                lens: Option<Arc<RenderImage>>,
                has_strip: bool,
                hide_rest: bool,
            }
            let seg_drag_render: Option<SegDragRender> = match (&mut self.ui_drag, &seg_spec) {
                (
                    CaptureUiDrag::Segment {
                        control_id,
                        hover_idx,
                        center_x,
                        pill_w,
                        lens,
                        ..
                    },
                    Some((spec_id, _, _)),
                ) if control_id == spec_id => {
                    let lens_w = (*pill_w + 10.0).max(46.0);
                    let has_strip = lens.strip.is_some();
                    let hide_rest = lens.should_hide_resting_pill(is_glass);
                    // D35: `center_magnify: false` keeps exact 1.00× crystal center!
                    let lens_img = lens.resolve_segmented_droplet(
                        LensSpec {
                            track_w: seg_track_w,
                            track_h: 28.0,
                            center_x: 2.0 + *center_x,
                            center_y: 14.0,
                            lens_w,
                            lens_h: SEG_LENS_H,
                            is_dark: prop_dark,
                            accent_rgb: None,
                            settings: glass,
                            center_magnify: false,
                        },
                        Some(window),
                        cx,
                    );
                    Some(SegDragRender {
                        hover_idx: *hover_idx,
                        center_x: *center_x,
                        lens_w,
                        lens: lens_img,
                        has_strip,
                        hide_rest,
                    })
                }
                _ => None,
            };

            let mut prop_left = div().flex().items_center().gap(px(prop_gap));
            let mut cursor_x_in_prop = prop_x + prop_px;

            if let Some((seg_id, labels, active_seg_idx)) = seg_spec {
                let count = labels.len();
                let rects: Vec<(f32, f32)> = (0..count)
                    .map(|i| (i as f32 * seg_slot_w, seg_slot_w))
                    .collect();
                let seg_track_rect = Rect::new(
                    cursor_x_in_prop,
                    prop_y + (PROP_DOCK_H - 28.0) * 0.5,
                    seg_track_w,
                    28.0,
                );
                let seg_track_left = cursor_x_in_prop + 2.0;
                cursor_x_in_prop += seg_track_w + prop_gap;

                let display_idx = seg_drag_render
                    .as_ref()
                    .map(|r| r.hover_idx)
                    .unwrap_or(active_seg_idx);
                let (rx, rw) = rects[display_idx.min(count - 1)];
                let dragging_seg = seg_drag_render.is_some();
                let hide_seg_rest = seg_drag_render.as_ref().is_some_and(|r| r.hide_rest);
                let seg_top_px = (24.0 - SEG_LENS_H) * 0.5;

                let seg_prefix = format!("cap-seg-{seg_id}");
                let mut seg_inner =
                    div()
                        .relative()
                        .h(px(24.0))
                        .flex()
                        .items_center()
                        .child(glass_resting_pill(RestingPillSpec {
                            id_prefix: &seg_prefix,
                            x: rx,
                            width: rw,
                            height: 24.0,
                            top_offset: 0.0,
                            dragging: dragging_seg,
                            hide_when_dragging: hide_seg_rest,
                            palette: &prop_pal,
                        }));

                if let Some(ref sd) = seg_drag_render
                    && !sd.has_strip
                    && let Some(ref lens_arc) = sd.lens
                {
                    seg_inner = seg_inner.child(glass_drag_capsule_layer(DropletLayerSpec {
                        anim_id: SharedString::from(format!("cap-seg-drag-{seg_id}")),
                        center_x: sd.center_x,
                        top: seg_top_px,
                        lens_w: sd.lens_w,
                        lens_h: SEG_LENS_H,
                        lens_img: lens_arc.clone(),
                    }));
                }

                let mut seg_items = div().relative().flex().items_center();
                for (idx, lbl) in labels.into_iter().enumerate() {
                    let is_act = idx == display_idx;
                    let rects_c = rects.clone();
                    seg_items = seg_items.child(
                        div()
                            .id(SharedString::from(format!("cap-seg-opt-{seg_id}-{idx}")))
                            .w(px(seg_slot_w))
                            .h(px(24.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .font_weight(if is_act {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(if is_act { p_ink } else { p_muted })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let (ix, iw) = rects_c[idx];
                                    let lens = v.begin_ui_strip_capture(
                                        seg_track_rect,
                                        CAPTURE_STRIP_PAD,
                                        is_glass,
                                        window,
                                        cx,
                                    );
                                    v.ui_drag = CaptureUiDrag::Segment {
                                        control_id: seg_id,
                                        track_left: seg_track_left,
                                        rects: rects_c.clone(),
                                        start_x: ev.position.x.as_f32(),
                                        initial_idx: idx,
                                        hover_idx: idx,
                                        center_x: ix + iw * 0.5,
                                        pill_w: iw,
                                        moved: false,
                                        lens,
                                    };
                                    cx.notify();
                                }),
                            )
                            .child(lbl),
                    );
                }
                seg_inner = seg_inner.child(seg_items);

                if let Some(sd) = seg_drag_render
                    && sd.has_strip
                    && let Some(lens_arc) = sd.lens
                {
                    seg_inner = seg_inner.child(glass_snell_droplet_layer(DropletLayerSpec {
                        anim_id: SharedString::from(format!("cap-seg-snell-{seg_id}")),
                        center_x: sd.center_x,
                        top: seg_top_px,
                        lens_w: sd.lens_w,
                        lens_h: SEG_LENS_H,
                        lens_img: lens_arc,
                    }));
                }

                let mut seg_track = div()
                    .id(SharedString::from(format!("cap-seg-track-{seg_id}")))
                    .relative()
                    .w(px(seg_track_w))
                    .h(px(28.0))
                    .p(px(2.0))
                    .rounded_full()
                    .bg(prop_pal.track_bg)
                    .flex()
                    .items_center()
                    .child(seg_inner);
                if active_tool == AnnotationTool::Magnifier {
                    seg_track = seg_track.on_scroll(cx.listener(|v, ev, window, cx| {
                        v.handle_tool_wheel(AnnotationTool::Magnifier, ev, window, cx);
                    }));
                }
                prop_left = prop_left.child(seg_track);
            }

            if let Some((pill_txt, is_action, is_done)) = smart_pill {
                cursor_x_in_prop += smart_pill_w + prop_gap;
                if is_action {
                    let act_bg: Hsla = if prop_dark {
                        rgba(0xF59E0B33).into()
                    } else {
                        rgba(0xF59E0B24).into()
                    };
                    let act_hover: Hsla = if prop_dark {
                        rgba(0xF59E0B4D).into()
                    } else {
                        rgba(0xF59E0B38).into()
                    };
                    let act_border: Hsla = if prop_dark {
                        rgba(0xFBBF2488).into()
                    } else {
                        rgba(0xD9770688).into()
                    };
                    let act_ink: Hsla = if prop_dark {
                        rgb(0xFDE68A).into()
                    } else {
                        rgb(0x92400E).into()
                    };
                    prop_left = prop_left.child(
                        div()
                            .id("cap-smart-redact-all")
                            .w(px(smart_pill_w))
                            .h(px(26.0))
                            .px(px(9.0))
                            .rounded_full()
                            .bg(act_bg)
                            .border_1()
                            .border_color(act_border)
                            .hover(move |st| st.bg(act_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(act_ink)
                            .whitespace_nowrap()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.redact_all_sensitive_smart_boxes(window, cx);
                            }))
                            .child(pill_txt),
                    );
                } else {
                    let (badge_bg, badge_ink): (Hsla, Hsla) = if is_done {
                        (
                            if prop_dark {
                                rgba(0x10B9812A).into()
                            } else {
                                rgba(0x10B9811F).into()
                            },
                            if prop_dark {
                                rgb(0x6EE7B7).into()
                            } else {
                                rgb(0x047857).into()
                            },
                        )
                    } else {
                        (prop_pal.track_bg, p_muted)
                    };
                    prop_left = prop_left.child(
                        div()
                            .id("cap-smart-status")
                            .w(px(smart_pill_w))
                            .h(px(26.0))
                            .px(px(9.0))
                            .rounded_full()
                            .bg(badge_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(badge_ink)
                            .whitespace_nowrap()
                            .child(pill_txt),
                    );
                }
            }

            if has_colors {
                cursor_x_in_prop += swatches_w + prop_gap;
                let mut swatches = div().flex().items_center().gap(px(sw_gap));
                for &col in &DEFAULT_PALETTE {
                    let is_sel = col == snap.active_color;
                    swatches = swatches.child(
                        div()
                            .id(("cap-color", col.to_u32_rgb() as usize))
                            .w(px(sw_sz))
                            .h(px(sw_sz))
                            .rounded_full()
                            .bg(rgb(col.to_u32_rgb()))
                            .border_2()
                            .border_color(if is_sel {
                                if prop_dark {
                                    rgb(0xFFFFFF)
                                } else {
                                    rgb(0x0F172A)
                                }
                            } else if prop_dark {
                                rgba(0xFFFFFF38)
                            } else {
                                rgba(0x0F172A24)
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, window, cx| {
                                let typing = v.session.update(cx, |s, cx| {
                                    s.active_color = col;
                                    if s.active_tool == AnnotationTool::Select
                                        && s.pending_text_pos.is_none()
                                    {
                                        s.annotations.set_selected_color(col);
                                    }
                                    cx.notify();
                                    s.pending_text_pos.is_some()
                                });
                                v.coordinator.update(cx, |c, _| c.last_color = col);
                                if typing {
                                    v.sync_inline_text_style(window, cx);
                                    v.text_input.update(cx, |ti, cx| {
                                        ti.focus_handle(cx).focus(window, cx);
                                    });
                                }
                            })),
                    );
                }
                prop_left = prop_left.child(swatches);
            }

            if let Some(st_tool) = slider_tool {
                let (min_v, max_v) = st_tool.size_range();
                let step_v = st_tool.size_step();
                let cur_v = match st_tool {
                    AnnotationTool::Text => snap.active_font_size,
                    AnnotationTool::Magnifier => snap.magnifier_zoom,
                    _ => snap.active_stroke,
                };
                let slider_left_abs = cursor_x_in_prop;
                let slider_track_rect = Rect::new(
                    slider_left_abs,
                    prop_y + (PROP_DOCK_H - 24.0) * 0.5,
                    slider_w,
                    24.0,
                );
                let rest_ratio = ((cur_v - min_v) / (max_v - min_v).max(1.0)).clamp(0.0, 1.0);
                let (dragging_slider, ratio, hide_rest_knob, slider_droplet) =
                    match &mut self.ui_drag {
                        CaptureUiDrag::SizeSlider {
                            tool,
                            current_ratio,
                            lens,
                            ..
                        } if *tool == st_tool => {
                            let pending = is_glass && lens.strip_capture_pending;
                            // D35: `center_magnify: false` keeps exact 1.00× crystal slider droplet!
                            let droplet = lens.resolve_slider_droplet(
                                *current_ratio,
                                LensSpec {
                                    track_w: slider_w,
                                    track_h: 24.0,
                                    center_x: 0.0,
                                    center_y: 12.0,
                                    lens_w: SLIDER_LENS_W,
                                    lens_h: SLIDER_LENS_H,
                                    is_dark: prop_dark,
                                    accent_rgb: None,
                                    settings: glass,
                                    center_magnify: false,
                                },
                                Some(window),
                                cx,
                            );
                            (true, *current_ratio, pending, droplet)
                        }
                        _ => (false, rest_ratio, false, None),
                    };

                let slider_group = div()
                    .id("cap-size-slider-wrap")
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_scroll(cx.listener(move |v, ev, window, cx| {
                        v.handle_tool_wheel(st_tool, ev, window, cx);
                    }))
                    .child(
                        div()
                            .id("cap-size-slider")
                            .w(px(slider_w))
                            .h(px(24.0))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let r = ((ev.position.x.as_f32() - slider_left_abs)
                                        / slider_w.max(1.0))
                                    .clamp(0.0, 1.0);
                                    let raw = min_v + r * (max_v - min_v);
                                    let snapped = (min_v
                                        + ((raw - min_v) / step_v).round() * step_v)
                                        .clamp(min_v, max_v);
                                    let lens = v.begin_ui_strip_capture(
                                        slider_track_rect,
                                        SLIDER_STRIP_PAD,
                                        is_glass,
                                        window,
                                        cx,
                                    );
                                    v.ui_drag = CaptureUiDrag::SizeSlider {
                                        tool: st_tool,
                                        track_left: slider_left_abs,
                                        track_width: slider_w,
                                        min_val: min_v,
                                        max_val: max_v,
                                        step: step_v,
                                        current_ratio: r,
                                        lens,
                                    };
                                    let sync_text = v.session.update(cx, |s, cx| {
                                        s.set_tool_size(st_tool, snapped);
                                        cx.notify();
                                        st_tool == AnnotationTool::Text
                                            && s.pending_text_pos.is_some()
                                    });
                                    if !matches!(
                                        st_tool,
                                        AnnotationTool::Text | AnnotationTool::Magnifier
                                    ) {
                                        v.coordinator
                                            .update(cx, |c, _| c.last_stroke_width = snapped);
                                    }
                                    if sync_text {
                                        v.sync_inline_text_style(window, cx);
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(glass_slider_visual(SliderVisualSpec {
                                id_prefix: "cap-size-sl",
                                track_w: slider_w,
                                track_h: 24.0,
                                bar_h: SLIDER_BAR_H,
                                knob_w: SLIDER_KNOB_W,
                                knob_h: SLIDER_KNOB_H,
                                lens_w: SLIDER_LENS_W,
                                lens_h: SLIDER_LENS_H,
                                ratio,
                                dragging: dragging_slider,
                                hide_rest_knob,
                                droplet_img: slider_droplet,
                                palette: &prop_pal,
                            })),
                    )
                    .child(
                        div()
                            .w(px(val_pill_w))
                            .h(px(22.0))
                            .rounded_full()
                            .bg(prop_pal.track_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p_ink)
                            .child(st_tool.format_size(cur_v)),
                    );
                prop_left = prop_left.child(slider_group);
            }

            let p_action_btn = |id: &'static str,
                                ic: Icon,
                                tint: Hsla,
                                tip: TextKey,
                                shortcut: &'static str,
                                enabled: bool| {
                div()
                    .id(id)
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(enabled, |el| {
                        el.cursor_pointer().hover(move |st| st.bg(p_hover))
                    })
                    .tooltip(move |_w, cx| {
                        simple_tooltip_with_shortcut(t(locale, tip), shortcut, prop_theme, cx)
                    })
                    .child(icon(ic, 14.0, tint))
            };
            let del_tint: Hsla = if snap.has_selected_ann {
                if prop_dark {
                    rgb(0xFCA5A5).into()
                } else {
                    rgb(0xDC2626).into()
                }
            } else {
                p_disabled
            };
            let edit_ops = div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    p_action_btn(
                        "cap-undo",
                        Icon::Undo,
                        if snap.can_undo { p_ink } else { p_disabled },
                        TextKey::CaptureActionUndo,
                        undo_sc,
                        snap.can_undo,
                    )
                    .when(snap.can_undo, |el| {
                        el.on_click(cx.listener(|v, _, _, cx| {
                            v.session.update(cx, |s, cx| {
                                s.annotations.undo();
                                cx.notify();
                            });
                        }))
                    }),
                )
                .child(
                    p_action_btn(
                        "cap-redo",
                        Icon::Redo,
                        if snap.can_redo { p_ink } else { p_disabled },
                        TextKey::CaptureActionRedo,
                        redo_sc,
                        snap.can_redo,
                    )
                    .when(snap.can_redo, |el| {
                        el.on_click(cx.listener(|v, _, _, cx| {
                            v.session.update(cx, |s, cx| {
                                s.annotations.redo();
                                cx.notify();
                            });
                        }))
                    }),
                )
                .child(
                    p_action_btn(
                        "cap-del",
                        Icon::Trash,
                        del_tint,
                        TextKey::CaptureActionDelete,
                        del_sc,
                        snap.has_selected_ann,
                    )
                    .when(snap.has_selected_ann, |el| {
                        el.on_click(cx.listener(|v, _, _, cx| {
                            v.session.update(cx, |s, cx| {
                                s.annotations.delete_selected();
                                cx.notify();
                            });
                        }))
                    }),
                );

            let mut prop_dock = div()
                .id("cap-prop-dock")
                .absolute()
                .left(px(prop_x))
                .top(px(prop_y))
                .w(px(prop_w))
                .h(px(PROP_DOCK_H))
                .rounded_full()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation());

            if let Some(glass_img) = prop_glass {
                prop_dock = prop_dock.child(
                    div()
                        .absolute()
                        .left(px(-DOCK_GLASS_PAD))
                        .top(px(-DOCK_GLASS_PAD))
                        .w(px(prop_w + DOCK_GLASS_PAD * 2.0))
                        .h(px(PROP_DOCK_H + DOCK_GLASS_PAD * 2.0))
                        .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
                );
            } else {
                prop_dock = prop_dock
                    .bg(prop_theme.solid_card_bg)
                    .border_1()
                    .border_color(prop_theme.border)
                    .shadow(prop_theme.popover_shadow());
            }

            prop_dock = prop_dock.child(
                div()
                    .relative()
                    .size_full()
                    .px(px(prop_px))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(prop_gap))
                    .child(prop_left)
                    .child(edit_ops),
            );
            out.push(prop_dock.into_any_element());
        }

        // Floating Liquid Glass Dropdown anchored directly to the open tool group slot
        if let Some(open_group) = snap.open_tool_dropdown
            && open_group.has_dropdown()
        {
            let sub_tools = open_group.tools();
            let menu_w = 178.0f32;
            let menu_h = (sub_tools.len() as f32) * 34.0 + 10.0;
            let slot_offset = tool_rects[open_group.index()].0;
            let menu_x = (track_left_abs + slot_offset).clamp(
                outer_margin,
                (snap.win_w - menu_w - outer_margin).max(outer_margin),
            );
            let anchor_bottom = main_y + MAIN_DOCK_H + 6.0;
            let anchor_top = main_y - menu_h - 6.0;
            let menu_y = if !prop_above && anchor_bottom + menu_h <= snap.win_h - 6.0 {
                anchor_bottom
            } else if anchor_top >= 6.0 {
                anchor_top
            } else {
                anchor_bottom.min((snap.win_h - menu_h - 6.0).max(6.0))
            };

            let (dd_glass, dd_dark) = resolve_dock_glass_surface(
                &mut self.dropdown_glass,
                DockSurfaceRequest {
                    src_rgba: dock_src_rgba,
                    src_w: dock_src_w,
                    src_h: dock_src_h,
                    image_rect: dock_src_rect,
                    scale_x: dock_sx,
                    scale_y: dock_sy,
                    ui_rect: Rect::new(menu_x, menu_y, menu_w, menu_h),
                    corner_radius: 14.0,
                    shadow_pad: DOCK_GLASS_PAD,
                    theme_mode: snap.theme_mode,
                    os_dark: snap.os_dark,
                    glass,
                    scene_rev: snap.refresh_count,
                },
                Some(window),
                cx,
            );
            let dd_theme = if dd_dark {
                ThemeTokens::dark()
            } else {
                ThemeTokens::light()
            };
            let dd_pal = GlassControlPalette::resolve(dd_dark, is_glass);
            let dd_ink = dd_pal.ink_primary;
            let dd_muted = dd_pal.ink_muted;
            let dd_sel_bg = dd_pal.active_btn_bg;
            let dd_hover_bg = dd_pal.hover_bg;

            let mut dropdown = div()
                .id("cap-tool-dropdown")
                .absolute()
                .left(px(menu_x))
                .top(px(menu_y))
                .w(px(menu_w))
                .h(px(menu_h))
                .rounded(px(14.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation());

            if let Some(glass_img) = dd_glass {
                dropdown = dropdown.child(
                    div()
                        .absolute()
                        .left(px(-DOCK_GLASS_PAD))
                        .top(px(-DOCK_GLASS_PAD))
                        .w(px(menu_w + DOCK_GLASS_PAD * 2.0))
                        .h(px(menu_h + DOCK_GLASS_PAD * 2.0))
                        .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
                );
            } else {
                dropdown = dropdown
                    .bg(dd_theme.solid_card_bg)
                    .border_1()
                    .border_color(dd_theme.border)
                    .shadow(dd_theme.popover_shadow());
            }

            let mut dd_list = div()
                .relative()
                .size_full()
                .p(px(5.0))
                .rounded(px(14.0))
                .when(is_glass, |el| {
                    el.border_1().border_color(if dd_dark {
                        rgba(0xFFFFFF2E)
                    } else {
                        rgba(0x0F172A1E)
                    })
                })
                .flex()
                .flex_col()
                .gap(px(2.0));

            for &sub_tool in sub_tools {
                let is_selected = snap.annot_mode && snap.active_tool == sub_tool;
                let sub_ic = tool_icon(sub_tool);
                let sub_lbl = t(locale, tool_label_key(sub_tool));
                let size_txt = sub_tool
                    .uses_stroke()
                    .then(|| sub_tool.format_size(snap.tool_sizes.get(sub_tool)));
                dd_list = dd_list.child(
                    div()
                        .id(("cap-dd-item", sub_tool as u8 as usize))
                        .h(px(32.0))
                        .px(px(9.0))
                        .rounded(px(9.0))
                        .bg(if is_selected {
                            dd_sel_bg
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(move |st| st.bg(if is_selected { dd_sel_bg } else { dd_hover_bg }))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_scroll(cx.listener(move |v, ev, window, cx| {
                            v.handle_tool_wheel(sub_tool, ev, window, cx);
                        }))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.select_tool(sub_tool, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(icon(sub_ic, 14.0, dd_ink))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(if is_selected {
                                            gpui::FontWeight::SEMIBOLD
                                        } else {
                                            gpui::FontWeight::NORMAL
                                        })
                                        .text_color(dd_ink)
                                        .child(sub_lbl),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .when_some(size_txt, |el, stxt| {
                                    el.child(
                                        div().text_size(px(10.0)).text_color(dd_muted).child(stxt),
                                    )
                                })
                                .when(is_selected, |el| el.child(icon(Icon::Check, 12.5, dd_ink))),
                        ),
                );
            }

            let reduce = prefers_reduced_motion();
            let dd_spring = spring_for_motion(SPRING_POPOVER_ENTER, reduce);
            let slide_amp = if reduce { 0.0 } else { 6.0 };
            let dropdown = dropdown.child(dd_list).with_spring(
                SharedString::from(format!("cap-dd-open-{}", open_group.index())),
                SpringAnimation::new(dd_spring).to(1.0).from(0.0),
                move |el, p| {
                    let dy = (1.0 - p) * if prop_above { slide_amp } else { -slide_amp };
                    el.top(px(menu_y + dy)).opacity((p * 1.6).clamp(0.0, 1.0))
                },
            );
            out.push(dropdown.into_any_element());
        }

        (combined_dock_rect, out)
    }
}
