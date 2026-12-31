mod entry_row;
mod overlays;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Bounds, Context, Entity, FocusHandle, Focusable,
    KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, RenderImage, ScrollEvent,
    ScrollHandle, ScrollStrategy, SpringAnimation, Subscription, Task, UniformListScrollHandle,
    Window, canvas, div, ease_out_quint, prelude::*, px, sampled_easing, uniform_list,
};
use snipark_application::TranslationViewState;
use snipark_domain::{
    CategoryFilter, CommandId, ContentKind, Entry, EntryId, GlassEngine, GlassSettings,
    PlacementSide, Point, PreviewDisplayMode, Rect, ResolvedLocale, SourceFilter, SystemCategory,
    query_has_filter_syntax,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{BackdropRgba, capture_own_window_region_rgba};

use self::entry_row::{EntryRowProps, render_entry_row};
use self::overlays::{ActiveOverlay, OverlayGlassCache, OverlayKindTag};
use crate::clipboard::preview_view::{PreviewBodyProps, render_preview_body};
use crate::clipboard::workspace::{
    WorkspaceModel, dismiss_panel_with_trim_from, handle_panel_window_moved, match_panel_shortcut,
    request_open_settings_at, schedule_dual_window_blur_check,
};
use crate::shared::config_store::{DismissPanel, SettingsTab};
use crate::shared::event_wake::keystroke_to_chord;
use crate::shared::glass_controls::{
    GlassControlPalette, RestingPillSpec, SegmentedDragState, StripCaptureParams, StripLensSession,
    glass_resting_pill, new_segmented_drag_state,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    GLASS_SHADOW_PAD, LensSpec, PopoverGlassSpec, RealtimeGlassProfile, SPRING_GLASS_PRESS,
    SPRING_PANEL_ENTER, SPRING_SOLID_SNAP, motion_duration_ms, spring_for_motion,
    synthesize_popover_glass_image,
};
use crate::shared::text_input::TextInput;
use crate::shared::theme::{RADIUS_CHIP, RADIUS_PANEL, RADIUS_ROW, ThemeTokens};
use crate::shared::ui_kit::{
    LiveGlassFrameKey, LiveGlassFrameRequest, SolidButtonTone, TrackPillMetric, attach_window_drag,
    capture_and_synthesize_live_frame, drop_render_image, format_keycap_label, hsla_to_rgb_u8,
    raw_window_handle_of, render_behind_text_glass_capsule, render_glass_backdrop_outset,
    render_snell_lens_overlay, replace_render_image, resolve_track_drag_position, simple_tooltip,
    simple_tooltip_with_shortcut, solid_button, subtle_button,
};

const CAT_TRACK_PAD: f32 = 2.0;
const CAT_PILL_HEIGHT: f32 = 24.0;
const CAT_TRACK_HEIGHT: f32 = CAT_PILL_HEIGHT + CAT_TRACK_PAD * 2.0;
const CAT_LENS_HEIGHT: f32 = 30.0;
const CAT_STRIP_CAPTURE_PAD: f32 = 8.0;

#[derive(Clone, Default)]
struct CategoryTrackLayout {
    inner_origin_x: f32,
    inner_origin_y: f32,
    total_w: f32,
    tab_rects: Vec<TrackPillMetric>,
}

struct ActiveCategoryDrag {
    inner_origin_x: f32,
    track_origin_x: f32,
    total_w: f32,
    rects: Vec<TrackPillMetric>,
    filters: Vec<CategoryFilter>,
    initial_idx: usize,
    hover_idx: usize,
    pill_x: f32,
    pill_w: f32,
    start_x: f32,
    moved: bool,
    lens: StripLensSession,
}

/// Primary floating Clipboard Panel view (`MainPanelView`).
pub struct MainPanelView {
    workspace: Entity<WorkspaceModel>,
    focus_handle: FocusHandle,
    search_input: Entity<TextInput>,
    source_search_input: Entity<TextInput>,
    new_cat_input: Entity<TextInput>,
    edit_input: Entity<TextInput>,
    list_scroll: UniformListScrollHandle,
    cat_scroll: ScrollHandle,
    cat_assign_scroll: ScrollHandle,
    last_scrolled_cat_idx: Option<usize>,
    last_scrolled_selected_idx: Option<usize>,
    overlay: ActiveOverlay,
    overlay_selected_idx: usize,
    cat_assign_error: Option<String>,
    live_panel_surface: Option<BackdropRgba>,
    live_surface_gen: u64,
    overlay_glass: Option<OverlayGlassCache>,
    cat_layout: Rc<RefCell<CategoryTrackLayout>>,
    cat_drag: Option<ActiveCategoryDrag>,
    next_cat_drag_id: u64,
    pressed_topbar_btn: Option<&'static str>,
    seg_drag: SegmentedDragState,
    _subscriptions: Vec<Subscription>,
    _live_glass_task: Task<()>,
}

impl MainPanelView {
    pub fn new(
        workspace: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let (theme_mode, locale, initial_dark_override) = {
            let ws = workspace.read(cx);
            let dark_override = (ws.settings.glass.engine != GlassEngine::Solid
                && (ws.panel_glass_image.is_some() || ws.has_panel_backdrop()))
            .then_some(ws.resolved_dark);
            (ws.settings.theme, ws.locale, dark_override)
        };

        let search_input = cx.new(|cx| {
            let mut input =
                TextInput::new(t(locale, TextKey::SearchPlaceholder), false, theme_mode, cx);
            input.set_resolved_dark_override(initial_dark_override, cx);
            input.set_frameless(true);
            input.set_allow_empty_arrow_propagation(true);
            input.attach_focus_out(window, cx);
            let ws_c = workspace.clone();
            input.set_on_change(move |val, _win, cx| {
                let text = val.to_string();
                ws_c.update(cx, |ws, cx| ws.set_search_query(text, cx));
            });
            input
        });

        let view_src_change = cx.entity().downgrade();
        let source_search_input = cx.new(|cx| {
            let mut input = TextInput::new(
                t(locale, TextKey::FilterSourcesSearchPlaceholder),
                false,
                theme_mode,
                cx,
            );
            input.set_resolved_dark_override(initial_dark_override, cx);
            input.attach_focus_out(window, cx);
            input.set_on_change(move |_, _win, cx| {
                let _ = view_src_change.update(cx, |this, cx| {
                    this.overlay_selected_idx = 0;
                    cx.notify();
                });
            });
            input
        });

        let view_new_cat_submit = cx.entity().downgrade();
        let view_new_cat_change = cx.entity().downgrade();
        let new_cat_input = cx.new(|cx| {
            let mut input = TextInput::new(
                t(locale, TextKey::CatNamePlaceholder),
                false,
                theme_mode,
                cx,
            );
            input.set_resolved_dark_override(initial_dark_override, cx);
            input.attach_focus_out(window, cx);
            input.set_on_change(move |_, _win, cx| {
                let _ = view_new_cat_change.update(cx, |this, cx| {
                    if this.cat_assign_error.is_some() {
                        this.cat_assign_error = None;
                    }
                    cx.notify();
                });
            });
            input.set_on_submit(move |_, window, cx| {
                let _ = view_new_cat_submit.update(cx, |this, cx| {
                    if let ActiveOverlay::CategoryAssign(entry_id) = this.overlay.clone() {
                        this.commit_new_category(entry_id, window, cx);
                    }
                });
            });
            input
        });

        let view_edit_submit = cx.entity().downgrade();
        let view_edit_change = cx.entity().downgrade();
        let edit_input = cx.new(|cx| {
            let mut input = TextInput::new(t(locale, TextKey::CmdEditAsNew), false, theme_mode, cx);
            input.set_resolved_dark_override(initial_dark_override, cx);
            input.attach_focus_out(window, cx);
            input.set_on_change(move |_, _win, cx| {
                let _ = view_edit_change.update(cx, |_, cx| cx.notify());
            });
            input.set_on_submit(move |_, window, cx| {
                let _ = view_edit_submit.update(cx, |this, cx| this.commit_edit_entry(window, cx));
            });
            input
        });

        let ws_obs = cx.observe(&workspace, |this, ws, cx| {
            let (tm, loc, dark_override) = {
                let r = ws.read(cx);
                let dark_override = (r.settings.glass.engine != GlassEngine::Solid
                    && (r.panel_glass_image.is_some() || r.has_panel_backdrop()))
                .then_some(r.resolved_dark);
                (r.settings.theme, r.locale, dark_override)
            };
            this.search_input.update(cx, |inp, cx| {
                inp.set_theme_mode(tm, cx);
                inp.set_resolved_dark_override(dark_override, cx);
                inp.set_placeholder(t(loc, TextKey::SearchPlaceholder), cx);
            });
            this.source_search_input.update(cx, |inp, cx| {
                inp.set_theme_mode(tm, cx);
                inp.set_resolved_dark_override(dark_override, cx);
                inp.set_placeholder(t(loc, TextKey::FilterSourcesSearchPlaceholder), cx);
            });
            this.new_cat_input.update(cx, |inp, cx| {
                inp.set_theme_mode(tm, cx);
                inp.set_resolved_dark_override(dark_override, cx);
                inp.set_placeholder(t(loc, TextKey::CatNamePlaceholder), cx);
            });
            this.edit_input.update(cx, |inp, cx| {
                inp.set_theme_mode(tm, cx);
                inp.set_resolved_dark_override(dark_override, cx);
                inp.set_placeholder(t(loc, TextKey::CmdEditAsNew), cx);
            });
            cx.notify();
        });

        let ws_act = workspace.clone();
        let act_obs = cx.observe_window_activation(window, move |this, window, cx| {
            let active = window.is_window_active();
            let ws_for_blur = ws_act.clone();
            ws_act.update(cx, |ws, _| {
                ws.panel_active = active;
            });
            if active && window.focused(cx).is_none() {
                if matches!(this.overlay, ActiveOverlay::None) {
                    let fh = this.search_input.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                } else {
                    window.focus(&this.focus_handle, cx);
                }
            }
            if !active {
                this.clear_input_compositions(window, cx);
                schedule_dual_window_blur_check(ws_for_blur, cx);
            }
        });

        let ws_bounds = workspace.clone();
        let bounds_obs = cx.observe_window_bounds(window, move |_, window, cx| {
            let scale = window.scale_factor();
            let (origin_x, origin_y) = raw_window_handle_of(window)
                .and_then(snipark_platform::native_window_logical_origin)
                .unwrap_or_else(|| {
                    let b = window.bounds();
                    (b.origin.x.as_f32(), b.origin.y.as_f32())
                });
            let origin = Point {
                x: origin_x + GLASS_SHADOW_PAD,
                y: origin_y + GLASS_SHADOW_PAD,
            };
            let handle = window.window_handle();
            handle_panel_window_moved(ws_bounds.clone(), origin, scale, handle, cx);
        });

        // 20 FPS live desktop-penetration Liquid Glass loop (Windows WDA_EXCLUDEFROMCAPTURE)
        let ws_live = workspace.clone();
        let live_glass_task = cx.spawn_in(window, async move |_this, cx| {
            let mut last_panel_key: Option<LiveGlassFrameKey> = None;
            let mut last_bubble_key: Option<LiveGlassFrameKey> = None;

            loop {
                if !snipark_platform::uses_custom_glass_backdrop() {
                    break;
                }
                let Ok(reqs) = cx.update(|window, app| {
                    let ws = ws_live.read(app);
                    if ws.panel_window.is_none()
                        || ws.opening_panel
                        || ws.panel_dragging
                        || !ws.panel_capture_excluded
                        || ws.settings.glass.engine == GlassEngine::Solid
                    {
                        return None;
                    }
                    let token = ws.panel_native_token?;
                    let os_dark = ThemeTokens::is_dark_mode(ws.settings.theme, window.appearance());
                    let panel_req = LiveGlassFrameRequest {
                        window_token: token,
                        width: ws.panel_bounds.size.width + GLASS_SHADOW_PAD * 2.0,
                        height: ws.panel_bounds.size.height + GLASS_SHADOW_PAD * 2.0,
                        corner_radius: RADIUS_PANEL,
                        shadow_pad: GLASS_SHADOW_PAD,
                        glass: ws.settings.glass,
                        profile: RealtimeGlassProfile::FloatingPanel,
                        theme_mode: ws.settings.theme,
                        os_dark,
                        prev_dark: ws.resolved_dark,
                        forced_dark: None,
                        extra_flag: false,
                        last_key: last_panel_key,
                    };
                    let bubble_req = ws
                        .preview_capture_excluded
                        .then(|| {
                            let b_tok = ws.preview_native_token?;
                            let b_rect = ws.bubble_bounds?;
                            Some(LiveGlassFrameRequest {
                                window_token: b_tok,
                                width: b_rect.size.width + GLASS_SHADOW_PAD * 2.0,
                                height: b_rect.size.height + GLASS_SHADOW_PAD * 2.0,
                                corner_radius: crate::shared::theme::RADIUS_BUBBLE,
                                shadow_pad: GLASS_SHADOW_PAD,
                                glass: ws.settings.glass,
                                profile: RealtimeGlassProfile::FloatingPanel,
                                theme_mode: ws.settings.theme,
                                os_dark,
                                prev_dark: ws.resolved_dark,
                                forced_dark: Some(ws.resolved_dark),
                                extra_flag: false,
                                last_key: last_bubble_key,
                            })
                        })
                        .flatten();
                    Some((panel_req, bubble_req))
                }) else {
                    break;
                };

                if let Some((panel_req, bubble_req_opt)) = reqs {
                    let (panel_res, bubble_res) = cx
                        .background_executor()
                        .spawn(async move {
                            let p = capture_and_synthesize_live_frame(panel_req);
                            let b = bubble_req_opt.map(|mut breq| {
                                breq.forced_dark = Some(p.next_dark);
                                capture_and_synthesize_live_frame(breq)
                            });
                            (p, b)
                        })
                        .await;

                    if cx
                        .update(|_, app| {
                            if let Some(k) = panel_res.key {
                                last_panel_key = Some(k);
                            }
                            if let Some(ref b) = bubble_res
                                && let Some(k) = b.key
                            {
                                last_bubble_key = Some(k);
                            }

                            let panel_changed = panel_res.image.is_some();
                            let bubble_changed =
                                bubble_res.as_ref().is_some_and(|b| b.image.is_some());
                            let dark_changed =
                                ws_live.read(app).resolved_dark != panel_res.next_dark;

                            if panel_changed || bubble_changed || dark_changed {
                                ws_live.update(app, |ws, cx| {
                                    ws.resolved_dark = panel_res.next_dark;
                                    if let Some(img) = panel_res.image {
                                        replace_render_image(
                                            &mut ws.panel_glass_image,
                                            Some(img),
                                            None,
                                            cx,
                                        );
                                    }
                                    if let Some(b_img) = bubble_res.and_then(|b| b.image) {
                                        replace_render_image(
                                            &mut ws.bubble_glass_image,
                                            Some(b_img),
                                            None,
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                });
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                } else {
                    last_panel_key = None;
                    last_bubble_key = None;
                }

                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        });

        let ws_close = workspace.clone();
        let weak_close = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak_close.update(cx, |this, cx| {
                this.release_panel_images(window, cx);
            });
            let trim_gen = ws_close.update(cx, |ws, cx| {
                crate::clipboard::workspace::close_panel_and_preview_from(
                    ws,
                    Some(window),
                    false,
                    cx,
                );
                ws.bump_idle_trim_generation()
            });
            crate::clipboard::workspace::spawn_idle_memory_trim(ws_close.clone(), trim_gen, cx);
            true
        });

        let initial_search_fh = search_input.read(cx).focus_handle(cx);
        window.focus(&initial_search_fh, cx);

        Self {
            workspace,
            focus_handle,
            search_input,
            source_search_input,
            new_cat_input,
            edit_input,
            list_scroll: UniformListScrollHandle::new(),
            cat_scroll: ScrollHandle::new(),
            cat_assign_scroll: ScrollHandle::new(),
            last_scrolled_cat_idx: None,
            last_scrolled_selected_idx: None,
            overlay: ActiveOverlay::None,
            overlay_selected_idx: 0,
            cat_assign_error: None,
            live_panel_surface: None,
            live_surface_gen: 0,
            overlay_glass: None,
            cat_layout: Rc::new(RefCell::new(CategoryTrackLayout::default())),
            cat_drag: None,
            next_cat_drag_id: 0,
            pressed_topbar_btn: None,
            seg_drag: new_segmented_drag_state(),
            _subscriptions: vec![ws_obs, act_obs, bounds_obs],
            _live_glass_task: live_glass_task,
        }
    }

    pub(super) fn focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    fn clear_input_compositions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for inp in [
            &self.search_input,
            &self.source_search_input,
            &self.new_cat_input,
            &self.edit_input,
        ] {
            inp.update(cx, |i, cx| i.clear_composition(window, cx));
        }
    }

    pub(super) fn release_panel_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.live_panel_surface = None;
        if let Some(mut old) = self.overlay_glass.take() {
            drop_render_image(&mut old.image, Some(window), cx);
        }
        if let Some(mut prev) = self.cat_drag.take() {
            prev.lens.release(Some(window), cx);
        }
        self.seg_drag
            .borrow_mut()
            .cancel_and_release(Some(window), cx);
    }

    fn clear_overlay_glass(&mut self, cx: &mut Context<Self>) {
        if let Some(mut old) = self.overlay_glass.take() {
            drop_render_image(&mut old.image, None, cx);
        }
    }

    fn clear_cat_drag(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(mut prev) = self.cat_drag.take() {
            prev.lens.release(window, cx);
            cx.notify();
        }
    }

    pub(super) fn close_overlay_and_refocus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_overlay(ActiveOverlay::None, None, cx);
        self.focus_list(window, cx);
    }

    fn set_overlay(
        &mut self,
        next: ActiveOverlay,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        let was_none = matches!(self.overlay, ActiveOverlay::None);
        let is_none = matches!(next, ActiveOverlay::None);
        self.overlay = next;
        self.overlay_selected_idx = 0;
        self.cat_assign_error = None;
        self.clear_overlay_glass(cx);

        if is_none {
            self.live_panel_surface = None;
        } else if was_none {
            let (is_solid, capture_excluded) = {
                let ws = self.workspace.read(cx);
                (
                    ws.settings.glass.engine == GlassEngine::Solid,
                    ws.panel_capture_excluded,
                )
            };
            if !is_solid && let Some(win) = window {
                self.live_panel_surface = raw_window_handle_of(win).and_then(|raw| {
                    capture_own_window_region_rgba(
                        raw,
                        GLASS_SHADOW_PAD,
                        win.scale_factor(),
                        capture_excluded,
                        None,
                    )
                });
                self.live_surface_gen = self.live_surface_gen.wrapping_add(1);
            } else {
                self.live_panel_surface = None;
            }
        }
        cx.notify();
    }

    pub(super) fn open_category_assign_overlay(
        &mut self,
        entry_id: EntryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_cat_input
            .update(cx, |inp, cx| inp.clear(window, cx));
        self.set_overlay(ActiveOverlay::CategoryAssign(entry_id), Some(window), cx);
        let cats_empty = self.workspace.read(cx).custom_categories.is_empty();
        if cats_empty {
            let h = self.new_cat_input.focus_handle(cx);
            window.focus(&h, cx);
        } else {
            self.focus_list(window, cx);
        }
    }

    pub(super) fn open_edit_overlay(
        &mut self,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = entry.plain_text() {
            let single = text.replace(['\r', '\n'], " ");
            self.edit_input
                .update(cx, |inp, cx| inp.set_text(single, cx));
            self.set_overlay(ActiveOverlay::EditEntry(entry.id.clone()), Some(window), cx);
            let h = self.edit_input.focus_handle(cx);
            window.focus(&h, cx);
        }
    }

    fn ensure_overlay_glass(
        &mut self,
        kind: OverlayKindTag,
        rect: (f32, f32, f32, f32),
        glass_settings: GlassSettings,
        is_dark: bool,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if glass_settings.engine == GlassEngine::Solid {
            self.clear_overlay_glass(cx);
            return None;
        }
        let (x, y, w, h) = rect;
        let key = (
            kind,
            self.live_surface_gen,
            x.round() as i32,
            y.round() as i32,
            w.round() as i32,
            h.round() as i32,
            is_dark,
            glass_settings,
        );
        if let Some(ref cache) = self.overlay_glass
            && cache.key == key
        {
            return cache.image.clone();
        }
        let (panel_w, panel_h) = {
            let b = self.workspace.read(cx).panel_bounds.size;
            (b.width.max(320.0), b.height.max(240.0))
        };
        let img = synthesize_popover_glass_image(
            self.live_panel_surface.as_ref(),
            PopoverGlassSpec {
                panel_w,
                panel_h,
                overlay_x: x,
                overlay_y: y,
                overlay_w: w,
                overlay_h: h,
                radius: crate::shared::theme::RADIUS_POPOVER,
                is_dark,
                settings: glass_settings,
            },
        );
        if let Some(old) = self.overlay_glass.replace(OverlayGlassCache {
            key,
            image: img.clone(),
        }) && let Some(old_img) = old.image
        {
            cx.drop_image(old_img, None);
        }
        img
    }

    fn sync_list_scroll_top(&self, cx: &mut Context<Self>) {
        let scroll_top = (-self.list_scroll.0.borrow().base_handle.offset().y.as_f32()).max(0.0);
        if (self.workspace.read(cx).panel_scroll_top - scroll_top).abs() > 0.5 {
            self.workspace
                .update(cx, |ws, _| ws.set_panel_scroll_top(scroll_top));
        }
    }

    fn handle_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.seg_drag.borrow().is_dragging() {
            if !event.dragging() {
                if self.seg_drag.borrow_mut().finish_drag(Some(window), cx) {
                    window.refresh();
                }
            } else if self
                .seg_drag
                .borrow_mut()
                .update_pointer_x(event.position.x.as_f32())
            {
                window.refresh();
            }
            return;
        }
        if self.cat_drag.is_none() {
            return;
        }
        if !event.dragging() {
            self.finish_category_drag(window, cx);
            return;
        }

        let px_x = event.position.x.as_f32();
        let max_scroll_x = self.cat_scroll.max_offset().x.as_f32().max(0.0);
        if max_scroll_x > 1.0 {
            let vp = self.cat_scroll.bounds();
            let edge_zone = 26.0f32;
            let cur_off = self.cat_scroll.offset().x.as_f32();
            let mut next_off = cur_off;
            if px_x < vp.left().as_f32() + edge_zone && cur_off < 0.0 {
                next_off = (cur_off + 14.0).min(0.0);
            } else if px_x > vp.right().as_f32() - edge_zone && -cur_off < max_scroll_x {
                next_off = (cur_off - 14.0).max(-max_scroll_x);
            }
            if (next_off - cur_off).abs() > 0.5 {
                let delta = next_off - cur_off;
                self.cat_scroll
                    .set_offset(gpui::point(px(next_off), px(0.0)));
                if let Some(drag) = self.cat_drag.as_mut() {
                    drag.inner_origin_x += delta;
                }
            }
        }

        let mut changed = false;
        if let Some(drag) = self.cat_drag.as_mut() {
            if (px_x - drag.start_x).abs() > 2.5 {
                drag.moved = true;
            }
            let rel_x = px_x - drag.inner_origin_x;
            let snap = resolve_track_drag_position(
                rel_x,
                drag.total_w,
                &drag.rects,
                drag.initial_idx,
                drag.pill_w,
                drag.moved,
            );
            if snap.hover_idx != drag.hover_idx
                || (snap.pill_left - drag.pill_x).abs() > 0.3
                || (snap.pill_width - drag.pill_w).abs() > 0.3
            {
                drag.hover_idx = snap.hover_idx;
                drag.pill_x = snap.pill_left;
                drag.pill_w = snap.pill_width;
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn handle_pointer_up(&mut self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.seg_drag.borrow_mut().finish_drag(Some(window), cx) {
            window.refresh();
        }
        self.finish_category_drag(window, cx);
    }

    fn finish_category_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_btn_press = self.pressed_topbar_btn.take().is_some();
        let Some(mut drag) = self.cat_drag.take() else {
            if had_btn_press {
                cx.notify();
            }
            return;
        };
        drag.lens.release(Some(window), cx);
        let target_idx = if drag.moved {
            drag.hover_idx
        } else {
            drag.initial_idx
        };
        if let Some(filter) = drag.filters.get(target_idx).cloned() {
            let ws = self.workspace.clone();
            cx.defer(move |cx| {
                ws.update(cx, |ws, cx| ws.select_category(filter, cx));
            });
        }
        cx.notify();
    }

    fn is_any_input_composing_ime(&self, window: &Window, cx: &Context<Self>) -> bool {
        match &self.overlay {
            ActiveOverlay::SourceDropdown => self
                .source_search_input
                .read(cx)
                .is_focused_composing_ime(window),
            ActiveOverlay::CategoryAssign(_) => {
                self.new_cat_input.read(cx).is_focused_composing_ime(window)
            }
            ActiveOverlay::EditEntry(_) => {
                self.edit_input.read(cx).is_focused_composing_ime(window)
            }
            ActiveOverlay::None
            | ActiveOverlay::ContextMenu { .. }
            | ActiveOverlay::TextTransformMenu { .. } => {
                self.search_input.read(cx).is_focused_composing_ime(window)
            }
        }
    }

    fn on_dismiss_action(&mut self, _: &DismissPanel, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing_ime(window, cx) {
            cx.propagate();
            return;
        }
        if !matches!(self.overlay, ActiveOverlay::None) {
            self.close_overlay_and_refocus(window, cx);
            return;
        }
        let in_translated = !matches!(
            self.workspace.read(cx).translation.state(),
            TranslationViewState::Idle
        );
        if in_translated {
            self.workspace
                .update(cx, |ws, cx| ws.return_translation_to_original(cx));
            return;
        }
        if !self.search_input.read(cx).text().is_empty() {
            self.search_input.update(cx, |i, cx| i.clear(window, cx));
            self.focus_list(window, cx);
            return;
        }
        self.release_panel_images(window, cx);
        dismiss_panel_with_trim_from(self.workspace.clone(), Some(window), true, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing_ime(window, cx) {
            return;
        }
        if !matches!(self.overlay, ActiveOverlay::None) {
            self.handle_overlay_key_down(event, window, cx);
            return;
        }

        let ks = &event.keystroke;
        let is_macos = snipark_platform::is_macos();
        let primary = if is_macos {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };

        if primary && !ks.modifiers.alt && !ks.modifiers.shift && ks.key == "," {
            request_open_settings_at(&self.workspace, None, cx);
            cx.stop_propagation();
            return;
        }

        let search_focused = self.search_input.focus_handle(cx).is_focused(window);
        let search_empty = self.search_input.read(cx).text().is_empty();
        if ks.key == "tab" {
            if search_focused {
                self.focus_list(window, cx);
            } else {
                let h = self.search_input.focus_handle(cx);
                window.focus(&h, cx);
            }
            cx.stop_propagation();
            return;
        }

        match ks.key.as_str() {
            "escape" => {
                let in_translated = !matches!(
                    self.workspace.read(cx).translation.state(),
                    TranslationViewState::Idle
                );
                if in_translated {
                    self.workspace
                        .update(cx, |ws, cx| ws.return_translation_to_original(cx));
                } else if !search_empty {
                    self.search_input.update(cx, |i, cx| i.clear(window, cx));
                    self.focus_list(window, cx);
                } else {
                    self.release_panel_images(window, cx);
                    dismiss_panel_with_trim_from(self.workspace.clone(), Some(window), true, cx);
                }
                cx.stop_propagation();
                return;
            }
            "down" => {
                let idx = self.workspace.update(cx, |ws, cx| ws.select_next(cx));
                self.list_scroll
                    .scroll_to_item(idx, ScrollStrategy::Nearest);
                self.last_scrolled_selected_idx = Some(idx);
                self.sync_list_scroll_top(cx);
                cx.stop_propagation();
                return;
            }
            "up" => {
                let idx = self.workspace.update(cx, |ws, cx| ws.select_prev(cx));
                self.list_scroll
                    .scroll_to_item(idx, ScrollStrategy::Nearest);
                self.last_scrolled_selected_idx = Some(idx);
                self.sync_list_scroll_top(cx);
                cx.stop_propagation();
                return;
            }
            "left"
                if !search_focused
                    || (search_empty && !ks.modifiers.shift && !ks.modifiers.alt && !primary) =>
            {
                self.workspace
                    .update(cx, |ws, cx| ws.cycle_category(-1, cx));
                cx.stop_propagation();
                return;
            }
            "right"
                if !search_focused
                    || (search_empty && !ks.modifiers.shift && !ks.modifiers.alt && !primary) =>
            {
                self.workspace.update(cx, |ws, cx| ws.cycle_category(1, cx));
                cx.stop_propagation();
                return;
            }
            _ => {}
        }

        let chord = keystroke_to_chord(ks);
        let matched = {
            let ws = self.workspace.read(cx);
            match_panel_shortcut(&ws.keybindings, chord.modifiers, &chord.key, search_focused)
        };
        if let Some(cmd) = matched {
            match cmd {
                CommandId::FocusSearch => {
                    let h = self.search_input.focus_handle(cx);
                    window.focus(&h, cx);
                    cx.stop_propagation();
                }
                CommandId::AssignCategory => {
                    if let Some(entry_id) = self.workspace.read(cx).selected_entry_id.clone() {
                        self.open_category_assign_overlay(entry_id, window, cx);
                    }
                    cx.stop_propagation();
                }
                CommandId::EditEntry => {
                    if let Some(entry) = self.workspace.read(cx).selected_entry().cloned() {
                        self.open_edit_overlay(&entry, window, cx);
                    }
                    cx.stop_propagation();
                }
                other => {
                    if matches!(
                        other,
                        CommandId::PasteSelected
                            | CommandId::PastePlainText
                            | CommandId::QuickPaste { .. }
                    ) {
                        self.release_panel_images(window, cx);
                    }
                    let handled = self.workspace.update(cx, |ws, cx| {
                        ws.dispatch_panel_command(other, Some(window), cx)
                    });
                    if handled {
                        cx.stop_propagation();
                    }
                }
            }
            return;
        }

        // Direct typing when the list is focused seamlessly routes into the search box.
        if !search_focused
            && !primary
            && !ks.modifiers.alt
            && !ks.modifiers.control
            && !ks.modifiers.platform
            && let Some(ch) = &ks.key_char
            && !ch.is_empty()
            && !ch.chars().all(char::is_control)
        {
            let h = self.search_input.focus_handle(cx);
            window.focus(&h, cx);
            let typed = ch.clone();
            self.search_input.update(cx, |inp, cx| {
                gpui::EntityInputHandler::replace_text_in_range(inp, None, &typed, window, cx);
            });
            cx.stop_propagation();
        }
    }

    fn render_top_bar(
        &self,
        glass_settings: GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (
            pinned_window,
            source_filter,
            source_facets,
            device_filter,
            known_devices,
            start_shot_cb,
            start_shot_sc,
            search_literal_mode,
        ) = {
            let ws = self.workspace.read(cx);
            let is_mac = snipark_platform::is_macos();
            let shot_sc = ws
                .keybindings
                .primary_label(&CommandId::StartScreenshot)
                .unwrap_or_else(|| {
                    if is_mac {
                        "Ctrl+Shift+1".into()
                    } else {
                        "Ctrl+1".into()
                    }
                });
            (
                ws.settings.pinned_window,
                ws.source_filter.clone(),
                ws.source_facets.clone(),
                ws.device_filter.clone(),
                ws.known_devices.clone(),
                ws.host_callbacks.on_start_screenshot.clone(),
                shot_sc,
                ws.search_literal_mode,
            )
        };
        let search_focused = self.search_input.focus_handle(cx).is_focused(window);
        let search_text = self.search_input.read(cx).text().to_string();
        let search_non_empty = !search_text.is_empty();
        let show_literal_toggle = search_literal_mode || query_has_filter_syntax(&search_text);
        let is_solid = glass_settings.engine == GlassEngine::Solid;
        let reduce_motion = snipark_platform::prefers_reduced_motion();
        let btn_spring = spring_for_motion(
            if is_solid {
                SPRING_SOLID_SNAP
            } else {
                SPRING_GLASS_PRESS
            },
            reduce_motion,
        );
        let src_pressed = self.pressed_topbar_btn == Some("source-filter-btn");
        let shot_pressed = self.pressed_topbar_btn == Some("start-screenshot-btn");
        let pin_pressed = self.pressed_topbar_btn == Some("pin-window-btn");
        let set_pressed = self.pressed_topbar_btn == Some("open-settings-btn");

        let app_label = match &source_filter {
            SourceFilter::All => t(locale, TextKey::FilterAllSources).to_string(),
            SourceFilter::Unknown => t(locale, TextKey::FilterUnknownSource).to_string(),
            SourceFilter::Apps(keys) => {
                if keys.len() == 1 {
                    let key = &keys[0];
                    source_facets
                        .iter()
                        .find(|f| &f.app_key == key)
                        .map(|f| f.display_name.clone())
                        .unwrap_or_else(|| key.clone())
                } else {
                    t(locale, TextKey::FilterAllSources).to_string()
                }
            }
        };
        let source_label = if let Some(ref did) = device_filter {
            let dev_name = known_devices
                .iter()
                .find(|(id, _)| id == did)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| did.chars().take(8).collect());
            if matches!(source_filter, SourceFilter::All) {
                dev_name
            } else {
                format!("{dev_name} · {app_label}")
            }
        } else {
            app_label
        };
        let source_active = !matches!(source_filter, SourceFilter::All) || device_filter.is_some();
        let ws_pin = self.workspace.clone();
        let ws_set = self.workspace.clone();
        let ws_literal = self.workspace.clone();
        let pin_tip = if pinned_window {
            TextKey::CmdUnpinWindow
        } else {
            TextKey::CmdPinWindow
        };
        let settings_sc = if snipark_platform::is_macos() {
            "Cmd+,"
        } else {
            "Ctrl+,"
        };

        let glass_surface_bg = if is_solid {
            theme.chip_bg
        } else {
            theme.glass_btn_bg
        };
        let glass_surface_hover = if is_solid {
            theme.row_hover_bg
        } else {
            theme.glass_btn_hover_bg
        };
        let glass_surface_rim = if is_solid {
            theme.divider
        } else {
            theme.glass_btn_rim
        };

        let search_fh_pill = self.search_input.read(cx).focus_handle(cx);
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(7.0))
            .px(px(12.0))
            .pt(px(2.0))
            .pb(px(4.0))
            // Borderless Search Pill
            .child(
                div()
                    .id("search-pill")
                    .cursor_text()
                    .flex_1()
                    .min_w_0()
                    .h(px(32.0))
                    .pl(px(10.0))
                    .pr(px(4.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(theme.input_bg)
                    .when(search_focused, |el| el.shadow(theme.focus_shadow()))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        window.focus(&search_fh_pill, cx);
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(
                        Icon::Search,
                        13.5,
                        if search_focused {
                            theme.accent
                        } else {
                            theme.text_tertiary
                        },
                    ))
                    .child(div().flex_1().min_w_0().child(self.search_input.clone()))
                    .when(show_literal_toggle, |el| {
                        let tip_key = if search_literal_mode {
                            TextKey::SearchLiteralModeTooltipOn
                        } else {
                            TextKey::SearchLiteralModeTooltipOff
                        };
                        el.child(
                            div()
                                .id("search-literal-toggle")
                                .cursor_pointer()
                                .flex_shrink_0()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(if search_literal_mode {
                                    theme.accent_solid
                                } else {
                                    theme.chip_bg
                                })
                                .hover(|s| {
                                    if search_literal_mode {
                                        s.opacity(0.90)
                                    } else {
                                        s.bg(theme.row_hover_bg)
                                    }
                                })
                                .text_size(px(10.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(if search_literal_mode {
                                    theme.text_on_accent
                                } else {
                                    theme.text_secondary
                                })
                                .tooltip(move |_, cx| simple_tooltip(t(locale, tip_key), theme, cx))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    cx.stop_propagation();
                                    ws_literal.update(cx, |ws, cx| {
                                        ws.toggle_search_literal_mode(cx);
                                    });
                                })
                                .child(t(locale, TextKey::SearchLiteralModeBadge)),
                        )
                    })
                    .when(search_non_empty, |el| {
                        el.child(
                            div()
                                .id("search-clear-btn")
                                .cursor_pointer()
                                .flex_shrink_0()
                                .size(px(24.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .tooltip(move |_, cx| {
                                    simple_tooltip(t(locale, TextKey::SearchClear), theme, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.search_input.update(cx, |i, cx| i.clear(window, cx));
                                        this.focus_list(window, cx);
                                    }),
                                )
                                .child(
                                    div()
                                        .size(px(18.0))
                                        .rounded_full()
                                        .bg(theme.chip_bg)
                                        .hover(|s| s.bg(theme.row_hover_bg))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(Icon::Close, 10.5, theme.text_secondary)),
                                ),
                        )
                    }),
            )
            // Source Filter Pill (max_w 144px so English "All Sources" never truncates)
            .child(
                div()
                    .id("source-filter-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(32.0))
                    .max_w(px(144.0))
                    .rounded(px(RADIUS_ROW))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .bg(if source_active {
                        theme.accent_solid
                    } else {
                        glass_surface_bg
                    })
                    .border_1()
                    .border_color(if source_active {
                        theme.accent_solid
                    } else {
                        glass_surface_rim
                    })
                    .when(!is_solid, |el| el.shadow(theme.control_lift_shadow()))
                    .hover(|s| {
                        if source_active {
                            s.opacity(0.92)
                        } else {
                            s.bg(glass_surface_hover)
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.pressed_topbar_btn = Some("source-filter-btn");
                            if matches!(this.overlay, ActiveOverlay::SourceDropdown) {
                                this.close_overlay_and_refocus(window, cx);
                            } else {
                                this.source_search_input
                                    .update(cx, |inp, cx| inp.clear(window, cx));
                                this.set_overlay(ActiveOverlay::SourceDropdown, Some(window), cx);
                                let h = this.source_search_input.focus_handle(cx);
                                window.focus(&h, cx);
                            }
                        }),
                    )
                    .child(icon(
                        Icon::Filter,
                        12.0,
                        if source_active {
                            theme.text_on_accent
                        } else {
                            theme.text_secondary
                        },
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(if source_active {
                                theme.text_on_accent
                            } else {
                                theme.text_primary
                            })
                            .child(source_label),
                    )
                    .child(icon(
                        Icon::ChevronDown,
                        11.0,
                        if source_active {
                            theme.text_on_accent
                        } else {
                            theme.text_tertiary
                        },
                    ))
                    .with_spring(
                        "topbar-src-press",
                        SpringAnimation::new(btn_spring).to(if src_pressed { 1.0 } else { 0.0 }),
                        move |el, p| {
                            let pad_x = if reduce_motion { 10.0 } else { 10.0 - p * 1.5 };
                            el.px(px(pad_x))
                        },
                    ),
            )
            // Optional M7 Screenshot Trigger Icon Button (only when host wired capture callback)
            .when_some(start_shot_cb, |el, shot_cb| {
                let sc_tip = start_shot_sc.clone();
                el.child(
                    div()
                        .id("start-screenshot-btn")
                        .group("start-screenshot-btn-grp")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .size(px(32.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .tooltip(move |_, cx| {
                            simple_tooltip_with_shortcut(
                                t(locale, TextKey::CmdStartScreenshot),
                                sc_tip.clone(),
                                theme,
                                cx,
                            )
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.pressed_topbar_btn = Some("start-screenshot-btn");
                                cx.notify();
                            }),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.pressed_topbar_btn = None;
                            this.release_panel_images(window, cx);
                            shot_cb(Some(window), cx);
                        }))
                        .child(
                            div()
                                .id("start-screenshot-btn-face")
                                .rounded_full()
                                .bg(glass_surface_bg)
                                .border_1()
                                .border_color(glass_surface_rim)
                                .when(!is_solid, |el| el.shadow(theme.control_lift_shadow()))
                                .group_hover("start-screenshot-btn-grp", |s| {
                                    s.bg(glass_surface_hover)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(Icon::Crop, 14.0, theme.text_secondary))
                                .with_spring(
                                    "topbar-shot-press",
                                    SpringAnimation::new(btn_spring).to(if shot_pressed {
                                        1.0
                                    } else {
                                        0.0
                                    }),
                                    move |el, p| {
                                        let s = if reduce_motion {
                                            32.0
                                        } else {
                                            (32.0 - p * 3.5).max(26.0)
                                        };
                                        el.size(px(s))
                                    },
                                ),
                        ),
                )
            })
            // Pin Window Icon Button
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("pin-window-btn")
                            .cursor_pointer()
                            .rounded_full()
                            .bg(if pinned_window {
                                theme.accent_solid
                            } else {
                                glass_surface_bg
                            })
                            .border_1()
                            .border_color(if pinned_window {
                                theme.accent_solid
                            } else {
                                glass_surface_rim
                            })
                            .when(!is_solid, |el| el.shadow(theme.control_lift_shadow()))
                            .hover(|s| {
                                if pinned_window {
                                    s.opacity(0.92)
                                } else {
                                    s.bg(glass_surface_hover)
                                }
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(move |_, cx| simple_tooltip(t(locale, pin_tip), theme, cx))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.pressed_topbar_btn = Some("pin-window-btn");
                                    ws_pin.update(cx, |ws, cx| {
                                        ws.update_setting(
                                            |s| s.pinned_window = !s.pinned_window,
                                            false,
                                            cx,
                                        );
                                    });
                                    cx.notify();
                                }),
                            )
                            .child(icon(
                                if pinned_window {
                                    Icon::PinFilled
                                } else {
                                    Icon::Pin
                                },
                                14.0,
                                if pinned_window {
                                    theme.text_on_accent
                                } else {
                                    theme.text_secondary
                                },
                            ))
                            .with_spring(
                                "topbar-pin-press",
                                SpringAnimation::new(btn_spring).to(if pin_pressed {
                                    1.0
                                } else {
                                    0.0
                                }),
                                move |el, p| {
                                    let s = if reduce_motion {
                                        32.0
                                    } else {
                                        (32.0 - p * 3.5).max(26.0)
                                    };
                                    el.size(px(s))
                                },
                            ),
                    ),
            )
            // Settings Icon Button
            .child(
                div()
                    .id("open-settings-btn")
                    .group("open-settings-btn-grp")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .tooltip(move |_, cx| {
                        simple_tooltip_with_shortcut(
                            t(locale, TextKey::CmdOpenSettings),
                            settings_sc,
                            theme,
                            cx,
                        )
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.pressed_topbar_btn = Some("open-settings-btn");
                            cx.notify();
                        }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.pressed_topbar_btn = None;
                        request_open_settings_at(&ws_set, None, cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("open-settings-btn-face")
                            .rounded_full()
                            .bg(glass_surface_bg)
                            .border_1()
                            .border_color(glass_surface_rim)
                            .when(!is_solid, |el| el.shadow(theme.control_lift_shadow()))
                            .group_hover("open-settings-btn-grp", |s| s.bg(glass_surface_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::Settings, 14.0, theme.text_secondary))
                            .with_spring(
                                "topbar-settings-press",
                                SpringAnimation::new(btn_spring).to(if set_pressed {
                                    1.0
                                } else {
                                    0.0
                                }),
                                move |el, p| {
                                    let s = if reduce_motion {
                                        32.0
                                    } else {
                                        (32.0 - p * 3.5).max(26.0)
                                    };
                                    el.size(px(s))
                                },
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_category_bar(
        &mut self,
        glass_settings: GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (active_cat, custom_cats, capture_excluded) = {
            let ws = self.workspace.read(cx);
            (
                ws.category.clone(),
                ws.custom_categories.clone(),
                ws.panel_capture_excluded,
            )
        };
        let is_solid = glass_settings.engine == GlassEngine::Solid;
        let is_glass = !is_solid;
        let reduce_motion = snipark_platform::prefers_reduced_motion();
        let palette = GlassControlPalette::resolve(theme.is_dark, is_glass);

        let mut tabs: Vec<(String, String, Option<String>, CategoryFilter)> =
            SystemCategory::ORDERED
                .iter()
                .copied()
                .map(|sc| {
                    let key = match sc {
                        SystemCategory::All => TextKey::CatAll,
                        SystemCategory::Favorites => TextKey::CatFavorites,
                        SystemCategory::Text => TextKey::CatText,
                        SystemCategory::Image => TextKey::CatImage,
                        SystemCategory::Link => TextKey::CatLink,
                        SystemCategory::File => TextKey::CatFile,
                        SystemCategory::Code => TextKey::CatCode,
                    };
                    (
                        sc.id().to_string(),
                        t(locale, key).to_string(),
                        None,
                        CategoryFilter::System(sc),
                    )
                })
                .collect();

        for cat in custom_cats {
            if !cat.hidden {
                tabs.push((
                    cat.id.clone(),
                    cat.name.clone(),
                    Some(cat.color_hex.clone()),
                    CategoryFilter::Custom(cat.id),
                ));
            }
        }

        let active_idx = tabs
            .iter()
            .position(|(_, _, _, f)| *f == active_cat)
            .unwrap_or(0);
        let tab_count = tabs.len();
        let all_filters: Vec<CategoryFilter> = tabs.iter().map(|(_, _, _, f)| f.clone()).collect();

        let is_dragging = self.cat_drag.is_some();
        let highlighted_idx = self
            .cat_drag
            .as_ref()
            .map(|d| d.hover_idx)
            .unwrap_or(active_idx);

        let hovered_accent = tabs
            .get(highlighted_idx)
            .and_then(|(_, _, color_hex, _)| color_hex.as_deref())
            .map(|hex| hsla_to_rgb_u8(theme.parse_hex_or_accent(hex)));

        let hide_rest_pill = self
            .cat_drag
            .as_ref()
            .is_some_and(|d| d.lens.should_hide_resting_pill(is_glass));

        let lens_overlay: Option<(Arc<RenderImage>, f32, f32, bool)> =
            if is_glass && let Some(drag) = self.cat_drag.as_mut() {
                let lens_w = (drag.pill_w + 10.0).max(38.0);
                let pill_cx_inner = drag.pill_x + drag.pill_w * 0.5;
                let center_x_in_track = pill_cx_inner + (drag.inner_origin_x - drag.track_origin_x);
                let has_strip = drag.lens.strip.is_some();
                drag.lens
                    .resolve_segmented_droplet(
                        LensSpec {
                            track_w: 0.0,
                            track_h: 0.0,
                            center_x: center_x_in_track,
                            center_y: CAT_TRACK_HEIGHT * 0.5,
                            lens_w,
                            lens_h: CAT_LENS_HEIGHT,
                            is_dark: theme.is_dark,
                            accent_rgb: hovered_accent,
                            settings: glass_settings,
                            center_magnify: true,
                        },
                        Some(window),
                        cx,
                    )
                    .map(|img| (img, pill_cx_inner, lens_w, has_strip))
            } else {
                None
            };

        let layout_snapshot = self.cat_layout.borrow().clone();
        let pill_geometry: Option<(f32, f32)> = if let Some(ref drag) = self.cat_drag {
            Some((drag.pill_x, drag.pill_w))
        } else if layout_snapshot.tab_rects.len() == tab_count {
            layout_snapshot
                .tab_rects
                .get(active_idx)
                .map(|m| (m.left, m.width))
        } else {
            None
        };
        let has_slider = pill_geometry.is_some();

        let layout_track = self.cat_layout.clone();
        let track_pad = CAT_TRACK_PAD;
        let tab_len_for_canvas = tab_count;

        let mut track_inner = div()
            .relative()
            .h(px(CAT_PILL_HEIGHT))
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(
                canvas(
                    move |bounds: Bounds<Pixels>, _, _| bounds,
                    move |bounds, _, _, _| {
                        let mut st = layout_track.borrow_mut();
                        st.inner_origin_x = bounds.origin.x.as_f32();
                        st.inner_origin_y = bounds.origin.y.as_f32();
                        st.total_w = bounds.size.width.as_f32();
                        if st.tab_rects.len() != tab_len_for_canvas {
                            st.tab_rects
                                .resize(tab_len_for_canvas, TrackPillMetric::default());
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );

        if let Some((pill_x, pill_w)) = pill_geometry {
            track_inner = track_inner.child(glass_resting_pill(RestingPillSpec {
                id_prefix: "cat-rest",
                x: pill_x,
                width: pill_w,
                height: CAT_PILL_HEIGHT,
                top_offset: 0.0,
                dragging: is_dragging,
                hide_when_dragging: hide_rest_pill,
                palette: &palette,
            }));
        }

        if let Some((ref lens_img, cx_inner, lens_w, false)) = lens_overlay {
            track_inner = track_inner.child(render_behind_text_glass_capsule(
                "cat-lens-capsule",
                lens_img.clone(),
                cx_inner,
                CAT_PILL_HEIGHT,
                lens_w,
                CAT_LENS_HEIGHT,
                reduce_motion,
            ));
        }

        for (idx, (id, label, color_hex, _filter)) in tabs.into_iter().enumerate() {
            let active = idx == highlighted_idx;
            let layout_tab = self.cat_layout.clone();
            let filters_clone = all_filters.clone();
            let is_custom = color_hex.is_some();

            track_inner = track_inner.child(
                div()
                    .id(gpui::SharedString::from(format!("cat-{id}")))
                    .relative()
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(CAT_PILL_HEIGHT))
                    .px(px(10.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .bg(if active && !has_slider && !hide_rest_pill {
                        palette.pill_bg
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
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let layout = this.cat_layout.borrow().clone();
                            if layout.tab_rects.len() == filters_clone.len()
                                && let Some(rect) = layout.tab_rects.get(idx).copied()
                            {
                                this.next_cat_drag_id = this.next_cat_drag_id.wrapping_add(1);
                                let drag_id = this.next_cat_drag_id;

                                let raw_l = layout.inner_origin_x - track_pad;
                                let raw_r = layout.inner_origin_x + layout.total_w + track_pad;
                                let strip_bounds = this.cat_scroll.bounds();
                                let (track_l, track_w) = if strip_bounds.size.width.as_f32() > 1.0 {
                                    let clamped_l = raw_l.max(strip_bounds.left().as_f32());
                                    let clamped_r = raw_r.min(strip_bounds.right().as_f32());
                                    (clamped_l, (clamped_r - clamped_l).max(16.0))
                                } else {
                                    (raw_l, (raw_r - raw_l).max(16.0))
                                };
                                let track_rect = Rect::new(
                                    track_l,
                                    layout.inner_origin_y - track_pad,
                                    track_w,
                                    CAT_TRACK_HEIGHT,
                                );

                                this.clear_cat_drag(Some(window), cx);
                                let lens = StripLensSession::begin_capture(
                                    StripCaptureParams {
                                        epoch: drag_id,
                                        track_rect,
                                        pad: CAT_STRIP_CAPTURE_PAD,
                                        shadow_pad_logical: 0.0,
                                        capture_excluded,
                                        is_glass,
                                    },
                                    window,
                                    cx,
                                    move |view, ep, captured, cx| {
                                        if let Some(d) = view.cat_drag.as_mut()
                                            && d.lens.complete_capture(ep, captured)
                                        {
                                            cx.notify();
                                        }
                                    },
                                );
                                this.cat_drag = Some(ActiveCategoryDrag {
                                    inner_origin_x: layout.inner_origin_x,
                                    track_origin_x: track_l,
                                    total_w: layout.total_w,
                                    rects: layout.tab_rects,
                                    filters: filters_clone.clone(),
                                    initial_idx: idx,
                                    hover_idx: idx,
                                    pill_x: rect.left,
                                    pill_w: rect.width,
                                    start_x: ev.position.x.as_f32(),
                                    moved: false,
                                    lens,
                                });
                                cx.notify();
                            } else if let Some(filter) = filters_clone.get(idx).cloned() {
                                this.workspace
                                    .update(cx, |ws, cx| ws.select_category(filter, cx));
                            }
                        }),
                    )
                    .child(
                        canvas(
                            move |bounds: Bounds<Pixels>, _, _| bounds,
                            move |bounds, _, _, _| {
                                let mut st = layout_tab.borrow_mut();
                                if idx < st.tab_rects.len() {
                                    st.tab_rects[idx] = TrackPillMetric {
                                        left: (bounds.origin.x.as_f32() - st.inner_origin_x)
                                            .max(0.0),
                                        width: bounds.size.width.as_f32().max(24.0),
                                    };
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .when_some(color_hex, |el, hex| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .size(px(6.0))
                                .rounded_full()
                                .bg(theme.parse_hex_or_accent(&hex)),
                        )
                    })
                    .child(
                        div()
                            .when(is_custom, |el| el.max_w(px(120.0)).truncate())
                            .child(label),
                    ),
            );
        }

        if let Some((ref lens_img, cx_inner, lens_w, true)) = lens_overlay {
            track_inner = track_inner.child(render_snell_lens_overlay(
                "cat-lens-snell",
                lens_img.clone(),
                cx_inner,
                CAT_PILL_HEIGHT,
                lens_w,
                CAT_LENS_HEIGHT,
                reduce_motion,
            ));
        }

        let track = div()
            .flex_shrink_0()
            .h(px(CAT_TRACK_HEIGHT))
            .p(px(CAT_TRACK_PAD))
            .rounded_full()
            .bg(palette.track_bg)
            .flex()
            .items_center()
            .child(track_inner);

        let max_scroll_x = self.cat_scroll.max_offset().x.as_f32().max(0.0);
        let has_overflow = max_scroll_x > 2.0;
        let mut cur_scroll_x = self.cat_scroll.offset().x.as_f32();
        if !is_dragging && self.last_scrolled_cat_idx != Some(active_idx) {
            let viewport_w = self.cat_scroll.bounds().size.width.as_f32();
            if has_overflow
                && viewport_w > 1.0
                && let Some(metric) = layout_snapshot.tab_rects.get(active_idx)
            {
                let item_left = metric.left + CAT_TRACK_PAD;
                let item_right = item_left + metric.width;
                let vis_left = -cur_scroll_x;
                let vis_right = vis_left + viewport_w;
                let pad = 8.0;
                let next_scroll_x = if item_left < vis_left + pad {
                    -(item_left - pad).max(0.0).min(max_scroll_x)
                } else if item_right > vis_right - pad {
                    -(item_right - viewport_w + pad).max(0.0).min(max_scroll_x)
                } else {
                    cur_scroll_x
                };
                if (next_scroll_x - cur_scroll_x).abs() > 0.5 {
                    cur_scroll_x = next_scroll_x;
                    self.cat_scroll
                        .set_offset(gpui::point(px(next_scroll_x), px(0.0)));
                }
                self.last_scrolled_cat_idx = Some(active_idx);
            }
        }

        let can_scroll_left = has_overflow && -cur_scroll_x > 1.0;
        let can_scroll_right = has_overflow && -cur_scroll_x < max_scroll_x - 1.0;

        let scroll_btn =
            |id: &'static str, ico: Icon, enabled: bool, delta_x: f32, cx: &mut Context<Self>| {
                div()
                    .id(id)
                    .flex_shrink_0()
                    .size(px(28.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.chip_bg)
                    .border_1()
                    .border_color(if is_solid {
                        theme.divider
                    } else {
                        theme.glass_btn_rim
                    })
                    .opacity(if enabled { 1.0 } else { 0.35 })
                    .when(enabled, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let cur = this.cat_scroll.offset().x.as_f32();
                                    let max_x = this.cat_scroll.max_offset().x.as_f32().max(0.0);
                                    let next = (cur + delta_x).clamp(-max_x, 0.0);
                                    this.cat_scroll.set_offset(gpui::point(px(next), px(0.0)));
                                    cx.notify();
                                }),
                            )
                    })
                    .child(icon(ico, 13.0, theme.text_secondary))
            };

        let left_btn = has_overflow.then(|| {
            scroll_btn(
                "cat-scroll-left",
                Icon::ChevronLeft,
                can_scroll_left,
                160.0,
                cx,
            )
        });
        let right_btn = has_overflow.then(|| {
            scroll_btn(
                "cat-scroll-right",
                Icon::ChevronRight,
                can_scroll_right,
                -160.0,
                cx,
            )
        });

        div()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(12.0))
            .pt(px(6.0))
            .pb(px(7.0))
            .when_some(left_btn, |el, btn| el.child(btn))
            .child(
                div()
                    .id("category-strip")
                    .flex_1()
                    .min_w_0()
                    .py(px(1.0))
                    .flex()
                    .items_center()
                    .overflow_x_scroll()
                    .track_scroll(&self.cat_scroll)
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                        let max_x = this.cat_scroll.max_offset().x.as_f32().max(0.0);
                        if max_x <= 1.0 {
                            return;
                        }
                        let delta = ev.delta.pixel_delta(px(28.0));
                        if delta.x.as_f32().abs() < 0.5 && delta.y.as_f32().abs() > 0.1 {
                            let cur = this.cat_scroll.offset().x.as_f32();
                            let next = (cur + delta.y.as_f32()).clamp(-max_x, 0.0);
                            if (next - cur).abs() > 0.2 {
                                this.cat_scroll.set_offset(gpui::point(px(next), px(0.0)));
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }
                    }))
                    .child(track),
            )
            .when_some(right_btn, |el, btn| el.child(btn))
            .into_any_element()
    }

    fn render_list(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (count, has_search_or_src, category, fav_shortcut) = {
            let ws = self.workspace.read(cx);
            let fav_sc = ws
                .keybindings
                .primary_label(&CommandId::ToggleFavorite)
                .map(|s| format_keycap_label(&s))
                .unwrap_or_else(|| {
                    if snipark_platform::is_macos() {
                        "⌘D".into()
                    } else {
                        "Ctrl+D".into()
                    }
                });
            (
                ws.entries.len(),
                !ws.search_query.is_empty()
                    || ws.source_filter != SourceFilter::All
                    || ws.device_filter.is_some(),
                ws.category.clone(),
                fav_sc,
            )
        };

        if count == 0 {
            let in_custom_or_subset_cat = category != CategoryFilter::System(SystemCategory::All);
            let (ico, title, hint, show_clear) = if has_search_or_src {
                (
                    Icon::Search,
                    t(locale, TextKey::EmptySearchTitle).to_string(),
                    t(locale, TextKey::EmptySearchHint).to_string(),
                    true,
                )
            } else if in_custom_or_subset_cat {
                let cat_hint = if category == CategoryFilter::System(SystemCategory::Favorites) {
                    t_args(
                        locale,
                        TextKey::EmptyFavoritesHint,
                        &[("shortcut", &fav_shortcut)],
                    )
                } else {
                    t(locale, TextKey::EmptyCategoryHint).to_string()
                };
                (
                    Icon::Tag,
                    t(locale, TextKey::EmptyCategoryTitle).to_string(),
                    cat_hint,
                    true,
                )
            } else {
                (
                    Icon::Clipboard,
                    t(locale, TextKey::EmptyHistoryTitle).to_string(),
                    t(locale, TextKey::EmptyHistoryHint).to_string(),
                    false,
                )
            };

            let view_clear = cx.entity().downgrade();
            return div()
                .flex_1()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .px(px(28.0))
                .child(
                    div()
                        .size(px(40.0))
                        .rounded(px(12.0))
                        .bg(theme.chip_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(ico, 18.0, theme.text_tertiary)),
                )
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(theme.text_tertiary)
                        .text_center()
                        .child(hint),
                )
                .when(show_clear, |el| {
                    el.child(subtle_button(
                        "empty-clear-filters",
                        t(locale, TextKey::FilterClearAll),
                        true,
                        Some(Icon::Close),
                        Some(theme.border),
                        theme,
                        move |window, cx| {
                            let _ = view_clear.update(cx, |this, cx| {
                                this.search_input.update(cx, |i, cx| i.clear(window, cx));
                                this.workspace.update(cx, |ws, cx| ws.clear_filters(cx));
                                this.focus_list(window, cx);
                            });
                        },
                    ))
                })
                .into_any_element();
        }

        let ws_for_list = self.workspace.clone();
        let panel_entity = cx.entity();
        uniform_list("clipboard-entries", count, move |range, _window, cx| {
            let ws = ws_for_list.read(cx);
            let sel_idx = ws.selected_index;
            let row_h = ws.settings.row_height.clamp(36.0, 64.0);
            range
                .filter_map(|ix| {
                    let entry = ws.entries.get(ix)?;
                    let quick_index = (ix < 9).then_some(ix + 1);
                    Some(render_entry_row(EntryRowProps {
                        ix,
                        entry,
                        selected: ix == sel_idx,
                        row_h,
                        quick_index,
                        source_filter: &ws.source_filter,
                        local_device_id: ws.local_device_id.as_deref(),
                        theme,
                        locale,
                        workspace: ws_for_list.clone(),
                        panel: panel_entity.clone(),
                    }))
                })
                .collect()
        })
        .flex_1()
        .w_full()
        .px(px(6.0))
        .track_scroll(&self.list_scroll)
        .into_any_element()
    }

    fn render_footer(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (
            has_entries,
            can_translate_selected,
            in_translated,
            panel_w,
            paste_key,
            trans_key,
            plain_key,
        ) = {
            let ws = self.workspace.read(cx);
            let is_macos = snipark_platform::is_macos();
            let can_trans = ws.selected_entry().is_some_and(|e| {
                matches!(
                    e.kind,
                    ContentKind::Text | ContentKind::Code | ContentKind::Link
                ) || (e.kind == ContentKind::Image
                    && e.ocr_text
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty()))
            });
            let paste = ws
                .keybindings
                .primary_label(&CommandId::PasteSelected)
                .unwrap_or_else(|| "Enter".into());
            let trans = ws
                .keybindings
                .primary_label(&CommandId::TranslateToggle)
                .unwrap_or_else(|| {
                    if is_macos {
                        "⌘T".into()
                    } else {
                        "Ctrl+T".into()
                    }
                });
            let plain = ws
                .keybindings
                .primary_label(&CommandId::PastePlainText)
                .unwrap_or_else(|| {
                    if is_macos {
                        "⇧↩".into()
                    } else {
                        "Shift+Enter".into()
                    }
                });
            (
                !ws.entries.is_empty(),
                can_trans,
                matches!(
                    ws.translation.state(),
                    TranslationViewState::Translated { .. }
                ),
                ws.panel_bounds.size.width,
                format_keycap_label(&paste),
                format_keycap_label(&trans),
                format_keycap_label(&plain),
            )
        };

        let keycap = |k: &str| {
            div()
                .flex_shrink_0()
                .px(px(5.0))
                .py(px(1.5))
                .rounded(px(4.0))
                .bg(theme.keycap_bg)
                .font_family("monospace")
                .text_size(px(10.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .child(k.to_string())
        };

        let hint_item = |k: String, label: String| {
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(4.0))
                .whitespace_nowrap()
                .child(keycap(&k))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_tertiary)
                        .child(label),
                )
        };

        let strip_key = |formatted: String, k: &str| -> String {
            formatted
                .strip_prefix(k)
                .unwrap_or(&formatted)
                .trim()
                .to_string()
        };

        let mut hints = div().flex().items_center().gap(px(12.0)).overflow_hidden();

        if !has_entries {
            // Empty list: only Esc Close is actionable
        } else if in_translated {
            let paste_tr = strip_key(
                t_args(
                    locale,
                    TextKey::FooterPasteTranslated,
                    &[("key", &paste_key)],
                ),
                &paste_key,
            );
            let orig_raw = t(locale, TextKey::FooterReturnOriginal);
            let orig_lbl = orig_raw
                .strip_prefix("Esc ")
                .unwrap_or(orig_raw)
                .to_string();
            hints = hints
                .child(hint_item(paste_key, paste_tr))
                .child(hint_item("Esc".into(), orig_lbl));
        } else {
            let paste_lbl = strip_key(
                t_args(locale, TextKey::FooterPaste, &[("key", &paste_key)]),
                &paste_key,
            );
            hints = hints.child(hint_item(paste_key, paste_lbl));
            if can_translate_selected {
                let trans_lbl = strip_key(
                    t_args(locale, TextKey::FooterTranslate, &[("key", &trans_key)]),
                    &trans_key,
                );
                hints = hints.child(hint_item(trans_key, trans_lbl));
                if panel_w >= 440.0 {
                    let plain_lbl = strip_key(
                        t_args(locale, TextKey::FooterPlainPaste, &[("key", &plain_key)]),
                        &plain_key,
                    );
                    hints = hints.child(hint_item(plain_key, plain_lbl));
                }
            }
        }

        let esc_raw = t(locale, TextKey::FooterClose);
        let esc_lbl = esc_raw.strip_prefix("Esc ").unwrap_or(esc_raw).to_string();

        attach_window_drag(
            div()
                .flex_shrink_0()
                .h(px(36.0))
                .px(px(14.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(hints)
                .child(hint_item("Esc".into(), esc_lbl)),
        )
        .into_any_element()
    }
}

impl Focusable for MainPanelView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MainPanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sel_idx_opt = {
            let ws = self.workspace.read(cx);
            (!ws.entries.is_empty()).then_some(ws.selected_index)
        };
        if sel_idx_opt != self.last_scrolled_selected_idx {
            if let Some(idx) = sel_idx_opt {
                self.list_scroll
                    .scroll_to_item(idx, ScrollStrategy::Nearest);
            }
            self.last_scrolled_selected_idx = sel_idx_opt;
        }
        self.sync_list_scroll_top(cx);

        let (
            theme_mode,
            locale,
            is_paused,
            show_onboarding,
            toast,
            show_embedded_preview,
            embedded_preview_w,
            hide_preview,
            selected,
            translation_state,
            translation_target_language,
            force_load_id,
            data_dir,
            toggle_hotkey,
            undo_hotkey,
            glass_settings,
            panel_glass_image,
            resolved_dark,
            has_backdrop,
            panel_open_anchor,
            panel_revealed_epoch,
            opening_panel,
            json_preview_mode,
            frequent_phrases,
            show_frequent_bar,
        ) = {
            let ws = self.workspace.read(cx);
            let embedded = ws.settings.preview_mode == PreviewDisplayMode::Embedded
                || (ws.settings.preview_mode == PreviewDisplayMode::FloatingBubble
                    && ws.preview_side == PlacementSide::Embedded);
            let is_macos = snipark_platform::is_macos();
            let toggle = ws
                .keybindings
                .primary_label(&CommandId::TogglePanel)
                .unwrap_or_else(|| {
                    if is_macos {
                        "⌃`".into()
                    } else {
                        "Ctrl+`".into()
                    }
                });
            let undo = ws
                .keybindings
                .primary_label(&CommandId::UndoDelete)
                .unwrap_or_else(|| {
                    if is_macos {
                        "⌘Z".into()
                    } else {
                        "Ctrl+Z".into()
                    }
                });
            let show_freq = ws.settings.show_frequent_phrases
                && ws.search_query.is_empty()
                && !ws.frequent_phrases.is_empty();
            (
                ws.settings.theme,
                ws.locale,
                ws.is_paused(),
                !ws.settings.onboarding_completed,
                ws.toast.clone(),
                embedded,
                ws.settings.preview_width,
                ws.settings.privacy.hide_preview_content,
                ws.selected_entry().cloned(),
                ws.translation.state().clone(),
                ws.settings.translation.target_language,
                ws.force_load_large_image_id.clone(),
                ws.data_dir.clone(),
                format_keycap_label(&toggle),
                format_keycap_label(&undo),
                ws.settings.glass,
                ws.panel_glass_image.clone(),
                ws.resolved_dark,
                ws.has_panel_backdrop(),
                ws.panel_open_anchor,
                ws.panel_revealed_epoch,
                ws.opening_panel,
                ws.json_preview_mode,
                if show_freq {
                    ws.frequent_phrases.clone()
                } else {
                    Vec::new()
                },
                show_freq,
            )
        };

        let is_solid = glass_settings.engine == GlassEngine::Solid;
        let reduce_motion = snipark_platform::prefers_reduced_motion();
        let theme = if !is_solid && (panel_glass_image.is_some() || has_backdrop) {
            if resolved_dark {
                ThemeTokens::dark()
            } else {
                ThemeTokens::light()
            }
        } else {
            ThemeTokens::resolve(theme_mode, window.appearance())
        };
        let has_optical_backing =
            panel_glass_image.is_some() || snipark_platform::has_native_liquid_glass();
        let surface_bg = theme.floating_surface_bg(glass_settings.engine, has_optical_backing);

        let ws_onb_ok = self.workspace.clone();
        let ws_onb_priv = self.workspace.clone();
        let ws_resume = self.workspace.clone();
        let ws_undo = self.workspace.clone();
        let ws_dismiss_toast = self.workspace.clone();

        let top_bar = self.render_top_bar(glass_settings, theme, locale, window, cx);
        let category_bar = self.render_category_bar(glass_settings, theme, locale, window, cx);
        let list_body = self.render_list(theme, locale, cx);
        let footer = self.render_footer(theme, locale, cx);
        let overlay = self.render_overlay(glass_settings, theme, locale, cx);

        let mut card = div()
            .id("main-panel-card")
            .relative()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_dismiss_action))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(Self::handle_pointer_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_pointer_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::handle_pointer_up))
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(RADIUS_PANEL))
            .overflow_hidden()
            .bg(surface_bg)
            .when(is_solid, |el| el.border_1().border_color(theme.border))
            // Subtle top drag handle pill
            .child(attach_window_drag(
                div()
                    .flex_shrink_0()
                    .h(px(14.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(34.0))
                            .h(px(3.5))
                            .rounded_full()
                            .bg(theme.text_muted.opacity(0.45)),
                    ),
            ))
            .child(top_bar)
            .child(category_bar);

        if show_frequent_bar {
            let mut strip = div()
                .id("frequent-phrases-strip")
                .flex_shrink_0()
                .w_full()
                .px(px(12.0))
                .pb(px(5.0))
                .flex()
                .items_center()
                .gap(px(5.0))
                .overflow_x_scroll()
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .text_size(px(10.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_tertiary)
                        .child(icon(Icon::Sparkles, 10.5, theme.accent))
                        .child(t(locale, TextKey::FrequentPhrasesLabel)),
                );
            for (idx, phrase) in frequent_phrases.into_iter().enumerate() {
                let ws_copy = self.workspace.clone();
                let copy_text = phrase.text.clone();
                let label: String = phrase
                    .summary
                    .chars()
                    .take(18)
                    .collect::<String>()
                    .trim()
                    .to_string();
                let count_str = phrase.copy_count.to_string();
                let tip = t_args(
                    locale,
                    TextKey::FrequentPhraseTooltip,
                    &[("count", &count_str)],
                );
                strip = strip.child(
                    div()
                        .id(("freq-phrase-chip", idx))
                        .cursor_pointer()
                        .flex_shrink_0()
                        .max_w(px(138.0))
                        .px(px(7.0))
                        .py(px(2.5))
                        .rounded(px(RADIUS_CHIP))
                        .bg(theme.chip_bg)
                        .hover(|s| s.bg(theme.row_hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .tooltip(move |_, cx| simple_tooltip(tip.clone(), theme, cx))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            let val = copy_text.clone();
                            let toast = t(locale, TextKey::ToastCopiedOnly).to_string();
                            ws_copy.update(cx, |ws, cx| ws.copy_direct_value(&val, toast, cx));
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(theme.text_primary)
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family("monospace")
                                .text_size(px(9.5))
                                .text_color(theme.text_tertiary)
                                .child(format!("×{count_str}")),
                        ),
                );
            }
            card = card.child(strip);
        }

        if show_onboarding {
            card = card.child(
                div()
                    .flex_shrink_0()
                    .mx(px(12.0))
                    .mb(px(6.0))
                    .p(px(10.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(theme.accent_soft)
                    .border_1()
                    .border_color(theme.accent.opacity(0.25))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(t(locale, TextKey::OnboardingTitle)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(17.0))
                            .text_color(theme.text_secondary)
                            .child(t_args(
                                locale,
                                TextKey::OnboardingBody,
                                &[("hotkey", &toggle_hotkey)],
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(solid_button(
                                "onb-got-it",
                                t(locale, TextKey::OnboardingDismiss),
                                SolidButtonTone::Primary,
                                true,
                                None,
                                theme,
                                move |_, cx| {
                                    ws_onb_ok.update(cx, |ws, cx| {
                                        ws.update_setting(
                                            |s| s.onboarding_completed = true,
                                            false,
                                            cx,
                                        );
                                    });
                                },
                            ))
                            .child(subtle_button(
                                "onb-privacy",
                                t(locale, TextKey::OnboardingPrivacyBtn),
                                true,
                                Some(Icon::Shield),
                                None,
                                theme,
                                move |_, cx| {
                                    ws_onb_priv.update(cx, |ws, cx| {
                                        ws.update_setting(
                                            |s| s.onboarding_completed = true,
                                            false,
                                            cx,
                                        );
                                    });
                                    request_open_settings_at(
                                        &ws_onb_priv,
                                        Some(SettingsTab::Privacy),
                                        cx,
                                    );
                                },
                            )),
                    ),
            );
        }

        if is_paused {
            card = card.child(
                div()
                    .flex_shrink_0()
                    .mx(px(12.0))
                    .mb(px(6.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(theme.warning_soft)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(icon(Icon::Pause, 12.5, theme.warning))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.warning)
                                    .child(t(locale, TextKey::PausedBannerTitle)),
                            ),
                    )
                    .child(subtle_button(
                        "banner-resume-btn",
                        t(locale, TextKey::PausedBannerResume),
                        true,
                        Some(Icon::Play),
                        None,
                        theme,
                        move |_, cx| {
                            ws_resume.update(cx, |ws, cx| {
                                let _ = ws.service.resume_capture();
                                ws.settings = ws.service.settings();
                                ws.request_tray_refresh();
                                ws.notify_config_refreshed(cx);
                                cx.notify();
                            });
                        },
                    )),
            );
        }

        let main_body = if show_embedded_preview {
            let panel_capture_excluded = self.workspace.read(cx).panel_capture_excluded;
            let embedded_body = render_preview_body(
                PreviewBodyProps {
                    workspace: self.workspace.clone(),
                    theme,
                    glass: glass_settings,
                    capture_excluded: panel_capture_excluded,
                    shadow_pad_logical: GLASS_SHADOW_PAD,
                    locale,
                    hide_preview,
                    selected,
                    translation_state,
                    target_language: translation_target_language,
                    seg_drag: Some(self.seg_drag.clone()),
                    force_load_id,
                    data_dir: &data_dir,
                    scroll_handle: None,
                    cached_file_exists: None,
                    cached_image_exists: None,
                    json_preview_mode,
                },
                cx,
            );
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .overflow_hidden()
                .child(div().flex_1().min_w_0().h_full().flex().child(list_body))
                .child(div().w(px(1.0)).h_full().bg(theme.divider))
                .child(
                    div()
                        .w(px(embedded_preview_w.clamp(220.0, 460.0)))
                        .flex_shrink_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(embedded_body),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .overflow_hidden()
                .child(list_body)
                .into_any_element()
        };

        card = card
            .child(main_body)
            .child(footer)
            // Floating toast pill above footer (zero layout shift on the entry list)
            .when_some(toast, |el, notice| {
                let (bg, fg, ico) = if notice.is_error {
                    (theme.danger_soft, theme.danger, Icon::AlertTriangle)
                } else {
                    (theme.solid_card_bg, theme.text_primary, Icon::Check)
                };
                let undo_label = format!("{} ({undo_hotkey})", t(locale, TextKey::CmdUndo));
                el.child(
                    div()
                        .absolute()
                        .left(px(12.0))
                        .right(px(12.0))
                        .bottom(px(40.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(bg)
                        .border_1()
                        .border_color(if notice.is_error {
                            theme.danger.opacity(0.30)
                        } else {
                            theme.border
                        })
                        .shadow(theme.popover_shadow())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(icon(ico, 12.5, fg))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .text_color(fg)
                                        .child(notice.message),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .when(notice.show_undo, |el| {
                                    el.child(
                                        div()
                                            .id("toast-undo-btn")
                                            .cursor_pointer()
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(px(RADIUS_CHIP))
                                            .bg(theme.accent_solid)
                                            .hover(|s| s.opacity(0.90))
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.text_on_accent)
                                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                                cx.stop_propagation();
                                                ws_undo.update(cx, |ws, cx| ws.undo_delete(cx));
                                            })
                                            .child(undo_label),
                                    )
                                })
                                .child(
                                    div()
                                        .id("toast-dismiss-btn")
                                        .cursor_pointer()
                                        .size(px(22.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(theme.row_hover_bg))
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            cx.stop_propagation();
                                            ws_dismiss_toast.update(cx, |ws, cx| {
                                                ws.toast = None;
                                                cx.notify();
                                            });
                                        })
                                        .child(icon(Icon::Close, 10.5, fg)),
                                ),
                        ),
                )
            })
            .when_some(overlay, |el, ov| {
                el.child(div().absolute().inset_0().child(ov))
            });

        let glass_shell = div()
            .relative()
            .size_full()
            .when_some(
                render_glass_backdrop_outset(panel_glass_image, GLASS_SHADOW_PAD),
                |el, bg| el.child(bg),
            )
            .child(card);

        if opening_panel {
            return div()
                .relative()
                .size_full()
                .p(px(GLASS_SHADOW_PAD))
                .opacity(0.0)
                .child(glass_shell)
                .into_any_element();
        }

        if GLASS_SHADOW_PAD <= 0.0 || reduce_motion {
            let dur = Duration::from_millis(motion_duration_ms(120, reduce_motion));
            return div()
                .relative()
                .size_full()
                .p(px(GLASS_SHADOW_PAD))
                .child(glass_shell)
                .with_animation(
                    ("panel-enter", panel_revealed_epoch),
                    Animation::new(dur).with_easing(ease_out_quint()),
                    |el, delta| el.opacity((0.25 + 0.75 * delta).clamp(0.0, 1.0)),
                )
                .into_any_element();
        }

        let spring_cfg = if is_solid {
            SPRING_SOLID_SNAP
        } else {
            SPRING_PANEL_ENTER
        };
        let (dur, easing) = sampled_easing(spring_cfg, 0.008);
        let shrink_w = if is_solid { 24.0 } else { 54.0 };
        let shrink_h = if is_solid { 22.0 } else { 48.0 };
        let (ax, ay) = panel_open_anchor;
        let min_pad = (GLASS_SHADOW_PAD * 0.22).max(0.0);

        div()
            .relative()
            .size_full()
            .child(glass_shell)
            .with_animation(
                ("panel-enter", panel_revealed_epoch),
                Animation::new(dur).with_easing(easing),
                move |el, delta| {
                    let remain = 1.0 - delta;
                    let pl = (GLASS_SHADOW_PAD + remain * ax * shrink_w).max(min_pad);
                    let pr = (GLASS_SHADOW_PAD + remain * (1.0 - ax) * shrink_w).max(min_pad);
                    let pt = (GLASS_SHADOW_PAD + remain * ay * shrink_h).max(min_pad);
                    let pb = (GLASS_SHADOW_PAD + remain * (1.0 - ay) * shrink_h).max(min_pad);
                    el.opacity((delta * 1.8).clamp(0.0, 1.0))
                        .pl(px(pl))
                        .pr(px(pr))
                        .pt(px(pt))
                        .pb(px(pb))
                },
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::overlays::clamp_context_menu_rect;
    use super::*;

    #[test]
    fn category_drag_locks_until_moved_and_clamps_within_track() {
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
    fn category_track_dimensions_preserve_fixed_vertical_center() {
        const {
            assert!((CAT_TRACK_HEIGHT - (CAT_PILL_HEIGHT + CAT_TRACK_PAD * 2.0)).abs() < 0.01);
            assert!(CAT_LENS_HEIGHT >= CAT_TRACK_HEIGHT);
            assert!((CAT_LENS_HEIGHT - CAT_TRACK_HEIGHT) <= 4.0);
        }
    }

    #[test]
    fn context_menu_clamps_and_flips_near_bottom_and_right_edges() {
        let (x, y, max_h) = clamp_context_menu_rect((60.0, 90.0), 236.0, 260.0, 480.0, 440.0);
        assert_eq!(x, 60.0);
        assert_eq!(y, 90.0);
        assert_eq!(max_h, 424.0);

        let (x2, y2, _) = clamp_context_menu_rect((450.0, 410.0), 236.0, 260.0, 480.0, 440.0);
        assert!(x2 >= 8.0 && x2 + 236.0 <= 472.0);
        assert!(y2 >= 8.0 && y2 + 260.0 <= 432.0);
        assert!(x2 < 450.0 && y2 < 410.0);
    }
}
