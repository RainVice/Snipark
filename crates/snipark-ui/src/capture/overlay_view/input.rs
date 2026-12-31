use gpui::{
    Context, CursorStyle, Focusable, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ScrollEvent, Window,
};
use snipark_capture::{
    AnnotationHandle, AnnotationItem, AnnotationKind, AnnotationTool, AnnotationToolGroup,
    MosaicMode, ResizeHandle, build_smart_mosaic_boxes, hit_test_smart_box, hit_test_window_stack,
};
use snipark_domain::Rect;
use snipark_i18n::{TextKey, t};

use super::CaptureOverlayView;
use super::session::{CaptureUiDrag, HANDLE_HIT_RADIUS_LOGICAL, OverlayDrag};
use crate::capture::shared_annotation::tool_label_key;
use crate::shared::config_store::DismissPanel;
use crate::shared::liquid_glass::compute_segment_drag_geometry;

impl CaptureOverlayView {
    pub(super) fn handle_scroll(
        &mut self,
        ev: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = self.wheel_acc.feed_delta(ev.delta);
        if step == 0 {
            return;
        }
        let virt = self.event_to_virt_phys(ev.position, window, cx, false);
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);

        let (sync_text_style, persist_stroke, hud_info) = self.session.update(cx, |s, cx| {
            let locale = s.locale;
            // 1. Live font-size resize while typing or editing text directly on canvas
            if s.pending_text_pos.is_some() {
                if let Some(next) = s.adjust_tool_size(AnnotationTool::Text, step) {
                    cx.notify();
                    return (
                        true,
                        None,
                        Some((
                            t(locale, TextKey::CaptureToolText).to_string(),
                            AnnotationTool::Text.format_size(next),
                            Some(s.active_color),
                        )),
                    );
                }
                return (false, None, None);
            }

            // 2. Hover directly over ANY drawn annotation on canvas -> adjust THAT element live
            if !s.annotations.is_empty()
                && let Some(hit_id) =
                    s.annotations
                        .hit_test_topmost(virt.0 as f32, virt.1 as f32, 8.0 * sx)
            {
                s.hovered_ann_id = Some(hit_id);
                if s.last_wheel_checkpoint_id != Some(hit_id) {
                    s.annotations.checkpoint();
                    s.last_wheel_checkpoint_id = Some(hit_id);
                }
                if let Some(adj) = s.annotations.adjust_item_size(hit_id, step, sx) {
                    let lbl_key = if adj.is_zoom {
                        TextKey::CaptureWheelZoomLabel
                    } else {
                        TextKey::CaptureWheelSizeLabel
                    };
                    cx.notify();
                    return (
                        false,
                        None,
                        Some((
                            t(locale, lbl_key).to_string(),
                            adj.label_value,
                            Some(adj.color),
                        )),
                    );
                }
                return (false, None, None);
            }

            // 3. In annotation mode over empty canvas -> adjust active tool's remembered size
            if s.annot_mode && s.active_tool.uses_stroke() {
                let tool = s.active_tool;
                if let Some(next) = s.adjust_tool_size(tool, step) {
                    if let Some(draft) = s.draft_item.as_mut()
                        && !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier)
                    {
                        draft.stroke_width = next * sx.max(1.0);
                    }
                    let persist =
                        if !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier) {
                            Some(next)
                        } else {
                            None
                        };
                    let swatch = tool.uses_color().then_some(s.active_color);
                    cx.notify();
                    return (
                        false,
                        persist,
                        Some((
                            t(locale, tool_label_key(tool)).to_string(),
                            tool.format_size(next),
                            swatch,
                        )),
                    );
                }
                return (false, None, None);
            }

