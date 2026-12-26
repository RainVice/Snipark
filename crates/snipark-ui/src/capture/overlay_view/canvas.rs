use std::time::Instant;

use gpui::{
    Bounds, Context, CursorStyle, DispatchPhase, Hsla, MouseButton, MouseMoveEvent, MouseUpEvent,
    ObjectFit, PathBuilder, Render, Window, canvas, div, img, point, prelude::*, px, rgb, rgba,
};
use snipark_capture::{AnnotationHandle, AnnotationKind};
use snipark_domain::{GlassEngine, Rect, ThemeMode};
use snipark_i18n::{TextKey, t};

use super::CaptureOverlayView;
use super::docks::OverlayDockSnapshot;
use super::session::{CaptureUiDrag, EDITOR_GLASS_PAD, HANDLE_VISUAL_SIZE};
use crate::capture::shared_annotation::{
    AnnotationPaintSpec, AnnotationViewport, counter_text_color_for_fill, paint_annotation_items,
    tool_label_key,
};
use crate::shared::glass_controls::GlassControlPalette;
use crate::shared::icons::{Icon, icon};
use crate::shared::text_input::adaptive_inline_text_backdrop;
use crate::shared::theme::ThemeTokens;
use crate::shared::translation::{
    InlineTranslationActions, InlineTranslationState, render_inline_translation_card,
};
use crate::shared::ui_kit::{
    SolidButtonTone, attach_window_drag, simple_tooltip_with_shortcut, solid_button, subtle_button,
};

struct RoundedCornerScrimSpec {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    radius: f32,
    tl: bool,
    tr: bool,
    br: bool,
    bl: bool,
    scrim: Hsla,
}

fn paint_rounded_corner_scrims(window: &mut Window, spec: RoundedCornerScrimSpec) {
    let RoundedCornerScrimSpec {
        left: l,
        top: t,
        right: r,
        bottom: b,
        radius: rad,
        tl,
        tr,
        br,
        bl,
        scrim,
    } = spec;
    if rad <= 0.5 || r - l < 2.0 || b - t < 2.0 {
        return;
    }
    let rad = rad.min((r - l) * 0.5).min((b - t) * 0.5);
    let steps = 10usize;
    let corners = [
        (
            tl,
            l,
            t,
            l + rad,
            t + rad,
            std::f32::consts::FRAC_PI_2 * 3.0,
            std::f32::consts::PI,
        ),
        (
            tr,
            r,
            t,
            r - rad,
            t + rad,
            0.0,
            -std::f32::consts::FRAC_PI_2,
        ),
        (br, r, b, r - rad, b - rad, std::f32::consts::FRAC_PI_2, 0.0),
        (
            bl,
            l,
            b,
            l + rad,
            b - rad,
            std::f32::consts::PI,
            std::f32::consts::FRAC_PI_2,
        ),
    ];
    for (enabled, cx_corner, cy_corner, arc_cx, arc_cy, a0, a1) in corners {
        if !enabled {
            continue;
        }
        let mut pb = PathBuilder::fill();
        pb.move_to(point(px(cx_corner), px(cy_corner)));
        for i in 0..=steps {
            let frac = i as f32 / steps as f32;
            let ang = a0 + (a1 - a0) * frac;
            pb.line_to(point(
                px(arc_cx + rad * ang.cos()),
                px(arc_cy + rad * ang.sin()),
            ));
        }
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, scrim);
        }
    }
}

impl Render for CaptureOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (win_w, win_h) = self.effective_window_size(window);
        let img_rect = self.active_image_rect(window);
        let (sx, sy) = self.scale_xy_for(img_rect);
        let inv_sx = 1.0 / sx.max(0.01);
        let inv_sy = 1.0 / sy.max(0.01);
        let disp_phys = self.display_physical_bounds;
        let disp_idx = self.display_index;
        let os_dark = ThemeTokens::is_dark_mode(ThemeMode::System, window.appearance());

        let s = self.session.read(cx);
        let theme_mode = s.theme_mode;
        let theme = ThemeTokens::resolve(theme_mode, window.appearance());
        let glass = s.glass.clamped();
        let locale = s.locale;
        let is_dragging = s.is_dragging();
        let annot_mode = s.annot_mode;
        let active_tool = s.active_tool;
        let active_color = s.active_color;
        let active_stroke = s.active_stroke;
        let active_font_size = s.active_font_size;
        let tool_sizes = s.tool_sizes.clone();
        let shape_filled = s.shape_filled;
        let spotlight_ellipse = s.spotlight_ellipse;
        let mosaic_brush_mode = s.mosaic_brush_mode;
        let magnifier_zoom = s.magnifier_zoom;
        let group_last_tool = s.group_last_tool;
        let open_tool_dropdown = s.open_tool_dropdown;
        let corner_radius = s.corner_radius;
        let shadow_enabled = s.shadow_enabled;
        let shadow_blur = s.shadow_blur;
        let aspect_locked = s.selection.aspect_locked;
        let refresh_holding = s.refresh_holding;
        let refresh_count = s.refresh_count;
        let can_undo = s.annotations.can_undo();
        let can_redo = s.annotations.can_redo();
        let has_selected_ann = s.annotations.selected_id.is_some();
        let show_magnifier = s.settings.show_magnifier;
        let active_display_idx = s.active_display_idx;
        let cursor_phys = s.cursor_phys;
        let magnifier_patch = s.magnifier_patch.clone();
        let magnifier_hex = s.magnifier_hex.clone();
        let magnifier_rgb = s.magnifier_rgb.clone();
        let sel_phys_opt = s.selection.rect;
        let hover_phys_opt = if sel_phys_opt.is_none() {
            s.selection.hover_snap
        } else {
            None
        };
        let hud_owner = sel_phys_opt.map(|r| s.hud_owner_display_index(r));
        let side_owner = sel_phys_opt.map(|r| s.side_owner_display_index(r));
        let tb_owner = sel_phys_opt.map(|r| s.toolbar_owner_display_index(r));
        let ann_items = s.annotations.items.clone();
        let draft_clone = s.draft_item.clone();
        let selected_ann_id = s.annotations.selected_id;
        let selected_ann_handles = s.annotations.selected_handles();
        let hovered_ann_id = s.hovered_ann_id;
        let now = Instant::now();
        let wheel_hud = s.wheel_hud.clone().filter(|t| now < t.expires_at);
        let status_toast = s.status_toast.clone().filter(|t| now < t.expires_at);
        let editing_text_id = s.editing_text_id;
        let pending_text_pos = if s.pending_text_display_idx == Some(disp_idx) {
            s.pending_text_pos
        } else {
            None
        };
        let ocr_loading = s.ocr_loading;
        let ocr_copied_flash = s.ocr_copied_flash;
        let is_tb_owner = tb_owner.unwrap_or(0) == disp_idx;
        let ocr_result_clone = if is_tb_owner {
            s.ocr_result.clone()
        } else {
            None
        };
        let ocr_error_clone = if is_tb_owner {
            s.ocr_error.clone()
        } else {
            None
        };
        let show_ocr_card =
            is_tb_owner && (ocr_loading || ocr_result_clone.is_some() || ocr_error_clone.is_some());
        let translation_state = s.translation_state.clone();
        let src_entry_ref = s.source_entry_ref.clone();
        let _ = s;

        let src_pixels = self.display_image.clone();
        let view_weak_drag = cx.entity().downgrade();
        let phys_to_ui_x = |vx: f32| img_rect.left() + (vx - disp_phys.x as f32) * inv_sx;
        let phys_to_ui_y = |vy: f32| img_rect.top() + (vy - disp_phys.y as f32) * inv_sy;

        let mut editor_shell_dark = theme.is_dark;
        let mut root = div()
            .id("capture-overlay-root")
            .relative()
            .size_full()
            .bg(if self.editor_only {
                gpui::transparent_black()
            } else {
                rgb(0x0B0F17).into()
            })
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .cursor(self.hover_cursor)
            .on_scroll(cx.listener(Self::handle_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_key_down(cx.listener(Self::handle_key_down));

        // 0. Standalone scrolling-screenshot / image editor Liquid Glass studio frame
        if self.editor_only {
            let card_w = (win_w - EDITOR_GLASS_PAD * 2.0).max(200.0);
            let card_h = (win_h - EDITOR_GLASS_PAD * 2.0).max(200.0);
            let (shell_glass, is_ed_dark) = self.resolve_editor_shell_glass(
                (card_w, card_h),
                theme_mode,
                os_dark,
                glass,
                window,
                cx,
            );
            editor_shell_dark = is_ed_dark;
            let mut shell = div()
                .absolute()
                .left(px(EDITOR_GLASS_PAD))
                .top(px(EDITOR_GLASS_PAD))
                .w(px(card_w))
                .h(px(card_h))
                .rounded(px(18.0));
            if let Some(glass_img) = shell_glass {
                shell = shell.child(
                    div()
                        .absolute()
                        .left(px(-EDITOR_GLASS_PAD))
                        .top(px(-EDITOR_GLASS_PAD))
                        .w(px(card_w + EDITOR_GLASS_PAD * 2.0))
                        .h(px(card_h + EDITOR_GLASS_PAD * 2.0))
                        .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
                );
            } else {
                let st = if is_ed_dark {
                    ThemeTokens::dark()
                } else {
                    ThemeTokens::light()
                };
                shell = shell
                    .bg(st.solid_card_bg)
                    .border_1()
                    .border_color(st.border)
                    .shadow(st.popover_shadow());
            }
            root = root.child(shell);
        }

        // 1. Frozen screenshot: 1:1 `.inset_0().size_full()` in capture mode (ZERO pixel shift!)
        if let Some(bg) = self.bg_image.clone() {
            if self.editor_only {
                let frame_border = if editor_shell_dark {
                    rgba(0xFFFFFF2E)
                } else {
                    rgba(0x0F172A1E)
                };
                let frame_shadow = if editor_shell_dark {
                    ThemeTokens::dark().popover_shadow()
                } else {
                    ThemeTokens::light().popover_shadow()
                };
                root = root.child(
                    div()
                        .absolute()
                        .left(px(img_rect.left()))
                        .top(px(img_rect.top()))
                        .w(px(img_rect.size.width))
                        .h(px(img_rect.size.height))
                        .rounded(px(8.0))
                        .overflow_hidden()
                        .border_1()
                        .border_color(frame_border)
                        .shadow(frame_shadow)
                        .child(img(bg).size_full().object_fit(ObjectFit::Fill)),
                );
            } else {
                root = root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .size_full()
                        .child(img(bg).size_full().object_fit(ObjectFit::Fill)),
                );
            }
        }

        // 2. Dark dim scrim outside the active cross-monitor selection
        let scrim = rgba(0x0000007A);
        let active_phys = sel_phys_opt.or(hover_phys_opt);
        let visible_sel_ui = active_phys.and_then(|full_phys| {
            full_phys.intersection(disp_phys).map(|vis_phys| {
                let l = phys_to_ui_x(vis_phys.x as f32).clamp(0.0, win_w);
                let t_y = phys_to_ui_y(vis_phys.y as f32).clamp(0.0, win_h);
                let ri = phys_to_ui_x(vis_phys.right() as f32).clamp(l, win_w);
                let b = phys_to_ui_y(vis_phys.bottom() as f32).clamp(t_y, win_h);
                (full_phys, vis_phys, l, t_y, ri, b)
            })
        });
        if !self.editor_only {
            if let Some((full_phys, vis_phys, l, t_y, ri, b)) = visible_sel_ui {
                root = root
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .w(px(win_w))
                            .h(px(t_y))
                            .bg(scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(b))
                            .w(px(win_w))
                            .h(px((win_h - b).max(0.0)))
                            .bg(scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(t_y))
                            .w(px(l))
                            .h(px((b - t_y).max(0.0)))
                            .bg(scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(ri))
                            .top(px(t_y))
                            .w(px((win_w - ri).max(0.0)))
                            .h(px((b - t_y).max(0.0)))
                            .bg(scrim),
                    );
                if sel_phys_opt.is_some() && corner_radius > 0 {
                    let tl = vis_phys.x == full_phys.x && vis_phys.y == full_phys.y;
                    let tr = vis_phys.right() == full_phys.right() && vis_phys.y == full_phys.y;
                    let br = vis_phys.right() == full_phys.right()
                        && vis_phys.bottom() == full_phys.bottom();
                    let bl = vis_phys.x == full_phys.x && vis_phys.bottom() == full_phys.bottom();
                    let rad_ui = corner_radius as f32;
                    let scrim_hsla: Hsla = scrim.into();
                    root = root.child(
                        canvas(
                            |_, _, _| (),
                            move |_, _, window, _| {
                                paint_rounded_corner_scrims(
                                    window,
                                    RoundedCornerScrimSpec {
                                        left: l,
                                        top: t_y,
                                        right: ri,
                                        bottom: b,
                                        radius: rad_ui,
                                        tl,
                                        tr,
                                        br,
                                        bl,
                                        scrim: scrim_hsla,
                                    },
                                );
                            },
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    );
                }
            } else {
                root = root.child(div().absolute().inset_0().size_full().bg(scrim));
            }
        }

        // 3. Vector annotation canvas layer + global capture-phase drag forwarding
        let canvas_ox = img_rect.left() - disp_phys.x as f32 * inv_sx;
        let canvas_oy = img_rect.top() - disp_phys.y as f32 * inv_sy;
        let src_ox = disp_phys.x as f32;
        let src_oy = disp_phys.y as f32;
        let spotlight_clip = if self.editor_only {
            (
                img_rect.left(),
                img_rect.top(),
                img_rect.right(),
                img_rect.bottom(),
            )
        } else if let Some(vis_phys) = sel_phys_opt.and_then(|s| s.intersection(disp_phys)) {
            let l = phys_to_ui_x(vis_phys.x as f32).clamp(0.0, win_w);
            let t_y = phys_to_ui_y(vis_phys.y as f32).clamp(0.0, win_h);
            let ri = phys_to_ui_x(vis_phys.right() as f32).clamp(l, win_w);
            let b = phys_to_ui_y(vis_phys.bottom() as f32).clamp(t_y, win_h);
            (l, t_y, ri, b)
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        let text_items = ann_items.clone();
        root = root.child(
            canvas(
                |_, _, _| (),
                move |_bounds, _, window, _| {
                    paint_annotation_items(
                        window,
                        AnnotationPaintSpec {
                            items: &ann_items,
                            draft: draft_clone.as_ref(),
                            selected_id: selected_ann_id,
                            hovered_id: hovered_ann_id,
                            viewport: AnnotationViewport {
                                origin_x: canvas_ox,
                                origin_y: canvas_oy,
                                scale_x: inv_sx,
                                scale_y: inv_sy,
                                source_origin_x: src_ox,
                                source_origin_y: src_oy,
                                clip_bounds: Some(spotlight_clip),
                            },
                            source_image: Some(src_pixels.as_ref()),
                        },
                    );
                    let weak_move = view_weak_drag.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let handled = weak_move
                                .update(cx, |v, cx| {
                                    if !matches!(v.ui_drag, CaptureUiDrag::None) {
                                        v.handle_ui_drag_move(ev, window, cx);
                                        true
                                    } else if v.session.read(cx).is_dragging() {
                                        v.handle_mouse_move(ev, window, cx);
                                        true
                                    } else {
                                        false
                                    }
                                })
                                .unwrap_or(false);
                            if handled {
                                cx.stop_propagation();
                            }
                        }
                    });
                    let weak_up = view_weak_drag.clone();
                    window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                            let handled = weak_up
                                .update(cx, |v, cx| {
                                    if v.has_active_ui_interaction(cx) {
                                        v.handle_ui_drag_up(window, cx);
                                        true
                                    } else if v.session.read(cx).is_dragging() {
                                        v.handle_mouse_up(ev, window, cx);
                                        true
                                    } else {
                                        false
                                    }
                                })
                                .unwrap_or(false);
                            if handled {
                                cx.stop_propagation();
                            }
                        }
                    });
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        );

        // 3b. Committed text & counter labels crisply rendered via GPUI text elements
        for item in &text_items {
            if editing_text_id == Some(item.id) {
                continue;
            }
            match &item.kind {
                AnnotationKind::Text {
                    x,
                    y,
                    text,
                    font_size,
                } => {
                    let ux = phys_to_ui_x(*x);
                    let uy = phys_to_ui_y(*y);
                    if ux > -400.0 && ux < win_w + 100.0 && uy > -100.0 && uy < win_h + 100.0 {
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(ux))
                                .top(px(uy))
                                .text_size(px((*font_size * inv_sx).max(12.0)))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(item.color.to_u32_rgb()))
                                .child(text.clone()),
                        );
                    }
                }
                AnnotationKind::Counter {
                    x,
                    y,
                    number,
                    radius,
                } => {
                    let r = (*radius * inv_sx).max(10.0);
                    let ux = phys_to_ui_x(*x);
                    let uy = phys_to_ui_y(*y);
                    if ux > -r * 2.0
                        && ux < win_w + r * 2.0
                        && uy > -r * 2.0
                        && uy < win_h + r * 2.0
                    {
                        let ink = counter_text_color_for_fill(item.color);
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(ux - r))
                                .top(px(uy - r))
                                .w(px(r * 2.0))
                                .h(px(r * 2.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px((r * 1.1).max(10.0)))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(ink)
                                .child(number.to_string()),
                        );
                    }
                }
                _ => {}
            }
        }

        // 4. Selection border, hollow exterior shadow, 8 always-visible resize handles, Dimensions HUD
        if !self.editor_only
            && let Some((full_phys, vis_phys, l, t_y, ri, b)) = visible_sel_ui
        {
            let border_color = if sel_phys_opt.is_some() {
                rgb(0x3B82F6)
            } else {
                rgb(0x60A5FA)
            };
            let live_r = if sel_phys_opt.is_some() {
                (corner_radius as f32)
                    .min((ri - l) * 0.5)
                    .min((b - t_y) * 0.5)
            } else {
                0.0
            };

            if sel_phys_opt.is_some() && shadow_enabled {
                let sel_w_ui = (ri - l).max(1.0);
                let sel_h_ui = (b - t_y).max(1.0);
                if let Some((sh_img, pad_x, pad_top, pad_bottom)) = self
                    .resolve_selection_exterior_shadow(
                        sel_w_ui,
                        sel_h_ui,
                        live_r,
                        shadow_blur as f32,
                        window,
                        cx,
                    )
                {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(l - pad_x))
                            .top(px(t_y - pad_top))
                            .w(px(sel_w_ui + pad_x * 2.0))
                            .h(px(sel_h_ui + pad_top + pad_bottom))
                            .child(img(sh_img).size_full().object_fit(ObjectFit::Fill)),
                    );
                }
            }

            let mut border_div = div()
                .absolute()
                .left(px(l))
                .top(px(t_y))
                .w(px((ri - l).max(1.0)))
                .h(px((b - t_y).max(1.0)))
                .when(live_r > 0.5, |el| el.rounded(px(live_r)))
                .border_color(border_color);
            if vis_phys.x == full_phys.x {
                border_div = border_div.border_l_2();
            }
            if vis_phys.right() == full_phys.right() {
                border_div = border_div.border_r_2();
            }
            if vis_phys.y == full_phys.y {
                border_div = border_div.border_t_2();
            }
            if vis_phys.bottom() == full_phys.bottom() {
                border_div = border_div.border_b_2();
            }
            root = root.child(border_div);

            if sel_phys_opt.is_some() {
                let fl = full_phys.x;
                let ft = full_phys.y;
                let fr = full_phys.right();
                let fb = full_phys.bottom();
                let fmx = fl + (full_phys.width as i32) / 2;
                let fmy = ft + (full_phys.height as i32) / 2;
                for (hx_p, hy_p) in [
                    (fl, ft),
                    (fmx, ft),
                    (fr, ft),
                    (fl, fmy),
                    (fr, fmy),
                    (fl, fb),
                    (fmx, fb),
                    (fr, fb),
                ] {
                    let on_this_disp = hx_p >= disp_phys.x
                        && hx_p <= disp_phys.right()
                        && hy_p >= disp_phys.y
                        && hy_p <= disp_phys.bottom();
                    if on_this_disp {
                        let hx = phys_to_ui_x(hx_p as f32).clamp(0.0, win_w);
                        let hy = phys_to_ui_y(hy_p as f32).clamp(0.0, win_h);
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(hx - HANDLE_VISUAL_SIZE * 0.5))
                                .top(px(hy - HANDLE_VISUAL_SIZE * 0.5))
                                .w(px(HANDLE_VISUAL_SIZE))
                                .h(px(HANDLE_VISUAL_SIZE))
                                .rounded(px(2.5))
                                .bg(rgb(0xFFFFFF))
                                .border_1()
                                .border_color(rgb(0x1D4ED8))
                                .shadow(ThemeTokens::dark().control_lift_shadow()),
                        );
                    }
                }
            }

            if sel_phys_opt.is_some() && hud_owner == Some(disp_idx) {
                let hud_y = if t_y >= 30.0 { t_y - 28.0 } else { t_y + 6.0 };
                let mut hud_row = div()
                    .absolute()
                    .left(px(l.min((win_w - 220.0).max(0.0))))
                    .top(px(hud_y))
                    .px(px(9.0))
                    .py(px(3.5))
                    .rounded(px(8.0))
                    .bg(rgba(0x0F172AE0))
                    .border_1()
                    .border_color(rgba(0xFFFFFF20))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .text_color(rgb(0xF8FAFC))
                    .child(format!("{} × {} px", full_phys.width, full_phys.height));
                if corner_radius > 0 {
                    hud_row = hud_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(rgba(0x38BDF82A))
                            .text_size(px(10.0))
                            .text_color(rgb(0x7DD3FC))
                            .child(format!("R{corner_radius}")),
                    );
                }
                if aspect_locked {
                    hud_row = hud_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(rgba(0x60A5FA2E))
                            .text_size(px(10.0))
                            .text_color(rgb(0x93C5FD))
                            .child(t(locale, TextKey::CaptureSideAspectLocked)),
                    );
                }
                if shadow_enabled {
                    hud_row = hud_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(rgba(0xA855F72E))
                            .text_size(px(10.0))
                            .text_color(rgb(0xD8B4FE))
                            .child(format!(
                                "{} {shadow_blur}",
                                t(locale, TextKey::CaptureSideShadowShort)
                            )),
                    );
                }
                root = root.child(hud_row);
            }
        }

        // 4a. Selected annotation corner / endpoint resize handles
        for (handle, hx_p, hy_p) in &selected_ann_handles {
            let hx = phys_to_ui_x(*hx_p);
            let hy = phys_to_ui_y(*hy_p);
            if hx >= -12.0 && hx <= win_w + 12.0 && hy >= -12.0 && hy <= win_h + 12.0 {
                let h_cur = match handle {
                    AnnotationHandle::NorthWest | AnnotationHandle::SouthEast => {
                        CursorStyle::ResizeUpLeftDownRight
                    }
                    AnnotationHandle::NorthEast | AnnotationHandle::SouthWest => {
                        CursorStyle::ResizeUpRightDownLeft
                    }
                    AnnotationHandle::Start | AnnotationHandle::End => CursorStyle::PointingHand,
                };
                root = root.child(
                    div()
                        .absolute()
                        .left(px(hx - 5.0))
                        .top(px(hy - 5.0))
                        .w(px(10.0))
                        .h(px(10.0))
                        .rounded_full()
                        .bg(rgb(0x06B6D4))
                        .border_2()
                        .border_color(rgb(0xFFFFFF))
                        .shadow(ThemeTokens::dark().control_lift_shadow())
                        .cursor(h_cur),
                );
            }
        }

        // 4a-bis. Standalone Liquid Glass studio draggable 38px header bar (`editor_only`)
        if self.editor_only {
            let card_w = (win_w - EDITOR_GLASS_PAD * 2.0).max(200.0);
            let ed_theme = if editor_shell_dark {
                ThemeTokens::dark()
            } else {
                ThemeTokens::light()
            };
            let ed_pal =
                GlassControlPalette::resolve(editor_shell_dark, glass.engine != GlassEngine::Solid);
            let ed_hover = ed_pal.hover_bg;
            let ed_close_tint: Hsla = if editor_shell_dark {
                rgb(0xFCA5A5).into()
            } else {
                rgb(0xDC2626).into()
            };
            let dims_text = format!(
                "{} × {} px",
                self.display_image.width, self.display_image.height
            );
            let header = attach_window_drag(
                div()
                    .id("cap-editor-header")
                    .absolute()
                    .left(px(EDITOR_GLASS_PAD))
                    .top(px(EDITOR_GLASS_PAD))
                    .w(px(card_w))
                    .h(px(38.0))
                    .px(px(14.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .occlude(),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .px(px(9.0))
                            .py(px(3.0))
                            .rounded_full()
                            .bg(ed_pal.track_bg)
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(ed_pal.ink_primary)
                            .child(dims_text),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(ed_pal.ink_muted)
                            .child(t(locale, tool_label_key(active_tool))),
                    ),
            )
            .child(
                div()
                    .id("cap-editor-close")
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded_full()
                    .hover(move |st| st.bg(ed_hover))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|v, _, _, cx| {
                        let coord = v.coordinator.clone();
                        coord.update(cx, |c, cx| c.close_all_overlays(cx));
                    }))
                    .tooltip(move |_w, cx| {
                        simple_tooltip_with_shortcut(
                            t(locale, TextKey::CaptureActionCancel),
                            "Esc",
                            ed_theme,
                            cx,
                        )
                    })
                    .child(icon(Icon::Close, 13.5, ed_close_tint)),
            );
            root = root.child(header);
        }

        // 4b. Direct-on-canvas transparent inline text editor with adaptive legibility halo
        if let Some((tx, ty)) = pending_text_pos {
            let live_font_sz = (active_font_size * inv_sx).clamp(12.0, 84.0);
            let live_text = self.text_input.read(cx).text().to_string();
            let est_chars_w: f32 = live_text
                .chars()
                .map(|c| if c.is_ascii() { 0.65 } else { 1.08 })
                .sum::<f32>()
                * live_font_sz;
            let raw_left = (phys_to_ui_x(tx) - 6.0).clamp(4.0, (win_w - 140.0).max(4.0));
            let max_box_w = (win_w - raw_left - 8.0).max(120.0);
            let box_w = (est_chars_w + 48.0).clamp(140.0, max_box_w);
            let box_h = (live_font_sz * 1.4 + 8.0).max(28.0);
            let raw_top = (phys_to_ui_y(ty) - 4.0).clamp(4.0, (win_h - box_h - 4.0).max(4.0));
            let text_hsla: Hsla = rgb(active_color.to_u32_rgb()).into();
            let (halo_bg, halo_border) = adaptive_inline_text_backdrop(text_hsla);

            root = root.child(
                div()
                    .absolute()
                    .left(px(raw_left))
                    .top(px(raw_top))
                    .w(px(box_w))
                    .h(px(box_h))
                    .px(px(5.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(halo_bg)
                    .border_1()
                    .border_dashed()
                    .border_color(halo_border)
                    .flex()
                    .items_center()
                    .occlude()
                    .on_scroll(cx.listener(Self::handle_scroll))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(self.text_input.clone()),
            );
        }

        // 4c. Zero-GPU-churn pixel magnifier + color picker loupe (148px wide, #CBD5E1 hint contrast)
        if show_magnifier && !annot_mode && !self.editor_only && active_display_idx == disp_idx {
            let loupe_w = 148.0f32;
            let cur_x = phys_to_ui_x(cursor_phys.0 as f32).clamp(0.0, win_w);
            let cur_y = phys_to_ui_y(cursor_phys.1 as f32).clamp(0.0, win_h);
            let loupe_x = if cur_x + loupe_w + 26.0 > win_w {
                cur_x - loupe_w - 20.0
            } else {
                cur_x + 18.0
            };
            let loupe_y = if cur_y + 190.0 > win_h {
                cur_y - 186.0
            } else {
                cur_y + 20.0
            };
            let mut loupe = div()
                .absolute()
                .left(px(loupe_x.max(4.0)))
                .top(px(loupe_y.max(4.0)))
                .w(px(loupe_w))
                .rounded(px(8.0))
                .overflow_hidden()
                .bg(rgba(0x111827EE))
                .border_1()
                .border_color(rgba(0xFFFFFF2E))
                .flex()
                .flex_col();
            if let Some(patch) = magnifier_patch {
                loupe = loupe.child(
                    div().relative().w(px(loupe_w)).h(px(120.0)).child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let side = patch.width.min(patch.height).max(1);
                                let cell_w = bounds.size.width.as_f32() / side as f32;
                                let cell_h = bounds.size.height.as_f32() / side as f32;
                                let ox = bounds.origin.x.as_f32();
                                let oy = bounds.origin.y.as_f32();
                                for py in 0..side {
                                    for px_i in 0..side {
                                        let idx = (py as usize * patch.width as usize
                                            + px_i as usize)
                                            * 4;
                                        if idx + 3 < patch.rgba.len() {
                                            let col_u32 = ((patch.rgba[idx] as u32) << 16)
                                                | ((patch.rgba[idx + 1] as u32) << 8)
                                                | (patch.rgba[idx + 2] as u32);
                                            let cb = Bounds::new(
                                                point(
                                                    px(ox + px_i as f32 * cell_w),
                                                    px(oy + py as f32 * cell_h),
                                                ),
                                                gpui::size(px(cell_w + 0.5), px(cell_h + 0.5)),
                                            );
                                            window.paint_quad(gpui::fill(cb, rgb(col_u32)));
                                        }
                                    }
                                }
                                let mid = (side / 2) as f32;
                                let center_b = Bounds::new(
                                    point(px(ox + mid * cell_w), px(oy + mid * cell_h)),
                                    gpui::size(px(cell_w), px(cell_h)),
                                );
                                window.paint_quad(gpui::quad(
                                    center_b,
                                    px(0.0),
                                    gpui::transparent_black(),
                                    gpui::Edges::all(px(1.5)),
                                    rgb(0x38BDF8),
                                    gpui::BorderStyle::Solid,
                                ));
                            },
                        )
                        .size_full(),
                    ),
                );
            }
            loupe = loupe.child(
                div()
                    .px(px(8.0))
                    .py(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.5))
                    .child(
                        div()
                            .font_family("monospace")
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0xF9FAFB))
                            .child(magnifier_hex),
                    )
                    .child(
                        div()
                            .font_family("monospace")
                            .text_size(px(10.0))
                            .text_color(rgb(0xCBD5E1))
                            .child(format!("RGB({magnifier_rgb})")),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(rgb(0xCBD5E1))
                            .child(t(locale, TextKey::CaptureMagnifierHint)),
                    ),
            );
            root = root.child(loupe);
        }

        // 5 & 6. Liquid Glass Main Dock, Secondary Property Island, Tool Dropdown & Side Pill
        let dock_snap = OverlayDockSnapshot {
            win_w,
            win_h,
            img_rect,
            sx,
            sy,
            inv_sx,
            inv_sy,
            disp_phys,
            os_dark,
            editor_shell_dark,
            theme_mode,
            glass,
            locale,
            annot_mode,
            active_tool,
            active_color,
            active_stroke,
            active_font_size,
            tool_sizes,
            shape_filled,
            spotlight_ellipse,
            mosaic_brush_mode,
            magnifier_zoom,
            group_last_tool,
            open_tool_dropdown,
            corner_radius,
            shadow_enabled,
            aspect_locked,
            refresh_holding,
            refresh_count,
            can_undo,
            can_redo,
            has_selected_ann,
            pending_text_pos,
            ocr_loading,
            src_entry_ref,
        };

        let mut dock_avoid_rect: Option<Rect> = None;
        let mut dock_elements = Vec::new();
        if !is_dragging
            && let Some(sel_phys) = sel_phys_opt
            && sel_phys.width >= 24
            && sel_phys.height >= 24
            && tb_owner == Some(disp_idx)
        {
            let (rect, elems) = self.render_main_and_prop_docks(&dock_snap, sel_phys, window, cx);
            dock_avoid_rect = Some(rect);
            dock_elements = elems;
        }

        if !is_dragging
            && !self.editor_only
            && let Some(sel_phys) = sel_phys_opt
            && sel_phys.width >= 24
            && sel_phys.height >= 24
            && side_owner == Some(disp_idx)
        {
            let side_el = self.render_side_pill(&dock_snap, sel_phys, dock_avoid_rect, window, cx);
            root = root.child(side_el);
        }

        for el in dock_elements {
            root = root.child(el);
        }

        // 6e. Cursor-adjacent Wheel HUD Pill
        if let Some(toast) = wheel_hud
            && active_display_idx == disp_idx
        {
            let cur_x = phys_to_ui_x(cursor_phys.0 as f32).clamp(0.0, win_w);
            let cur_y = phys_to_ui_y(cursor_phys.1 as f32).clamp(0.0, win_h);
            let hud_x = if cur_x + 150.0 > win_w {
                (cur_x - 144.0).max(8.0)
            } else {
                (cur_x + 16.0).min((win_w - 134.0).max(8.0))
            };
            let hud_y = if cur_y >= 40.0 {
                cur_y - 34.0
            } else {
                (cur_y + 18.0).min((win_h - 32.0).max(8.0))
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(hud_x))
                    .top(px(hud_y))
                    .px(px(10.0))
                    .py(px(4.5))
                    .rounded_full()
                    .bg(rgba(0x0F172AE8))
                    .border_1()
                    .border_color(rgba(0xFFFFFF24))
                    .shadow(ThemeTokens::dark().popover_shadow())
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when_some(toast.swatch, |el, sw| {
                        el.child(
                            div()
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded_full()
                                .bg(rgb(sw.to_u32_rgb())),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgba(0xE2E8F0CC))
                            .child(toast.label),
                    )
                    .when(!toast.value.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(0xF8FAFC))
                                .child(toast.value),
                        )
                    }),
            );
        }

        // 6f. Inline top-center status toast pill (capture/save/OCR feedback visible right on canvas!)
        if let Some(st) = status_toast
            && active_display_idx == disp_idx
        {
            let dot_color = if st.is_error {
                rgb(0xF87171)
            } else {
                rgb(0x34D399)
            };
            let border_color = if st.is_error {
                rgba(0xF8717155)
            } else {
                rgba(0xFFFFFF2A)
            };
            root = root.child(
                div()
                    .absolute()
                    .top(px(if self.editor_only {
                        EDITOR_GLASS_PAD + 46.0
                    } else {
                        18.0
                    }))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded_full()
                            .bg(rgba(0x0F172AE8))
                            .border_1()
                            .border_color(border_color)
                            .shadow(ThemeTokens::dark().popover_shadow())
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(div().size(px(7.0)).rounded_full().bg(dot_color))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(0xF8FAFC))
                                    .child(st.message),
                            ),
                    ),
            );
        }

        // 7. Inline OCR & Translation result panel (Loading / Empty / Error + Retry / Result)
        //    Automatically shifts to top-right when bottom-right would overlap `main_dock`!
        if show_ocr_card {
            let ocr_text = ocr_result_clone
                .as_ref()
                .filter(|r| !r.is_empty())
                .map(|r| r.full_text.clone());
            let has_text = ocr_text.is_some();
            let text_for_copy = ocr_text.clone().unwrap_or_default();
            let text_for_trans = ocr_text.clone().unwrap_or_default();
            let text_for_retry = ocr_text.clone().unwrap_or_default();
            let text_for_consent = ocr_text.clone().unwrap_or_default();
            let coord_copy = self.coordinator.clone();
            let coord_consent = self.coordinator.clone();
            let coord_settings = self.coordinator.clone();
            let view_retry = cx.entity().downgrade();
            let view_consent = cx.entity().downgrade();
            let view_ocr_copy = cx.entity().downgrade();
            let view_ocr_trans = cx.entity().downgrade();
            let view_ocr_retry = cx.entity().downgrade();
            let dark_surface = theme.is_dark;

            let card_w = 380.0f32.min((win_w - 36.0).max(240.0));
            let est_card_h = 240.0f32;
            let bottom_right_rect = Rect::new(
                (win_w - 18.0 - card_w).max(18.0),
                (win_h - 18.0 - est_card_h).max(18.0),
                card_w,
                est_card_h,
            );
            let place_top = dock_avoid_rect.is_some_and(|dr| {
                dr.left() < bottom_right_rect.right()
                    && dr.right() > bottom_right_rect.left()
                    && dr.top() < bottom_right_rect.bottom()
                    && dr.bottom() > bottom_right_rect.top()
            });

            let mut panel = div()
                .id("cap-ocr-panel")
                .absolute()
                .right(px(18.0))
                .when(place_top, |el| el.top(px(18.0)))
                .when(!place_top, |el| el.bottom(px(18.0)))
                .w(px(card_w))
                .max_h(px(420.0))
                .rounded(px(12.0))
                .bg(theme.solid_card_bg)
                .border_1()
                .border_color(theme.border)
                .shadow(theme.popover_shadow())
                .p(px(12.0))
                .flex()
                .flex_col()
                .min_w_0()
                .gap(px(8.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .child(t(locale, TextKey::CaptureActionOcr)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .when(has_text && !ocr_loading, |el| {
                                    el.child(solid_button(
                                        "ocr-copy-all",
                                        t(
                                            locale,
                                            if ocr_copied_flash {
                                                TextKey::CaptureOcrCopied
                                            } else {
                                                TextKey::CaptureActionCopy
                                            },
                                        ),
                                        SolidButtonTone::Primary,
                                        true,
                                        Some(if ocr_copied_flash {
                                            Icon::Check
                                        } else {
                                            Icon::Copy
                                        }),
                                        theme,
                                        move |_w, cx| {
                                            let txt = text_for_copy.clone();
                                            let _ = view_ocr_copy.update(cx, |v, cx| {
                                                v.session.update(cx, |s, cx| {
                                                    s.ocr_copied_flash = true;
                                                    cx.notify();
                                                });
                                                v.coordinator.update(cx, |c, cx| {
                                                    c.copy_raw_text(
                                                        txt,
                                                        TextKey::ToastOcrCopied,
                                                        cx,
                                                    );
                                                });
                                            });
                                        },
                                    ))
                                    .child(subtle_button(
                                        "ocr-trans",
                                        t(locale, TextKey::CaptureActionTranslate),
                                        true,
                                        Some(Icon::Languages),
                                        Some(theme.border),
                                        theme,
                                        move |_w, cx| {
                                            let txt = text_for_trans.clone();
                                            let _ = view_ocr_trans.update(cx, |v, cx| {
                                                v.start_inline_translation(txt, cx);
                                            });
                                        },
                                    ))
                                })
                                .child(
                                    div()
                                        .id("ocr-dismiss")
                                        .w(px(24.0))
                                        .h(px(24.0))
                                        .rounded(px(6.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.row_hover_bg))
                                        .tooltip(move |_w, cx| {
                                            simple_tooltip_with_shortcut(
                                                t(locale, TextKey::CaptureActionCancel),
                                                "Esc",
                                                theme,
                                                cx,
                                            )
                                        })
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.session.update(cx, |s, cx| {
                                                s.ocr_result = None;
                                                s.ocr_error = None;
                                                s.ocr_loading = false;
                                                s.ocr_copied_flash = false;
                                                s.translation_state = InlineTranslationState::Idle;
                                                cx.notify();
                                            });
                                        }))
                                        .child(icon(Icon::Close, 12.5, theme.text_secondary)),
                                ),
                        ),
                );

            if ocr_loading {
                panel = panel.child(
                    div()
                        .py(px(18.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(icon(Icon::ScanText, 15.0, theme.accent))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .child(t(locale, TextKey::CaptureOcrLoading)),
                        ),
                );
            } else if let Some(err_msg) = ocr_error_clone {
                panel = panel.child(
                    div()
                        .py(px(10.0))
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .line_height(px(17.0))
                                .text_color(theme.danger)
                                .child(err_msg),
                        )
                        .child(subtle_button(
                            "ocr-retry-btn",
                            t(locale, TextKey::CaptureOcrRetry),
                            true,
                            Some(Icon::Refresh),
                            Some(theme.border),
                            theme,
                            move |_w, cx| {
                                let _ = view_ocr_retry.update(cx, |v, cx| v.trigger_ocr(false, cx));
                            },
                        )),
                );
            } else if let Some(full_text) = ocr_text {
                panel = panel.child(
                    div()
                        .id("ocr-body-scroll")
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .max_h(px(170.0))
                        .overflow_y_scroll()
                        .text_size(px(12.5))
                        .line_height(px(18.0))
                        .text_color(theme.text_primary)
                        .child(div().w_full().child(full_text)),
                );
            } else {
                panel = panel.child(
                    div()
                        .py(px(14.0))
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
                        .child(t(locale, TextKey::PinOcrEmpty)),
                );
            }

            if has_text
                && let Some(card) = render_inline_translation_card(
                    &translation_state,
                    locale,
                    dark_surface,
                    "ov-tr",
                    InlineTranslationActions {
                        on_copy: Box::new(move |txt, cx| {
                            coord_copy.update(cx, |c, cx| {
                                c.copy_raw_text(txt, TextKey::ToastTranslationCopied, cx);
                            });
                        }),
                        on_retry: Box::new(move |cx| {
                            let txt = text_for_retry.clone();
                            let _ =
                                view_retry.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                        }),
                        on_accept_consent: Box::new(move |cx| {
                            coord_consent.update(cx, |c, cx| c.accept_translation_consent(cx));
                            let txt = text_for_consent.clone();
                            let _ = view_consent
                                .update(cx, |v, cx| v.start_inline_translation(txt, cx));
                        }),
                        on_open_settings: Box::new(move |cx| {
                            coord_settings
                                .update(cx, |c, cx| c.open_settings_from_capture(true, cx));
                        }),
                    },
                )
            {
                panel = panel.child(card);
            }
            root = root.child(panel);
        }

        root
    }
}