            // 4. Before selection is created: cycle hovered window-snap hierarchy depth
            if !s.editor_only && s.cycle_hover_snap_level(step as isize) {
                cx.notify();
            }
            (false, None, None)
        });

        if sync_text_style {
            self.sync_inline_text_style(window, cx);
        }
        if let Some(w) = persist_stroke {
            self.coordinator.update(cx, |c, _| c.last_stroke_width = w);
        }
        if let Some((label, value, swatch)) = hud_info {
            self.show_wheel_hud(label, value, swatch, cx);
        }
    }

    pub(super) fn handle_tool_wheel(
        &mut self,
        tool: AnnotationTool,
        ev: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let step = self.wheel_acc.feed_delta(ev.delta);
        if step == 0 || !tool.uses_stroke() {
            return;
        }
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);
        let (sync_text, persist_stroke, hud_info) = self.session.update(cx, |s, cx| {
            let locale = s.locale;
            let Some(next) = s.adjust_tool_size(tool, step) else {
                return (false, None, None);
            };
            if s.active_tool == tool
                && let Some(draft) = s.draft_item.as_mut()
                && !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier)
            {
                draft.stroke_width = next * sx.max(1.0);
            }
            let sync_text = tool == AnnotationTool::Text && s.pending_text_pos.is_some();
            let persist = if s.active_tool == tool
                && !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier)
            {
                Some(next)
            } else {
                None
            };
            let swatch = tool.uses_color().then_some(s.active_color);
            cx.notify();
            (
                sync_text,
                persist,
                Some((
                    t(locale, tool_label_key(tool)).to_string(),
                    tool.format_size(next),
                    swatch,
                )),
            )
        });
        if sync_text {
            self.sync_inline_text_style(window, cx);
        }
        if let Some(w) = persist_stroke {
            self.coordinator.update(cx, |c, _| c.last_stroke_width = w);
        }
        if let Some((label, value, swatch)) = hud_info {
            self.show_wheel_hud(label, value, swatch, cx);
        }
    }

    pub(super) fn handle_corner_radius_wheel(
        &mut self,
        ev: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let step = self.wheel_acc.feed_delta(ev.delta);
        if step == 0 {
            return;
        }
        let hud = self.session.update(cx, |s, cx| {
            let next = s.adjust_corner_radius(step)?;
            cx.notify();
            Some((
                t(s.locale, TextKey::CaptureWheelRadiusLabel).to_string(),
                format!("{next}px"),
            ))
        });
        if let Some((label, value)) = hud {
            self.show_wheel_hud(label, value, None, cx);
        }
    }

    pub(super) fn handle_shadow_wheel(
        &mut self,
        ev: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let step = self.wheel_acc.feed_delta(ev.delta);
        if step == 0 {
            return;
        }
        let hud = self.session.update(cx, |s, cx| {
            let next = s.adjust_shadow_blur(step)?;
            cx.notify();
            Some((
                t(s.locale, TextKey::CaptureWheelShadowLabel).to_string(),
                format!("{next}px"),
            ))
        });
        if let Some((label, value)) = hud {
            self.show_wheel_hud(label, value, None, cx);
        }
    }

    pub(super) fn handle_ui_drag_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !ev.dragging() {
            self.handle_ui_drag_up(window, cx);
            return;
        }
        let px_x = ev.position.x.as_f32();
        let mut slider_update: Option<(AnnotationTool, f32)> = None;
        let mut changed = false;

        match &mut self.ui_drag {
            CaptureUiDrag::None => return,
            CaptureUiDrag::ToolTrack {
                track_left,
                rects,
                start_x,
                initial_idx,
                hover_idx,
                center_x,
                pill_w,
                moved,
                ..
            } => {
                if (px_x - *start_x).abs() > 2.5 {
                    *moved = true;
                }
                let rel_x = px_x - *track_left;
                let (best, next_cx, next_w) =
                    compute_segment_drag_geometry(rects, rel_x, *moved, *initial_idx, *pill_w);
                if best != *hover_idx
                    || (next_cx - *center_x).abs() > 0.3
                    || (next_w - *pill_w).abs() > 0.3
                {
                    *hover_idx = best;
                    *center_x = next_cx;
                    *pill_w = next_w;
                    changed = true;
                }
            }
            CaptureUiDrag::Segment {
                track_left,
                rects,
                start_x,
                initial_idx,
                hover_idx,
                center_x,
                pill_w,
                moved,
                ..
            } => {
                if (px_x - *start_x).abs() > 2.5 {
                    *moved = true;
                }
                let rel_x = px_x - *track_left;
                let (best, next_cx, next_w) =
                    compute_segment_drag_geometry(rects, rel_x, *moved, *initial_idx, *pill_w);
                if best != *hover_idx
                    || (next_cx - *center_x).abs() > 0.3
                    || (next_w - *pill_w).abs() > 0.3
                {
                    *hover_idx = best;
                    *center_x = next_cx;
                    *pill_w = next_w;
                    changed = true;
                }
            }
            CaptureUiDrag::SizeSlider {
                tool,
                track_left,
                track_width,
                min_val,
                max_val,
                step,
                current_ratio,
                ..
            } => {
                let ratio = ((px_x - *track_left) / (*track_width).max(1.0)).clamp(0.0, 1.0);
                if (ratio - *current_ratio).abs() > 0.002 {
                    *current_ratio = ratio;
                    let raw = *min_val + ratio * (*max_val - *min_val);
                    let snapped = ((*min_val) + ((raw - *min_val) / (*step)).round() * (*step))
                        .clamp(*min_val, *max_val);
                    slider_update = Some((*tool, snapped));
                    changed = true;
                }
            }
        }

        if let Some((tool, val)) = slider_update {
            let sync_text = self.session.update(cx, |s, cx| {
                s.set_tool_size(tool, val);
                cx.notify();
                tool == AnnotationTool::Text && s.pending_text_pos.is_some()
            });
            if !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier) {
                self.coordinator
                    .update(cx, |c, _| c.last_stroke_width = val);
            }
            if sync_text {
                self.sync_inline_text_style(window, cx);
            }
        }
        if changed {
            cx.notify();
        }
    }

    pub(super) fn handle_ui_drag_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_refresh_hold(cx);
        let mut taken = std::mem::replace(&mut self.ui_drag, CaptureUiDrag::None);
        if let Some(lens) = taken.lens_state_mut() {
            lens.release(Some(window), cx);
        }
        match taken {
            CaptureUiDrag::None => {}
            CaptureUiDrag::ToolTrack {
                initial_idx,
                hover_idx,
                moved,
                clicked_caret,
                ..
            } => {
                let target_idx = if moved { hover_idx } else { initial_idx };
                if let Some(&group) = AnnotationToolGroup::ALL.get(target_idx) {
                    if moved {
                        let tool = self.session.read(cx).group_last_tool[group.index()];
                        self.select_tool(tool, cx);
                    } else {
                        self.click_tool_group(group, clicked_caret, cx);
                    }
                }
                cx.notify();
            }
            CaptureUiDrag::Segment {
                control_id,
                initial_idx,
                hover_idx,
                moved,
                ..
            } => {
                let idx = if moved { hover_idx } else { initial_idx };
                let trigger_smart_mosaic = self.session.update(cx, |s, cx| {
                    let mut start_smart = false;
                    match control_id {
                        "shape-fill" => s.shape_filled = idx == 1,
                        "spot-shape" => s.spotlight_ellipse = idx == 1,
                        "mosaic-mode" => {
                            s.mosaic_mode = MosaicMode::from_index(idx);
                            if !s.is_smart_redact_active() {
                                s.hovered_smart_box = None;
                            } else {
                                start_smart = true;
                            }
                        }
                        "blur-mode" => {
                            s.blur_smart_mode = idx == 1;
                            if !s.is_smart_redact_active() {
                                s.hovered_smart_box = None;
                            } else {
                                start_smart = true;
                            }
                        }
                        "redact-mode" => {
                            s.redact_smart_mode = idx == 1;
                            if !s.is_smart_redact_active() {
                                s.hovered_smart_box = None;
                            } else {
                                start_smart = true;
                            }
                        }
                        "mag-zoom" => {
                            let z = match idx {
                                1 => 3.0,
                                2 => 4.0,
                                _ => 2.0,
                            };
                            s.set_tool_size(AnnotationTool::Magnifier, z);
                        }
                        _ => {}
                    }
                    cx.notify();
                    start_smart
                });
                if trigger_smart_mosaic {
                    self.ensure_smart_mosaic_detected(cx);
                }
                cx.notify();
            }
            CaptureUiDrag::SizeSlider {
                tool,
                min_val,
                max_val,
                step,
                current_ratio,
                ..
            } => {
                let raw = min_val + current_ratio * (max_val - min_val);
                let snapped =
                    (min_val + ((raw - min_val) / step).round() * step).clamp(min_val, max_val);
                let sync_text = self.session.update(cx, |s, cx| {
                    s.set_tool_size(tool, snapped);
                    cx.notify();
                    tool == AnnotationTool::Text && s.pending_text_pos.is_some()
                });
                if !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier) {
                    self.coordinator
                        .update(cx, |c, _| c.last_stroke_width = snapped);
                }
                if sync_text {
                    self.sync_inline_text_style(window, cx);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn handle_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_pending_close_actions();
        self.focus_handle.focus(window, cx);
        let virt = self.event_to_virt_phys(ev.position, window, cx, !self.editor_only);
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);

        if ev.button == MouseButton::Right {
            if self.session.read(cx).pending_text_pos.is_some() {
                let existing = self.text_input.read(cx).text().to_string();
                self.commit_text_annotation(existing, window, cx);
                return;
            }
            let should_close_overlay = self.session.update(cx, |s, cx| {
                if s.open_tool_dropdown.take().is_some() {
                    cx.notify();
                    return false;
                }
                if !s.polyline_points.is_empty() {
                    s.commit_polyline(sx);
                    cx.notify();
                    return false;
                }
                if s.annotations.selected_id.is_some() {
                    s.annotations.selected_id = None;
                    cx.notify();
                    return false;
                }
                if s.annot_mode && !s.editor_only {
                    s.annot_mode = false;
                    cx.notify();
                    return false;
                }
                if s.selection.rect.is_some() && !s.editor_only {
                    if s.annotations.is_empty() {
                        s.selection.rect = None;
                        s.invalidate_smart_mosaic();
                        s.selection.hover_snap =
                            s.hover_snap_stack.get(s.hover_snap_level).copied();
                        cx.notify();
                    }
                    return false;
                }
                !s.editor_only && s.selection.rect.is_none()
            });
            if should_close_overlay {
                cx.stop_propagation();
                self.pending_right_click_close = true;
            }
            return;
        }

        if ev.button != MouseButton::Left {
            return;
        }

        if ev.click_count >= 2 {
            let handled_poly = self.session.update(cx, |s, cx| {
                if s.annot_mode
                    && s.active_tool == AnnotationTool::Polyline
                    && !s.polyline_points.is_empty()
                {
                    s.commit_polyline(sx);
                    cx.notify();
                    true
                } else {
                    false
                }
            });
            if handled_poly {
                return;
            }

            let disp_idx = self.display_index;
            let reedit_text: Option<String> = self.session.update(cx, |s, cx| {
                if s.annot_mode
                    && matches!(s.active_tool, AnnotationTool::Select | AnnotationTool::Text)
                    && let Some((id, tx, ty, existing, col, fs)) =
                        s.annotations
                            .text_item_at(virt.0 as f32, virt.1 as f32, 8.0 * sx)
                {
                    s.editing_text_id = Some(id);
                    s.pending_text_pos = Some((tx, ty));
                    s.pending_text_display_idx = Some(disp_idx);
                    s.active_color = col;
                    s.active_font_size = fs;
                    s.annotations.selected_id = Some(id);
                    s.drag = OverlayDrag::None;
                    cx.notify();
                    Some(existing)
                } else {
                    None
                }
            });
            if let Some(existing) = reedit_text {
                self.sync_inline_text_style(window, cx);
                self.text_input.update(cx, |ti, cx| {
                    ti.set_text(existing, cx);
                    ti.focus_handle(cx).focus(window, cx);
                });
                cx.notify();
                return;
            }

            let can_double_click_copy = {
                let s = self.session.read(cx);
                !s.annot_mode
                    && s.selection
                        .rect
                        .is_some_and(|sel| !sel.is_empty() && sel.contains_point(virt.0, virt.1))
            };
            if can_double_click_copy {
                cx.stop_propagation();
                self.pending_double_click_copy = true;
                self.pending_double_click_origin =
                    Some((ev.position.x.as_f32(), ev.position.y.as_f32()));
                return;
            }
        }

        let closed_dropdown = self.session.update(cx, |s, cx| {
            if s.open_tool_dropdown.take().is_some() {
                cx.notify();
                true
            } else {
                false
            }
        });
        if closed_dropdown {
            return;
        }

        let pending_text = self.session.read(cx).pending_text_pos.is_some();
        if pending_text {
            let existing = self.text_input.read(cx).text().to_string();
            self.commit_text_annotation(existing, window, cx);
            if self.session.read(cx).active_tool == AnnotationTool::Text {
                return;
            }
        }

        let display_idx = self.display_index;
        let open_text_initial: Option<String> = self.session.update(cx, |s, cx| {
            s.cursor_phys = virt;
            s.active_display_idx = display_idx;
            let rad_px = (HANDLE_HIT_RADIUS_LOGICAL * sx.max(1.0)).round() as i32;

            if s.annot_mode {
                let px_x = virt.0 as f32;
                let px_y = virt.1 as f32;

                if let Some(ann_handle) =
                    s.annotations
                        .hit_test_selected_handle(px_x, px_y, 10.0 * sx.max(1.0))
                {
                    s.annotations.checkpoint();
                    s.drag = OverlayDrag::ResizingAnnotation { handle: ann_handle };
                    cx.notify();
                    return None;
                }

                if !s.editor_only
                    && s.selection
                        .begin_resize_handle_only(virt, rad_px)
                        .is_resize_edge_or_corner()
                {
                    s.drag = OverlayDrag::Selection;
                    cx.notify();
                    return None;
                }

                match s.active_tool {
                    AnnotationTool::Select => {
                        if s.annotations.select_at(px_x, px_y, 8.0 * sx).is_some() {
                            s.annotations.checkpoint();
                            s.drag = OverlayDrag::MovingAnnotation {
                                last_px: (px_x, px_y),
                            };
                        } else if !s.editor_only
                            && s.selection.hit_test_handle(virt, rad_px) == ResizeHandle::Move
                        {
                            s.selection.begin_new_or_adjust(virt, rad_px);
                            s.drag = OverlayDrag::Selection;
                        }
                        cx.notify();
                        None
                    }
                    AnnotationTool::Eraser => {
                        let mut need_cp = true;
                        let tol = ((6.0 + s.active_stroke * 1.8) * sx).clamp(8.0, 64.0);
                        s.annotations.erase_at(px_x, px_y, tol, &mut need_cp);
                        s.drag = OverlayDrag::Erasing {
                            checkpoint_needed: need_cp,
                        };
                        cx.notify();
                        None
                    }
                    AnnotationTool::Polyline => {
                        s.polyline_points.push((px_x, px_y));
                        let mut preview_pts = s.polyline_points.clone();
                        preview_pts.push((px_x, px_y));
                        s.draft_item = Some(AnnotationItem {
                            id: s.annotations.allocate_id(),
                            color: s.active_color,
                            stroke_width: s.active_stroke * sx.max(1.0),
                            kind: AnnotationKind::Polyline {
                                points: preview_pts,
                            },
                        });
                        cx.notify();
                        None
                    }
                    AnnotationTool::Counter => {
                        let num = s.annotations.next_counter_value();
                        s.annotations.add_item(
                            s.active_color,
                            s.active_stroke,
                            AnnotationKind::Counter {
                                x: px_x,
                                y: px_y,
                                number: num,
                                radius: ((9.0 + s.active_stroke * 1.2) * sx).clamp(10.0, 44.0),
                            },
                        );
                        cx.notify();
                        None
                    }
                    AnnotationTool::Text => {
                        if let Some((id, tx, ty, existing, col, fs)) =
                            s.annotations.text_item_at(px_x, px_y, 8.0 * sx)
                        {
                            s.editing_text_id = Some(id);
                            s.pending_text_pos = Some((tx, ty));
                            s.pending_text_display_idx = Some(display_idx);
                            s.active_color = col;
                            s.active_font_size = fs;
                            s.annotations.selected_id = Some(id);
                            cx.notify();
                            Some(existing)
                        } else {
                            s.editing_text_id = None;
                            s.pending_text_pos = Some((px_x, px_y));
                            s.pending_text_display_idx = Some(display_idx);
                            cx.notify();
                            Some(String::new())
                        }
                    }
                    AnnotationTool::Mosaic | AnnotationTool::Blur | AnnotationTool::SolidRedact => {
                        if s.is_smart_redact_active()
                            && let Some(sel) = s.selection.rect
                        {
                            let lx = px_x - sel.x as f32;
                            let ly = px_y - sel.y as f32;
                            if let Some(box_idx) =
                                hit_test_smart_box(&s.smart_mosaic_boxes, lx, ly, 3.0 * sx.max(1.0))
                            {
                                s.toggle_smart_mosaic_box(box_idx, sx);
                                cx.notify();
                                return None;
                            }
                        }
                        s.drag = OverlayDrag::Drawing {
                            start_px: (px_x, px_y),
                            points: vec![(px_x, px_y)],
                        };
                        s.update_draft_item((px_x, px_y), (px_x, px_y), &[(px_x, px_y)], sx);
                        cx.notify();
                        None
                    }
                    _ => {
                        s.drag = OverlayDrag::Drawing {
                            start_px: (px_x, px_y),
                            points: vec![(px_x, px_y)],
                        };
                        s.update_draft_item((px_x, px_y), (px_x, px_y), &[(px_x, px_y)], sx);
                        cx.notify();
                        None
                    }
                }
            } else {
                let px_x = virt.0 as f32;
                let px_y = virt.1 as f32;
                if let Some(ann_handle) =
                    s.annotations
                        .hit_test_selected_handle(px_x, px_y, 10.0 * sx.max(1.0))
                {
                    s.annotations.checkpoint();
                    s.drag = OverlayDrag::ResizingAnnotation { handle: ann_handle };
                    cx.notify();
                    return None;
                }
                s.selection.begin_new_or_adjust(virt, rad_px);
                s.drag = OverlayDrag::Selection;
                cx.notify();
                None
            }
        });

        if let Some(initial_text) = open_text_initial {
            self.sync_inline_text_style(window, cx);
            self.text_input.update(cx, |ti, cx| {
                if initial_text.is_empty() {
                    ti.clear(window, cx);
                } else {
                    ti.set_text(initial_text, cx);
                }
                ti.focus_handle(cx).focus(window, cx);
            });
            cx.notify();
        }
    }

    pub(super) fn handle_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_double_click_copy
            && let Some(origin) = self.pending_double_click_origin
            && Self::exceeds_double_click_copy_drag_cancel(
                origin,
                (ev.position.x.as_f32(), ev.position.y.as_f32()),
            )
        {
            self.pending_double_click_copy = false;
            self.pending_double_click_origin = None;
        }
        let dragging = self.session.read(cx).is_dragging();
        let virt = self.event_to_virt_phys(ev.position, window, cx, dragging && !self.editor_only);
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);
        let disp_idx = self.display_index;
        let disp_logical = self.display_logical_bounds;
        let disp_phys = self.display_physical_bounds;
        let rad_px = (HANDLE_HIT_RADIUS_LOGICAL * sx.max(1.0)).round() as i32;

        let (next_cursor, should_probe_uia) = self.session.update(cx, |s, cx| {
            s.cursor_phys = virt;
            s.active_display_idx = if dragging {
                s.display_index_at(virt)
            } else {
                disp_idx
            };

            let mut draft_update = None;
            let mut probe_uia = false;
            let mut cursor_style = CursorStyle::Crosshair;

            match &mut s.drag {
                OverlayDrag::None => {
                    let mut changed = false;
                    let next_hover_ann = if !s.annotations.is_empty() {
                        s.annotations
                            .hit_test_topmost(virt.0 as f32, virt.1 as f32, 8.0 * sx)
                    } else {
                        None
                    };
                    if next_hover_ann != s.hovered_ann_id {
                        s.hovered_ann_id = next_hover_ann;
                        s.last_wheel_checkpoint_id = None;
                        changed = true;
                    }
                    let next_smart_hover = if s.is_smart_redact_active()
                        && let Some(sel) = s.selection.rect
                    {
                        hit_test_smart_box(
                            &s.smart_mosaic_boxes,
                            virt.0 as f32 - sel.x as f32,
                            virt.1 as f32 - sel.y as f32,
                            3.0 * sx.max(1.0),
                        )
                    } else {
                        None
                    };
                    if next_smart_hover != s.hovered_smart_box {
                        s.hovered_smart_box = next_smart_hover;
                        changed = true;
                    }
                    if !s.editor_only && !s.annot_mode && s.selection.rect.is_none() {
                        probe_uia = true;
                        let next_stack = hit_test_window_stack(
                            virt,
                            disp_logical,
                            disp_phys,
                            s.selection.virtual_bounds,
                            &s.snap_windows,
                        );
                        if next_stack != s.hover_snap_stack {
                            s.hover_snap_stack = next_stack;
                            s.hover_snap_level = 0;
                            s.selection.hover_snap = s.hover_snap_stack.first().copied();
                            changed = true;
                        }
                    }
                    if let Some(ah) = s.annotations.hit_test_selected_handle(
                        virt.0 as f32,
                        virt.1 as f32,
                        10.0 * sx.max(1.0),
                    ) {
                        cursor_style = match ah {
                            AnnotationHandle::NorthWest | AnnotationHandle::SouthEast => {
                                CursorStyle::ResizeUpLeftDownRight
                            }
                            AnnotationHandle::NorthEast | AnnotationHandle::SouthWest => {
                                CursorStyle::ResizeUpRightDownLeft
                            }
                            AnnotationHandle::Start | AnnotationHandle::End => {
                                CursorStyle::PointingHand
                            }
                        };
                    } else if !s.editor_only && s.selection.rect.is_some() {
                        cursor_style = match s.selection.hit_test_handle(virt, rad_px) {
                            ResizeHandle::North | ResizeHandle::South => CursorStyle::ResizeUpDown,
                            ResizeHandle::East | ResizeHandle::West => CursorStyle::ResizeLeftRight,
                            ResizeHandle::NorthWest | ResizeHandle::SouthEast => {
                                CursorStyle::ResizeUpLeftDownRight
                            }
                            ResizeHandle::NorthEast | ResizeHandle::SouthWest => {
                                CursorStyle::ResizeUpRightDownLeft
                            }
                            ResizeHandle::Move
                                if !s.annot_mode || s.active_tool == AnnotationTool::Select =>
                            {
                                CursorStyle::OpenHand
                            }
                            _ if s.hovered_smart_box.is_some() => CursorStyle::PointingHand,
                            _ => CursorStyle::Crosshair,
                        };
                    } else if s.hovered_smart_box.is_some() {
                        cursor_style = CursorStyle::PointingHand;
                    }
                    if s.annot_mode
                        && s.active_tool == AnnotationTool::Polyline
                        && !s.polyline_points.is_empty()
                    {
                        let mut preview_pts = s.polyline_points.clone();
                        preview_pts.push((virt.0 as f32, virt.1 as f32));
                        s.draft_item = Some(AnnotationItem {
                            id: s.annotations.allocate_id(),
                            color: s.active_color,
                            stroke_width: s.active_stroke * sx.max(1.0),
                            kind: AnnotationKind::Polyline {
                                points: preview_pts,
                            },
                        });
                        changed = true;
                    }
                    if !s.annot_mode && s.update_magnifier_at(virt) {
                        changed = true;
                    }
                    if changed || (!s.annot_mode && s.settings.show_magnifier && !s.editor_only) {
                        cx.notify();
                    }
                }
                OverlayDrag::Selection => {
                    cursor_style = match s.selection.active_handle {
                        ResizeHandle::North | ResizeHandle::South => CursorStyle::ResizeUpDown,
                        ResizeHandle::East | ResizeHandle::West => CursorStyle::ResizeLeftRight,
                        ResizeHandle::NorthWest | ResizeHandle::SouthEast => {
                            CursorStyle::ResizeUpLeftDownRight
                        }
                        ResizeHandle::NorthEast | ResizeHandle::SouthWest => {
                            CursorStyle::ResizeUpRightDownLeft
                        }
                        ResizeHandle::Move => CursorStyle::ClosedHand,
                        ResizeHandle::None => CursorStyle::Crosshair,
                    };
                    s.selection.update_drag(virt);
                    s.update_magnifier_at(virt);
                    cx.notify();
                }
                OverlayDrag::MovingAnnotation { last_px } => {
                    cursor_style = CursorStyle::ClosedHand;
                    let cur_x = virt.0 as f32;
                    let cur_y = virt.1 as f32;
                    let dx = cur_x - last_px.0;
                    let dy = cur_y - last_px.1;
                    *last_px = (cur_x, cur_y);
                    s.annotations.move_selected(dx, dy);
                    cx.notify();
                }
                OverlayDrag::ResizingAnnotation { handle } => {
                    cursor_style = match handle {
                        AnnotationHandle::NorthWest | AnnotationHandle::SouthEast => {
                            CursorStyle::ResizeUpLeftDownRight
                        }
                        AnnotationHandle::NorthEast | AnnotationHandle::SouthWest => {
                            CursorStyle::ResizeUpRightDownLeft
                        }
                        AnnotationHandle::Start | AnnotationHandle::End => CursorStyle::ClosedHand,
                    };
                    s.annotations
                        .resize_selected_handle(*handle, virt.0 as f32, virt.1 as f32);
                    cx.notify();
                }
                OverlayDrag::Erasing { checkpoint_needed } => {
                    let tol = ((6.0 + s.active_stroke * 1.8) * sx).clamp(8.0, 64.0);
                    if s.annotations
                        .erase_at(virt.0 as f32, virt.1 as f32, tol, checkpoint_needed)
                    {
                        cx.notify();
                    }
                }
                OverlayDrag::Drawing { start_px, points } => {
                    let cur_x = virt.0 as f32;
                    let cur_y = virt.1 as f32;
                    let start = *start_px;
                    points.push((cur_x, cur_y));
                    draft_update = Some((start, (cur_x, cur_y), points.clone()));
                }
            }
            if let Some((start, cur, pts)) = draft_update {
                s.update_draft_item(start, cur, &pts, sx);
                cx.notify();
            }
            (cursor_style, probe_uia)
        });

        if self.hover_cursor != next_cursor {
            self.hover_cursor = next_cursor;
            cx.notify();
        }
        if should_probe_uia {
            self.schedule_uia_probe_at(virt, cx);
        }
    }

    pub(super) fn handle_mouse_up(
        &mut self,
        ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ev.button == MouseButton::Right {
            if std::mem::take(&mut self.pending_right_click_close) {
                let can_close = {
                    let s = self.session.read(cx);
                    !s.editor_only && s.selection.rect.is_none()
                };
                if can_close {
                    cx.stop_propagation();
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.close_all_overlays(cx));
                }
            }
            return;
        }
        if ev.button != MouseButton::Left {
            return;
        }
        if std::mem::take(&mut self.pending_double_click_copy) {
            self.pending_double_click_origin = None;
            let copy_img = {
                let s = self.session.read(cx);
                if !s.annot_mode {
                    s.build_exported_image()
                } else {
                    None
                }
            };
            if let Some(exported) = copy_img {
                cx.stop_propagation();
                let coord = self.coordinator.clone();
                coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                return;
            }
        } else {
            self.pending_double_click_origin = None;
        }
        self.stop_refresh_hold(cx);
        let (auto_enter_recording, trigger_smart_mosaic) = self.session.update(cx, |s, cx| {
            match std::mem::replace(&mut s.drag, OverlayDrag::None) {
                OverlayDrag::Selection => {
                    s.selection.end_drag();
                    if s.selection.rect != s.smart_mosaic_rect {
                        s.invalidate_smart_mosaic();
                    }
                    let want_smart = s.is_smart_redact_active()
                        && s.selection.rect.is_some_and(|r| !r.is_empty());
                    cx.notify();
                    (
                        s.recording_mode && s.selection.rect.is_some_and(|r| !r.is_empty()),
                        want_smart,
                    )
                }
                OverlayDrag::Drawing { .. } => {
                    if let Some(item) = s.draft_item.take() {
                        s.annotations
                            .add_item(item.color, item.stroke_width, item.kind);
                    }
                    cx.notify();
                    (false, false)
                }
                OverlayDrag::MovingAnnotation { .. }
                | OverlayDrag::ResizingAnnotation { .. }
                | OverlayDrag::Erasing { .. }
                | OverlayDrag::None => (false, false),
            }
        });
        if auto_enter_recording {
            self.trigger_record_mode(cx);
        } else if trigger_smart_mosaic {
            self.ensure_smart_mosaic_detected(cx);
        }
    }

    pub(super) fn dismiss_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_pending_close_actions();
        self.stop_refresh_hold(cx);
        if self.session.read(cx).pending_text_pos.is_some() {
            self.cancel_inline_text_edit(window, cx);
            return;
        }
        let should_close_all = self.session.update(cx, |s, cx| {
            if s.open_tool_dropdown.take().is_some() {
                cx.notify();
                false
            } else if !s.polyline_points.is_empty() {
                s.polyline_points.clear();
                s.draft_item = None;
                cx.notify();
                false
            } else if s.annotations.selected_id.is_some() {
                s.annotations.selected_id = None;
                cx.notify();
                false
            } else {
                true
            }
        });
        if should_close_all {
            let coord = self.coordinator.clone();
            coord.update(cx, |c, cx| c.close_all_overlays(cx));
        }
    }

    pub(super) fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.read(cx).pending_text_pos.is_some()
            && self.text_input.read(cx).is_composing_ime()
        {
            cx.propagate();
            return;
        }
        self.dismiss_step(window, cx);
    }

    pub(super) fn handle_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_pending_close_actions();
        let ks = &ev.keystroke;
        let key = ks.key.to_ascii_lowercase();
        let ctrl_or_cmd = ks.modifiers.control || ks.modifiers.platform;
        if self.session.read(cx).pending_text_pos.is_some() {
            if key == "s" && ctrl_or_cmd {
                cx.stop_propagation();
                self.commit_pending_annotations_for_export(window, cx);
                if let Some(exported) = self.session.read(cx).build_exported_image() {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.handle_save_image(exported, true, cx));
                }
            }
            return;
        }
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);

        match key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.dismiss_step(window, cx);
            }
            "tab" if !self.editor_only => {
                cx.stop_propagation();
                let delta = if ks.modifiers.shift { -1 } else { 1 };
                self.session.update(cx, |s, cx| {
                    if s.cycle_hover_snap_level(delta) {
                        cx.notify();
                    }
                });
            }
            "a" if ctrl_or_cmd && !self.editor_only => {
                cx.stop_propagation();
                let disp_phys = self.display_physical_bounds;
                let trigger_smart = self.session.update(cx, |s, cx| {
                    s.selection.toggle_display_or_all(disp_phys);
                    s.invalidate_smart_mosaic();
                    cx.notify();
                    s.is_smart_redact_active()
                });
                if trigger_smart {
                    self.ensure_smart_mosaic_detected(cx);
                }
            }
            "enter" | "return" => {
                cx.stop_propagation();
                let committed_poly = self.session.update(cx, |s, cx| {
                    if !s.polyline_points.is_empty() {
                        s.commit_polyline(sx);
                        cx.notify();
                        true
                    } else {
                        false
                    }
                });
                if !committed_poly {
                    if self.session.read(cx).recording_mode {
                        self.trigger_record_mode(cx);
                    } else if let Some(exported) = self.session.read(cx).build_exported_image() {
                        let coord = self.coordinator.clone();
                        coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                    }
                }
            }
            "c" if !ctrl_or_cmd && !self.session.read(cx).annot_mode => {
                cx.stop_propagation();
                let (copied_val, swatch, locale) = {
                    let s = self.session.read(cx);
                    let val = if ks.modifiers.shift {
                        format!("rgb({})", s.magnifier_rgb)
                    } else {
                        s.magnifier_hex.clone()
                    };
                    (val, s.magnifier_color, s.locale)
                };
                let coord = self.coordinator.clone();
                let val_for_clip = copied_val.clone();
                coord.update(cx, |c, cx| {
                    c.copy_raw_text(val_for_clip, TextKey::CaptureColorCopied, cx);
                });
                self.show_wheel_hud(
                    t(locale, TextKey::CaptureColorCopied).to_string(),
                    copied_val,
                    Some(swatch),
                    cx,
                );
            }
            "c" if ctrl_or_cmd => {
                cx.stop_propagation();
                self.commit_pending_annotations_for_export(window, cx);
                if let Some(exported) = self.session.read(cx).build_exported_image() {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                }
            }
            "s" if ctrl_or_cmd => {
                cx.stop_propagation();
                self.commit_pending_annotations_for_export(window, cx);
                if let Some(exported) = self.session.read(cx).build_exported_image() {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.handle_save_image(exported, true, cx));
                }
            }
            "z" if ctrl_or_cmd && ks.modifiers.shift => {
                cx.stop_propagation();
                self.session.update(cx, |s, cx| {
                    s.annotations.redo();
                    cx.notify();
                });
            }
            "y" if ctrl_or_cmd => {
                cx.stop_propagation();
                self.session.update(cx, |s, cx| {
                    s.annotations.redo();
                    cx.notify();
                });
            }
            "z" if ctrl_or_cmd => {
                cx.stop_propagation();
                self.session.update(cx, |s, cx| {
                    s.annotations.undo();
                    cx.notify();
                });
            }
            "delete" | "backspace" => {
                let deleted = self.session.update(cx, |s, cx| {
                    if s.annot_mode && s.annotations.delete_selected() {
                        cx.notify();
                        true
                    } else {
                        false
                    }
                });
                if deleted {
                    cx.stop_propagation();
                }
            }
            "l" if !ctrl_or_cmd && !self.editor_only => {
                cx.stop_propagation();
                self.trigger_scroll_mode(cx);
            }
            "up" | "arrowup" => {
                cx.stop_propagation();
                let step = if ks.modifiers.shift { -10 } else { -1 };
                self.session.update(cx, |s, cx| {
                    s.selection.nudge(0, step);
                    if s.selection.rect != s.smart_mosaic_rect {
                        s.invalidate_smart_mosaic();
                    }
                    cx.notify();
                });
            }
            "down" | "arrowdown" => {
                cx.stop_propagation();
                let step = if ks.modifiers.shift { 10 } else { 1 };
                self.session.update(cx, |s, cx| {
                    s.selection.nudge(0, step);
                    if s.selection.rect != s.smart_mosaic_rect {
                        s.invalidate_smart_mosaic();
                    }
                    cx.notify();
                });
            }
            "left" | "arrowleft" => {
                cx.stop_propagation();
                let step = if ks.modifiers.shift { -10 } else { -1 };
                self.session.update(cx, |s, cx| {
                    s.selection.nudge(step, 0);
                    if s.selection.rect != s.smart_mosaic_rect {
                        s.invalidate_smart_mosaic();
                    }
                    cx.notify();
                });
            }
            "right" | "arrowright" => {
                cx.stop_propagation();
                let step = if ks.modifiers.shift { 10 } else { 1 };
                self.session.update(cx, |s, cx| {
                    s.selection.nudge(step, 0);
                    if s.selection.rect != s.smart_mosaic_rect {
                        s.invalidate_smart_mosaic();
                    }
                    cx.notify();
                });
            }
            _ => {}
        }
    }

    pub(super) fn trigger_scroll_mode(&mut self, cx: &mut Context<Self>) {
        if self.editor_only {
            return;
        }
        let params = {
            let s = self.session.read(cx);
            let Some(sel_phys) = s.selection.rect else {
                return;
            };
            if sel_phys.is_empty() {
                return;
            }
            let owner_idx = s.hud_owner_display_index(sel_phys);
            let meta = &s.displays[owner_idx];
            let clamped_phys = sel_phys
                .intersection(meta.physical_bounds)
                .unwrap_or(sel_phys);
            let inv_sx = meta.logical_bounds.size.width / meta.physical_bounds.width.max(1) as f32;
            let inv_sy =
                meta.logical_bounds.size.height / meta.physical_bounds.height.max(1) as f32;
            let abs_logical = Rect::new(
                meta.logical_bounds.origin.x
                    + (clamped_phys.x - meta.physical_bounds.x) as f32 * inv_sx,
                meta.logical_bounds.origin.y
                    + (clamped_phys.y - meta.physical_bounds.y) as f32 * inv_sy,
                clamped_phys.width as f32 * inv_sx,
                clamped_phys.height as f32 * inv_sy,
            );
            (
                clamped_phys,
                abs_logical,
                meta.logical_bounds,
                meta.scale_factor,
            )
        };
        let (abs_phys, abs_logical, disp_logical, scale) = params;
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| {
            c.start_scroll_capture(abs_phys, abs_logical, disp_logical, scale, cx);
        });
    }

    pub(super) fn trigger_record_mode(&mut self, cx: &mut Context<Self>) {
        if self.editor_only {
            return;
        }
        let params = {
            let s = self.session.read(cx);
            let Some(sel_phys) = s.selection.rect else {
                return;
            };
            if sel_phys.is_empty() {
                return;
            }
            let owner_idx = s.hud_owner_display_index(sel_phys);
            let meta = &s.displays[owner_idx];
            let clamped_phys = sel_phys
                .intersection(meta.physical_bounds)
                .unwrap_or(sel_phys);
            let inv_sx = meta.logical_bounds.size.width / meta.physical_bounds.width.max(1) as f32;
            let inv_sy =
                meta.logical_bounds.size.height / meta.physical_bounds.height.max(1) as f32;
            let abs_logical = Rect::new(
                meta.logical_bounds.origin.x
                    + (clamped_phys.x - meta.physical_bounds.x) as f32 * inv_sx,
                meta.logical_bounds.origin.y
                    + (clamped_phys.y - meta.physical_bounds.y) as f32 * inv_sy,
                clamped_phys.width as f32 * inv_sx,
                clamped_phys.height as f32 * inv_sy,
            );
            (
                clamped_phys,
                abs_logical,
                meta.logical_bounds,
                meta.scale_factor,
            )
        };
        let (abs_phys, abs_logical, disp_logical, scale) = params;
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| {
            c.start_recording_setup(abs_phys, abs_logical, disp_logical, scale, cx);
        });
    }

    pub fn trigger_ocr(&mut self, translate: bool, cx: &mut Context<Self>) {
        let (exported, src_ref) = {
            let s = self.session.read(cx);
            let Some(img) = s.build_ocr_image() else {
                return;
            };
            (img, s.source_entry_ref.clone())
        };
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| {
            c.open_ocr_window(exported, src_ref, translate, true, cx);
        });
    }

    pub(super) fn ensure_smart_mosaic_detected(&mut self, cx: &mut Context<Self>) {
        let req = self.session.update(cx, |s, cx| {
            if !s.is_smart_redact_active() {
                return None;
            }
            let (sel_rect, raw_img) = s.build_raw_selection_image()?;
            if s.smart_mosaic_rect == Some(sel_rect)
                && (s.smart_mosaic_loading || s.smart_mosaic_error.is_none())
            {
                return None;
            }
            s.smart_mosaic_epoch = s.smart_mosaic_epoch.wrapping_add(1);
            let epoch = s.smart_mosaic_epoch;
            s.smart_mosaic_loading = true;
            s.smart_mosaic_rect = Some(sel_rect);
            s.smart_mosaic_boxes.clear();
            s.smart_mosaic_error = None;
            s.hovered_smart_box = None;
            s.smart_mosaic_links.clear();
            cx.notify();
            Some((epoch, sel_rect, raw_img))
        });
        let Some((req_epoch, sel_rect, raw_img)) = req else {
            return;
        };
        let img_w = raw_img.width;
        let img_h = raw_img.height;
        let session_weak = self.session.downgrade();
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| {
            c.run_ocr_for_smart_mosaic(
                raw_img,
                move |outcome, cx| {
                    let _ = session_weak.update(cx, |s, cx| {
                        if s.smart_mosaic_epoch != req_epoch || s.selection.rect != Some(sel_rect) {
                            return;
                        }
                        s.smart_mosaic_loading = false;
                        match outcome {
                            Ok(ocr) => {
                                s.smart_mosaic_boxes = build_smart_mosaic_boxes(&ocr, img_w, img_h);
                                s.smart_mosaic_error = None;
                            }
                            Err(err) => {
                                s.smart_mosaic_boxes.clear();
                                s.smart_mosaic_error = Some(err.clone());
                                s.show_status_toast(err, true);
                            }
                        }
                        cx.notify();
                    });
                },
                cx,
            );
        });
    }

    pub(super) fn redact_all_sensitive_smart_boxes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);
        self.session.update(cx, |s, cx| {
            if s.redact_all_sensitive_boxes(sx) > 0 {
                cx.notify();
            }
        });
    }

    pub(super) fn select_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        let scale = self.display_scale_factor;
        let trigger_smart = self.session.update(cx, |s, cx| {
            if !s.polyline_points.is_empty() && tool != AnnotationTool::Polyline {
                s.commit_polyline(scale);
            }
            s.annot_mode = true;
            s.active_tool = tool;
            s.group_last_tool[tool.group().index()] = tool;
            s.sync_active_tool_size_from_memory();
            s.open_tool_dropdown = None;
            let want_smart = s.is_smart_redact_active();
            if !want_smart {
                s.hovered_smart_box = None;
            }
            cx.notify();
            want_smart
        });
        self.coordinator.update(cx, |c, _| {
            c.last_tool = tool;
        });
        if trigger_smart {
            self.ensure_smart_mosaic_detected(cx);
        }
    }

    pub(super) fn click_tool_group(
        &mut self,
        group: AnnotationToolGroup,
        toggle_dropdown_only: bool,
        cx: &mut Context<Self>,
    ) {
        let scale = self.display_scale_factor;
        let (selected_tool, trigger_smart) = self.session.update(cx, |s, cx| {
            let remembered = s.group_last_tool[group.index()];
            let already_active = s.annot_mode && s.active_tool.group() == group;
            if group.has_dropdown() && (toggle_dropdown_only || already_active) {
                if !s.annot_mode {
                    s.annot_mode = true;
                    s.active_tool = remembered;
                    s.sync_active_tool_size_from_memory();
                }
                s.open_tool_dropdown = if s.open_tool_dropdown == Some(group) {
                    None
                } else {
                    Some(group)
                };
                let want_smart = s.is_smart_redact_active();
                cx.notify();
                return (Some(s.active_tool), want_smart);
            }
            if !s.polyline_points.is_empty() && remembered != AnnotationTool::Polyline {
                s.commit_polyline(scale);
            }
            s.annot_mode = true;
            s.active_tool = remembered;
            s.sync_active_tool_size_from_memory();
            s.open_tool_dropdown = None;
            let want_smart = s.is_smart_redact_active();
            if !want_smart {
                s.hovered_smart_box = None;
            }
            cx.notify();
            (Some(remembered), want_smart)
        });
        if let Some(tool) = selected_tool {
            self.coordinator.update(cx, |c, _| {
                c.last_tool = tool;
            });
        }
        if trigger_smart {
            self.ensure_smart_mosaic_detected(cx);
        }
    }
}
