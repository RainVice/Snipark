use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Entity, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, RenderImage, ScrollHandle,
    ScrollStrategy, SpringAnimation, SpringPlayback, Subscription, Task, UniformListScrollHandle,
    Window, WindowControlArea, div, ease_out_quint, img, prelude::*, px, sampled_easing,
    uniform_list,
};

use snipark_application::TranslationViewState;
use snipark_domain::{
    BindingScope, CategoryFilter, CommandId, ContentKind, Entry, GlassEngine, GlassSettings,
    PlacementSide, Point, PreviewDisplayMode, Rect, ResolvedLocale, SourceConfidence, SourceFilter,
    SystemCategory,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    BackdropRgba, capture_own_window_region_rgba, capture_window_backdrop_downsampled,
};

use crate::clipboard::preview_view::{
    content_kind_icon, format_entry_meta, format_relative_time, render_preview_body,
};
use crate::clipboard::workspace::{
    WorkspaceModel, close_panel_and_preview_from, handle_panel_window_moved,
    schedule_dual_window_blur_check, spawn_idle_memory_trim,
};
use crate::shared::config_store::{DismissPanel, resolve_adaptive_panel_dark};
use crate::shared::event_wake::{keystroke_to_chord, replace_render_image};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    GLASS_SHADOW_PAD, LENS_SHADOW_PAD, OVERLAY_SHADOW_PAD, RealtimeGlassProfile,
    SPRING_GLASS_PRESS, SPRING_PANEL_ENTER, SPRING_POPOVER_ENTER, SPRING_SLIDE_CAPSULE,
    SPRING_SOLID_SNAP, backdrop_fingerprint, measure_average_luminance,
    synthesize_live_window_glass, synthesize_popover_glass_image,
    synthesize_segmented_lens_droplet,
};
use crate::shared::text_input::TextInput;
use crate::shared::theme::{
    DEFAULT_ROW_HEIGHT, RADIUS_BUBBLE, RADIUS_CHIP, RADIUS_PANEL, RADIUS_ROW, ThemeTokens,
};

const CAT_TRACK_HEIGHT: f32 = 34.0;
const CAT_TRACK_PAD: f32 = 3.0;
const CAT_PILL_HEIGHT: f32 = 28.0;
const CAT_LENS_HEIGHT: f32 = 36.0;
const CAT_STRIP_CAPTURE_PAD: f32 = 8.0;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActiveOverlay {
    None,
    SourceDropdown,
    ContextMenu(snipark_domain::EntryId),
    CategoryAssign(snipark_domain::EntryId),
    EditEntry(snipark_domain::EntryId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlayKindTag {
    SourceDropdown,
    ContextMenu,
    CategoryAssign,
    EditEntry,
}

#[derive(Clone, Default)]
struct CategoryTrackLayout {
    inner_origin_x: f32,
    inner_origin_y: f32,
    total_w: f32,
    tab_rects: Vec<(f32, f32)>,
}

struct CategoryLensCache {
    key: (i32, i32, bool, Option<[u8; 3]>, GlassSettings, bool),
    image: Option<Arc<RenderImage>>,
}

struct ActiveCategoryDrag {
    drag_id: u64,
    inner_origin_x: f32,
    capture_offset_x: f32,
    total_w: f32,
    rects: Vec<(f32, f32)>,
    filters: Vec<CategoryFilter>,
    initial_idx: usize,
    hover_idx: usize,
    pill_x: f32,
    pill_w: f32,
    start_x: f32,
    moved: bool,
    strip_capture_pending: bool,
    strip: Option<BackdropRgba>,
    strip_w: f32,
    strip_h: f32,
    cached_lens: Option<CategoryLensCache>,
}

struct OverlayGlassCache {
    key: (OverlayKindTag, u32, u64, GlassSettings, bool),
    image: Option<Arc<RenderImage>>,
}

/// Primary floating Snipark workbench panel (`480 × 440`, expanding horizontally when Embedded preview is active).
pub struct MainPanelView {
    workspace: Entity<WorkspaceModel>,
    focus_handle: FocusHandle,
    search_input: Entity<TextInput>,
    new_cat_input: Entity<TextInput>,
    edit_input: Entity<TextInput>,
    list_scroll: UniformListScrollHandle,
    cat_scroll: ScrollHandle,
    cat_assign_scroll: ScrollHandle,
    last_scrolled_cat_idx: Option<usize>,
    overlay: ActiveOverlay,
    /// Actual composited pixels of this MainPanel window captured directly before opening an
    /// overlay so dropdowns and menus blur/refract the real UI rows underneath (never desktop
    /// pixels behind the panel and never a synthetic proxy).
    live_panel_surface: Option<BackdropRgba>,
    live_surface_gen: u64,
    overlay_glass_cache: Option<OverlayGlassCache>,
    /// Measured window-local origin & `(left_offset, width)` for each category tab so the resting
    /// capsule and Snell's-law Liquid Glass drag lens align pixel-accurately over variable-width tabs.
    cat_layout: Rc<RefCell<CategoryTrackLayout>>,
    cat_drag: Option<ActiveCategoryDrag>,
    cat_drag_seq: u64,
    pressed_btn: Option<&'static str>,
    _live_glass_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl MainPanelView {
    pub fn new(
        workspace: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let appearance = window.appearance();
        let (locale, effective_theme_mode) = workspace.update(cx, |ws, _| {
            ws.sync_resolved_appearance(appearance);
            let tm = if ws.has_panel_backdrop() {
                if ws.resolved_dark {
                    snipark_domain::ThemeMode::Dark
                } else {
                    snipark_domain::ThemeMode::Light
                }
            } else {
                ws.settings.theme
            };
            (ws.locale, tm)
        });

        let weak_self = cx.entity().downgrade();

        let ws_for_search = workspace.clone();
        let weak_for_search_esc = weak_self.clone();
        let search_input = cx.new(|cx| {
            let mut input = TextInput::new(
                t(locale, TextKey::SearchPlaceholder),
                false,
                effective_theme_mode,
                cx,
            );
            input.set_frameless(true);
            input.set_on_change(move |text, _, cx| {
                let query = text.to_string();
                ws_for_search.update(cx, |ws, cx| {
                    ws.set_search_query(query, cx);
                });
            });
            input.set_on_escape(move |window, cx| {
                let _ = weak_for_search_esc.update(cx, |this, cx| {
                    this.handle_escape(window, cx);
                });
            });
            input
        });

        let weak_for_cat_esc = weak_self.clone();
        let new_cat_input = cx.new(|cx| {
            let mut input = TextInput::new(
                t(locale, TextKey::CatNamePlaceholder),
                false,
                effective_theme_mode,
                cx,
            );
            input.set_on_escape(move |window, cx| {
                let _ = weak_for_cat_esc.update(cx, |this, cx| {
                    this.handle_escape(window, cx);
                });
            });
            input
        });

        let weak_for_edit_esc = weak_self.clone();
        let edit_input = cx.new(|cx| {
            let mut input = TextInput::new(
                t(locale, TextKey::CmdEditAsNew),
                false,
                effective_theme_mode,
                cx,
            );
            input.set_on_escape(move |window, cx| {
                let _ = weak_for_edit_esc.update(cx, |this, cx| {
                    this.handle_escape(window, cx);
                });
            });
            input
        });

        let search_sync = search_input.clone();
        let cat_sync = new_cat_input.clone();
        let edit_sync = edit_input.clone();
        let ws_obs = cx.observe(&workspace, move |_, ws_ent, cx| {
            let (loc, tm) = {
                let ws = ws_ent.read(cx);
                let effective = if ws.has_panel_backdrop() {
                    if ws.resolved_dark {
                        snipark_domain::ThemeMode::Dark
                    } else {
                        snipark_domain::ThemeMode::Light
                    }
                } else {
                    ws.settings.theme
                };
                (ws.locale, effective)
            };
            search_sync.update(cx, |inp, cx| {
                inp.set_placeholder(t(loc, TextKey::SearchPlaceholder), cx);
                inp.set_theme_mode(tm, cx);
            });
            cat_sync.update(cx, |inp, cx| {
                inp.set_placeholder(t(loc, TextKey::CatNamePlaceholder), cx);
                inp.set_theme_mode(tm, cx);
            });
            edit_sync.update(cx, |inp, cx| {
                inp.set_theme_mode(tm, cx);
            });
            cx.notify();
        });

        // P08 dual-window blur coordination + Windows focus recovery so Esc never drops
        let ws_act = workspace.clone();
        let fh_act = focus_handle.clone();
        let act_obs = cx.observe_window_activation(window, move |_, window, cx| {
            let active = window.is_window_active();
            ws_act.update(cx, |ws, _| {
                ws.panel_active = active;
            });
            if active && window.focused(cx).is_none() {
                window.focus(&fh_act, cx);
            }
            if !active {
                schedule_dual_window_blur_check(ws_act.clone(), cx);
            }
        });

        let ws_bounds = workspace.clone();
        let bounds_obs = cx.observe_window_bounds(window, move |this, window, cx| {
            let win_bounds = window.bounds();
            let new_origin = Point {
                x: win_bounds.origin.x.as_f32() + GLASS_SHADOW_PAD,
                y: win_bounds.origin.y.as_f32() + GLASS_SHADOW_PAD,
            };
            let moved_far = {
                let prev = ws_bounds.read(cx).panel_bounds.origin;
                (prev.x - new_origin.x).abs() > 1.5 || (prev.y - new_origin.y).abs() > 1.5
            };
            if moved_far {
                if !matches!(this.overlay, ActiveOverlay::None) {
                    this.set_overlay(ActiveOverlay::None, None, cx);
                }
                if let Some(prev) = this.cat_drag.take() {
                    if let Some(cache) = prev.cached_lens
                        && let Some(img) = cache.image
                    {
                        cx.drop_image(img, None);
                    }
                    cx.notify();
                }
            }
            handle_panel_window_moved(
                ws_bounds.clone(),
                new_origin,
                window.scale_factor(),
                window.window_handle(),
                cx,
            );
        });

        let ws_close = workspace.clone();
        window.on_window_should_close(cx, move |window, cx| {
            let trim_gen = ws_close.update(cx, |ws, cx| {
                close_panel_and_preview_from(ws, Some(window), false, cx);
                ws.bump_idle_trim_generation()
            });
            spawn_idle_memory_trim(ws_close.clone(), trim_gen, cx);
            true
        });

        // 20 FPS background real-time penetration loop for MainPanel + PreviewBubble when
        // WDA_EXCLUDEFROMCAPTURE is active. Static frames skip synthesis via backdrop_fingerprint
        // and the task drops automatically when MainPanel closes (0% idle CPU).
        let ws_live = workspace.clone();
        let live_glass_task = cx.spawn_in(window, async move |_, cx| {
            let mut last_panel_key: Option<(u64, i32, i32, GlassSettings, bool)> = None;
            let mut last_bubble_key: Option<(u64, i32, i32, GlassSettings, bool)> = None;
            loop {
                let Ok(params) = cx.update(|window, app| {
                    let ws = ws_live.read(app);
                    let glass = ws.settings.glass.clamped();
                    if ws.panel_window.is_none()
                        || !ws.panel_capture_excluded
                        || glass.engine == GlassEngine::Solid
                        || ws.opening_panel
                        || ws.panel_dragging
                    {
                        return None;
                    }
                    let panel_tok = ws.panel_native_token?;
                    let panel_w = ws.panel_bounds.size.width + GLASS_SHADOW_PAD * 2.0;
                    let panel_h = ws.panel_bounds.size.height + GLASS_SHADOW_PAD * 2.0;
                    let preview = if ws.preview_capture_excluded
                        && ws.preview_window.is_some()
                        && !ws.opening_preview
                    {
                        ws.preview_native_token
                            .zip(ws.bubble_bounds)
                            .map(|(tok, bb)| {
                                (
                                    tok,
                                    bb.size.width + GLASS_SHADOW_PAD * 2.0,
                                    bb.size.height + GLASS_SHADOW_PAD * 2.0,
                                )
                            })
                    } else {
                        None
                    };
                    let os_dark = ThemeTokens::is_dark_mode(ws.settings.theme, window.appearance());
                    Some((
                        panel_tok,
                        panel_w,
                        panel_h,
                        preview,
                        glass,
                        ws.settings.theme,
                        os_dark,
                        ws.resolved_dark,
                    ))
                }) else {
                    break;
                };

                let Some((
                    panel_tok,
                    panel_w,
                    panel_h,
                    preview,
                    glass,
                    theme_mode,
                    os_dark,
                    prev_dark,
                )) = params
                else {
                    last_panel_key = None;
                    last_bubble_key = None;
                    cx.background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                    continue;
                };

                let prev_panel_key = last_panel_key;
                let prev_bubble_key = last_bubble_key;
                let frame = cx
                    .background_executor()
                    .spawn(async move {
                        let mut next_dark = prev_dark;
                        let mut panel_out = None;
                        let mut new_panel_key = prev_panel_key;
                        if let Some(panel_raw) = capture_window_backdrop_downsampled(panel_tok, 320)
                        {
                            let fp = backdrop_fingerprint(&panel_raw);
                            let luma = measure_average_luminance(&panel_raw);
                            next_dark = resolve_adaptive_panel_dark(
                                theme_mode,
                                Some(luma),
                                os_dark,
                                Some(prev_dark),
                            );
                            let pkey = (
                                fp,
                                panel_w.round() as i32,
                                panel_h.round() as i32,
                                glass,
                                next_dark,
                            );
                            if prev_panel_key != Some(pkey)
                                && let Some(img) = synthesize_live_window_glass(
                                    panel_raw,
                                    panel_w,
                                    panel_h,
                                    RADIUS_PANEL,
                                    GLASS_SHADOW_PAD,
                                    next_dark,
                                    &glass,
                                    RealtimeGlassProfile::FloatingPanel,
                                )
                            {
                                panel_out = Some(img);
                                new_panel_key = Some(pkey);
                            }
                        }

                        let mut bubble_out = None;
                        let mut new_bubble_key = prev_bubble_key;
                        if let Some((b_tok, b_w, b_h)) = preview {
                            if let Some(bubble_raw) =
                                capture_window_backdrop_downsampled(b_tok, 320)
                            {
                                let bfp = backdrop_fingerprint(&bubble_raw);
                                let bkey = (
                                    bfp,
                                    b_w.round() as i32,
                                    b_h.round() as i32,
                                    glass,
                                    next_dark,
                                );
                                if prev_bubble_key != Some(bkey)
                                    && let Some(img) = synthesize_live_window_glass(
                                        bubble_raw,
                                        b_w,
                                        b_h,
                                        RADIUS_BUBBLE,
                                        GLASS_SHADOW_PAD,
                                        next_dark,
                                        &glass,
                                        RealtimeGlassProfile::FloatingPanel,
                                    )
                                {
                                    bubble_out = Some(img);
                                    new_bubble_key = Some(bkey);
                                }
                            }
                        } else {
                            new_bubble_key = None;
                        }

                        (
                            next_dark,
                            panel_out,
                            new_panel_key,
                            bubble_out,
                            new_bubble_key,
                        )
                    })
                    .await;

                let (next_dark, panel_img, new_panel_key, bubble_img, new_bubble_key) = frame;
                last_panel_key = new_panel_key;
                last_bubble_key = new_bubble_key;

                let updated = cx.update(|_, app| {
                    let should_apply = {
                        let ws = ws_live.read(app);
                        ws.panel_window.is_some()
                            && ws.panel_capture_excluded
                            && !ws.panel_dragging
                            && !ws.opening_panel
                            && ws.settings.glass.engine != GlassEngine::Solid
                    };
                    if !should_apply {
                        return;
                    }
                    if panel_img.is_some()
                        || bubble_img.is_some()
                        || next_dark != ws_live.read(app).resolved_dark
                    {
                        ws_live.update(app, |ws, cx| {
                            let mut changed = false;
                            if ws.resolved_dark != next_dark {
                                ws.resolved_dark = next_dark;
                                changed = true;
                            }
                            if let Some(img) = panel_img {
                                replace_render_image(
                                    &mut ws.panel_glass_image,
                                    Some(img),
                                    None,
                                    cx,
                                );
                                changed = true;
                            }
                            if let Some(img) = bubble_img
                                && ws.preview_window.is_some()
                                && ws.preview_capture_excluded
                            {
                                replace_render_image(
                                    &mut ws.bubble_glass_image,
                                    Some(img),
                                    None,
                                    cx,
                                );
                                changed = true;
                            }
                            if changed {
                                cx.notify();
                            }
                        });
                    }
                });
                if updated.is_err() {
                    break;
                }

                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        });

        window.focus(&focus_handle, cx);

        Self {
            workspace,
            focus_handle,
            search_input,
            new_cat_input,
            edit_input,
            list_scroll: UniformListScrollHandle::new(),
            cat_scroll: ScrollHandle::new(),
            cat_assign_scroll: ScrollHandle::new(),
            last_scrolled_cat_idx: None,
            overlay: ActiveOverlay::None,
            live_panel_surface: None,
            live_surface_gen: 0,
            overlay_glass_cache: None,
            cat_layout: Rc::new(RefCell::new(CategoryTrackLayout::default())),
            cat_drag: None,
            cat_drag_seq: 0,
            pressed_btn: None,
            _live_glass_task: Some(live_glass_task),
            _subscriptions: vec![ws_obs, act_obs, bounds_obs],
        }
    }

    fn set_overlay(
        &mut self,
        next: ActiveOverlay,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        if matches!(next, ActiveOverlay::None) {
            self.overlay = ActiveOverlay::None;
            self.live_panel_surface = None;
            if let Some(old) = self.overlay_glass_cache.take()
                && let Some(img) = old.image
            {
                cx.drop_image(img, None);
            }
            cx.notify();
            return;
        }
        if let Some(prev) = self.cat_drag.take()
            && let Some(cache) = prev.cached_lens
            && let Some(img) = cache.image
        {
            cx.drop_image(img, None);
        }
        if matches!(next, ActiveOverlay::CategoryAssign(_)) {
            self.cat_assign_scroll.set_offset(gpui::Point::default());
        }
        if matches!(self.overlay, ActiveOverlay::None)
            && let Some(win) = window
        {
            let (is_glass, capture_excluded) = {
                let ws = self.workspace.read(cx);
                (
                    ws.settings.glass.engine != GlassEngine::Solid,
                    ws.panel_capture_excluded,
                )
            };
            self.live_panel_surface = if is_glass
                && let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(win)
            {
                capture_own_window_region_rgba(
                    raw.as_raw(),
                    GLASS_SHADOW_PAD,
                    win.scale_factor(),
                    capture_excluded,
                    None,
                )
            } else {
                None
            };
            self.live_surface_gen = self.live_surface_gen.wrapping_add(1);
        }
        self.overlay = next;
        if let Some(old) = self.overlay_glass_cache.take()
            && let Some(img) = old.image
        {
            cx.drop_image(img, None);
        }
        cx.notify();
    }

    fn handle_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cat_drag.is_none() {
            return;
        }
        if !event.dragging() {
            self.finish_category_drag(cx);
            return;
        }
        let px_x = event.position.x.as_f32();
        let mut changed = false;
        if let Some(drag) = self.cat_drag.as_mut() {
            if (px_x - drag.start_x).abs() > 2.5 {
                drag.moved = true;
            }
            let rel_x = px_x - drag.inner_origin_x;
            let (best_idx, next_x, next_w) = resolve_category_drag_position(
                rel_x,
                drag.total_w,
                &drag.rects,
                drag.initial_idx,
                drag.pill_w,
                drag.moved,
            );
            if best_idx != drag.hover_idx
                || (next_x - drag.pill_x).abs() > 0.3
                || (next_w - drag.pill_w).abs() > 0.3
            {
                drag.hover_idx = best_idx;
                drag.pill_x = next_x;
                drag.pill_w = next_w;
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn handle_pointer_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pressed_btn.take().is_some() {
            cx.notify();
        }
        self.finish_category_drag(cx);
    }

    fn finish_category_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.cat_drag.take() else {
            return;
        };
        if let Some(cache) = drag.cached_lens
            && let Some(img) = cache.image
        {
            cx.drop_image(img, None);
        }
        let commit_idx = if drag.moved {
            drag.hover_idx
        } else {
            drag.initial_idx
        };
        if let Some(filter) = drag.filters.get(commit_idx).cloned() {
            let ws = self.workspace.clone();
            cx.defer(move |cx| {
                ws.update(cx, |ws, cx| {
                    if ws.category != filter {
                        ws.select_category(filter, cx);
                    }
                });
            });
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_overlay_glass(
        &mut self,
        tag: OverlayKindTag,
        overlay_x: f32,
        overlay_y: f32,
        overlay_w: f32,
        overlay_h: f32,
        glass: &GlassSettings,
        is_dark: bool,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if glass.engine == GlassEngine::Solid {
            if let Some(old) = self.overlay_glass_cache.take()
                && let Some(img) = old.image
            {
                cx.drop_image(img, None);
            }
            return None;
        }
        let key = (
            tag,
            overlay_h.round().max(1.0) as u32,
            self.live_surface_gen,
            *glass,
            is_dark,
        );
        if let Some(cache) = &self.overlay_glass_cache
            && cache.key == key
        {
            return cache.image.clone();
        }
        let image = {
            let ws = self.workspace.read(cx);
            synthesize_popover_glass_image(
                self.live_panel_surface.as_ref(),
                ws.panel_bounds.size.width,
                ws.panel_bounds.size.height,
                overlay_x,
                overlay_y,
                overlay_w,
                overlay_h,
                16.0,
                is_dark,
                glass,
            )
        };
        if let Some(old) = self.overlay_glass_cache.replace(OverlayGlassCache {
            key,
            image: image.clone(),
        }) && let Some(img) = old.image
        {
            cx.drop_image(img, None);
        }
        image
    }

    fn is_any_input_composing_ime(&self, cx: &Context<Self>) -> bool {
        self.search_input.read(cx).is_composing_ime()
            || self.new_cat_input.read(cx).is_composing_ime()
            || self.edit_input.read(cx).is_composing_ime()
    }

    fn is_search_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    /// Unified hierarchical Esc handler (`doc/02-interaction.md` / D14):
    /// IME composition (handled by OS) -> active drag/overlay -> translation -> search query -> close panel.
    fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing_ime(cx) {
            return;
        }
        if let Some(prev) = self.cat_drag.take() {
            if let Some(cache) = prev.cached_lens
                && let Some(img) = cache.image
            {
                cx.drop_image(img, None);
            }
            cx.notify();
            return;
        }
        if !matches!(self.overlay, ActiveOverlay::None) {
            self.set_overlay(ActiveOverlay::None, None, cx);
            window.focus(&self.focus_handle, cx);
            return;
        }
        let in_translation = !matches!(
            self.workspace.read(cx).translation.state(),
            TranslationViewState::Idle
        );
        if in_translation {
            self.workspace
                .update(cx, |ws, cx| ws.return_translation_to_original(cx));
        } else if !self.search_input.read(cx).text().is_empty() {
            self.search_input
                .update(cx, |inp, cx| inp.clear(window, cx));
            window.focus(&self.focus_handle, cx);
        } else {
            let trim_gen = self.workspace.update(cx, |ws, cx| {
                close_panel_and_preview_from(ws, Some(window), true, cx);
                ws.bump_idle_trim_generation()
            });
            spawn_idle_memory_trim(self.workspace.clone(), trim_gen, cx);
        }
    }

    fn on_dismiss_action(&mut self, _: &DismissPanel, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing_ime(cx) {
            cx.propagate();
            return;
        }
        self.handle_escape(window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Never intercept while IME is composing inside any input (Q06)
        if self.is_any_input_composing_ime(cx) {
            return;
        }

        let ks = &event.keystroke;
        let primary = if cfg!(target_os = "macos") {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };
        let search_focused = self.is_search_focused(window, cx);

        // Modal edit / category overlays own Enter & Esc
        if !matches!(self.overlay, ActiveOverlay::None) {
            if ks.key == "escape" {
                self.handle_escape(window, cx);
                cx.stop_propagation();
                return;
            }
            if matches!(self.overlay, ActiveOverlay::EditEntry(_)) && ks.key == "enter" && primary {
                let text = self.edit_input.read(cx).text().to_string();
                if !text.is_empty() {
                    self.workspace.update(cx, |ws, cx| {
                        let _ = ws.service.save_edited_as_new(text);
                        ws.reload_data(false);
                        cx.notify();
                    });
                }
                self.set_overlay(ActiveOverlay::None, None, cx);
                window.focus(&self.focus_handle, cx);
                cx.stop_propagation();
                return;
            }
            return;
        }

        if ks.key == "escape" {
            self.handle_escape(window, cx);
            cx.stop_propagation();
            return;
        }
        if ks.key == "tab" {
            if search_focused {
                window.focus(&self.focus_handle, cx);
            } else {
                let fh = self.search_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
            cx.stop_propagation();
            return;
        }

        let chord_lookup = keystroke_to_chord(ks);
        let mods = chord_lookup.modifiers;
        let has_chord_mod = mods.ctrl || mods.alt || mods.meta;
        let key_lower = ks.key.to_ascii_lowercase();
        let is_fn_key = chord_lookup.key.starts_with('F')
            && chord_lookup.key.len() >= 2
            && chord_lookup.key[1..].bytes().all(|b| b.is_ascii_digit());
        let allows_in_search =
            has_chord_mod || is_fn_key || matches!(key_lower.as_str(), "enter" | "return");

        let matched_cmd = self
            .workspace
            .read(cx)
            .keybindings
            .match_command(BindingScope::Panel, mods, &chord_lookup.key)
            .filter(|cmd| {
                if !search_focused {
                    return true;
                }
                if matches!(
                    cmd,
                    CommandId::CopySelected
                        | CommandId::UndoDelete
                        | CommandId::DeleteEntry
                        | CommandId::ToggleLargePreview
                ) {
                    return false;
                }
                allows_in_search
            });

        if let Some(cmd) = matched_cmd {
            match cmd {
                CommandId::FocusSearch => {
                    let fh = self.search_input.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                }
                CommandId::PasteSelected => {
                    self.workspace.update(cx, |ws, cx| {
                        ws.execute_paste_or_copy(false, true, false, Some(window), cx);
                    });
                }
                CommandId::PastePlainText => {
                    self.workspace.update(cx, |ws, cx| {
                        ws.execute_paste_or_copy(true, true, false, Some(window), cx);
                    });
                }
                CommandId::PasteKeepOpen => {
                    self.workspace.update(cx, |ws, cx| {
                        ws.execute_paste_or_copy(false, true, true, Some(window), cx);
                    });
                }
                CommandId::CopySelected => {
                    self.workspace.update(cx, |ws, cx| {
                        ws.execute_paste_or_copy(false, false, false, Some(window), cx);
                    });
                }
                CommandId::TranslateToggle => {
                    self.workspace.update(cx, |ws, cx| {
                        ws.trigger_translation(false, cx);
                    });
                }
                CommandId::AssignCategory => {
                    if let Some(id) = self.workspace.read(cx).selected_entry_id.clone() {
                        self.set_overlay(ActiveOverlay::CategoryAssign(id), Some(window), cx);
                    }
                }
                CommandId::TogglePin => {
                    self.workspace
                        .update(cx, |ws, cx| ws.toggle_pin_selected(cx));
                }
                CommandId::ToggleFavorite => {
                    self.workspace
                        .update(cx, |ws, cx| ws.toggle_favorite_selected(cx));
                }
                CommandId::ToggleLock => {
                    self.workspace
                        .update(cx, |ws, cx| ws.toggle_lock_selected(cx));
                }
                CommandId::EditEntry => {
                    if let Some(entry) = self.workspace.read(cx).selected_entry().cloned()
                        && let Some(text) = entry.plain_text()
                    {
                        let initial = text.to_string();
                        self.edit_input
                            .update(cx, |inp, cx| inp.set_text(initial, cx));
                        self.set_overlay(ActiveOverlay::EditEntry(entry.id), Some(window), cx);
                        let fh = self.edit_input.read(cx).focus_handle(cx);
                        window.focus(&fh, cx);
                    }
                }
                CommandId::DeleteEntry => {
                    self.workspace.update(cx, |ws, cx| ws.delete_selected(cx));
                }
                CommandId::UndoDelete => {
                    self.workspace.update(cx, |ws, cx| ws.undo_delete(cx));
                }
                CommandId::ToggleLargePreview => {
                    self.workspace
                        .update(cx, |ws, cx| ws.toggle_large_preview(cx));
                }
                CommandId::QuickPaste { index } => {
                    self.workspace.update(cx, |ws, cx| {
                        ws.quick_paste_visible(index, Some(window), cx);
                    });
                }
                CommandId::TogglePanel
                | CommandId::StartScreenshot
                | CommandId::PinClipboard
                | CommandId::OpenCategory { .. } => {}
            }
            cx.stop_propagation();
            return;
        }

        match ks.key.as_str() {
            "up" => {
                let next_idx = self.workspace.update(cx, |ws, cx| {
                    let next = ws.selected_index.saturating_sub(1);
                    ws.select_index(next, cx);
                    ws.selected_index
                });
                self.list_scroll
                    .scroll_to_item(next_idx, ScrollStrategy::Nearest);
                cx.stop_propagation();
            }
            "down" => {
                let next_idx = self.workspace.update(cx, |ws, cx| {
                    let max_idx = ws.entries.len().saturating_sub(1);
                    let next = (ws.selected_index + 1).min(max_idx);
                    ws.select_index(next, cx);
                    ws.selected_index
                });
                self.list_scroll
                    .scroll_to_item(next_idx, ScrollStrategy::Nearest);
                cx.stop_propagation();
            }
            "home" if !search_focused => {
                self.workspace.update(cx, |ws, cx| ws.select_index(0, cx));
                self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.stop_propagation();
            }
            "end" if !search_focused => {
                let last = self.workspace.update(cx, |ws, cx| {
                    let l = ws.entries.len().saturating_sub(1);
                    ws.select_index(l, cx);
                    l
                });
                self.list_scroll
                    .scroll_to_item(last, ScrollStrategy::Bottom);
                cx.stop_propagation();
            }
            "left" if !search_focused => {
                self.workspace
                    .update(cx, |ws, cx| ws.cycle_category(-1, cx));
                cx.stop_propagation();
            }
            "right" if !search_focused => {
                self.workspace.update(cx, |ws, cx| ws.cycle_category(1, cx));
                cx.stop_propagation();
            }
            // Direct typing when list is focused seamlessly routes into search input (02-interaction.md)
            _ if !search_focused
                && !primary
                && !ks.modifiers.alt
                && !ks.modifiers.control
                && !ks.modifiers.platform =>
            {
                if let Some(ch) = &ks.key_char
                    && !ch.is_empty()
                    && !ch.chars().all(char::is_control)
                {
                    let fh = self.search_input.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                    let typed = ch.clone();
                    self.search_input.update(cx, |inp, cx| {
                        let next = format!("{}{}", inp.text(), typed);
                        inp.set_text(next.clone(), cx);
                        self.workspace
                            .update(cx, |ws, cx| ws.set_search_query(next, cx));
                    });
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    fn render_command_top_bar(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ws = self.workspace.read(cx);
        let pinned_win = ws.settings.pinned_window;
        let is_solid = ws.settings.glass.engine == GlassEngine::Solid;
        let source_label = match &ws.source_filter {
            SourceFilter::All => t(locale, TextKey::FilterAllSources).to_string(),
            SourceFilter::Unknown => t(locale, TextKey::FilterUnknownSource).to_string(),
            SourceFilter::Apps(keys) if keys.len() == 1 => ws
                .source_facets
                .iter()
                .find(|f| f.app_key == keys[0])
                .map(|f| f.display_name.clone())
                .unwrap_or_else(|| keys[0].clone()),
            SourceFilter::Apps(keys) => {
                format!("{} ({})", t(locale, TextKey::FilterAllSources), keys.len())
            }
        };
        let has_source_filter = !matches!(ws.source_filter, SourceFilter::All);
        let search_focused = self.is_search_focused(window, cx);
        let has_query = !self.search_input.read(cx).text().is_empty();

        let search_clear = self.search_input.clone();
        let fh_return = self.focus_handle.clone();
        let ws_pin = self.workspace.clone();
        let ws_cfg = self.workspace.clone();

        let btn_bg = if is_solid {
            theme.solid_card_bg
        } else {
            theme.glass_btn_bg
        };
        let btn_rim = if is_solid {
            theme.border
        } else {
            theme.glass_btn_rim
        };
        let btn_hover = if is_solid {
            theme.row_hover_bg
        } else {
            theme.glass_btn_hover_bg
        };

        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(12.0))
            .pt(px(2.0))
            .pb(px(3.0))
            // Pill search well aligned at exact 32px height with top-bar action buttons
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(32.0))
                    .px(px(11.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .rounded_full()
                    .bg(theme.input_bg)
                    .when(is_solid, |el| el.border_1().border_color(theme.border))
                    .when(search_focused, |el| el.shadow(theme.focus_shadow()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(
                                Icon::Search,
                                14.0,
                                if search_focused {
                                    theme.accent
                                } else {
                                    theme.text_tertiary
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.search_input.clone()),
                    )
                    .when(has_query, |el| {
                        el.child(
                            div()
                                .id("search-clear-btn")
                                .cursor_pointer()
                                .flex_shrink_0()
                                .size(px(18.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(theme.chip_bg)
                                .hover(|s| s.bg(theme.row_hover_bg))
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    search_clear.update(cx, |inp, cx| inp.clear(window, cx));
                                    window.focus(&fh_return, cx);
                                    cx.stop_propagation();
                                })
                                .child(div().flex().items_center().justify_center().child(icon(
                                    Icon::Close,
                                    10.5,
                                    theme.text_secondary,
                                ))),
                        )
                    }),
            )
            // Crisp native vector glass source filter button with Q弹 press bounce
            .child({
                let fg_color = if has_source_filter {
                    theme.text_on_accent
                } else {
                    theme.text_primary
                };
                let icon_color = if has_source_filter {
                    theme.text_on_accent
                } else {
                    theme.text_secondary
                };
                let chevron_color = if has_source_filter {
                    theme.text_on_accent
                } else {
                    theme.text_tertiary
                };
                let press_spring = if is_solid {
                    SPRING_SOLID_SNAP
                } else {
                    SPRING_GLASS_PRESS
                };
                let src_pressed = self.pressed_btn == Some("source-filter-btn");
                div()
                    .id("source-filter-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .max_w(px(116.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.pressed_btn = Some("source-filter-btn");
                            let next = if matches!(this.overlay, ActiveOverlay::SourceDropdown) {
                                ActiveOverlay::None
                            } else {
                                ActiveOverlay::SourceDropdown
                            };
                            this.set_overlay(next, Some(window), cx);
                        }),
                    )
                    .child(
                        div()
                            .h(px(32.0))
                            .max_w(px(116.0))
                            .px(px(10.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(5.0))
                            .border_1()
                            .border_color(if has_source_filter {
                                theme.accent
                            } else {
                                btn_rim
                            })
                            .bg(if has_source_filter {
                                theme.accent
                            } else {
                                btn_bg
                            })
                            .hover(move |s| {
                                if has_source_filter {
                                    s.opacity(0.92)
                                } else {
                                    s.bg(btn_hover)
                                }
                            })
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(fg_color)
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(Icon::Filter, 12.0, icon_color)),
                            )
                            .child(div().min_w_0().truncate().child(source_label))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(Icon::ChevronDown, 11.0, chevron_color)),
                            )
                            .with_spring(
                                "source-btn-press",
                                SpringAnimation::new(press_spring).to(if src_pressed {
                                    1.0
                                } else {
                                    0.0
                                }),
                                |el, p| {
                                    el.h(px((32.0 - p * 3.5).max(26.0)))
                                        .px(px((10.0 - p * 1.8).max(6.5)))
                                },
                            ),
                    )
            })
            // Strictly centered circular Pin button with Q弹 press bounce
            .child({
                let press_spring = if is_solid {
                    SPRING_SOLID_SNAP
                } else {
                    SPRING_GLASS_PRESS
                };
                let pin_pressed = self.pressed_btn == Some("pin-window-btn");
                div()
                    .id("pin-window-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pressed_btn = Some("pin-window-btn");
                            ws_pin.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.pinned_window = !next.pinned_window;
                                ws.apply_settings(next, false, cx);
                            });
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(if pinned_win { theme.accent } else { btn_rim })
                            .bg(if pinned_win { theme.accent } else { btn_bg })
                            .hover(move |s| {
                                if pinned_win {
                                    s.opacity(0.90)
                                } else {
                                    s.bg(btn_hover)
                                }
                            })
                            .child(div().flex().items_center().justify_center().child(icon(
                                if pinned_win {
                                    Icon::PinFilled
                                } else {
                                    Icon::Pin
                                },
                                14.0,
                                if pinned_win {
                                    theme.text_on_accent
                                } else {
                                    theme.text_secondary
                                },
                            )))
                            .with_spring(
                                "pin-btn-press",
                                SpringAnimation::new(press_spring).to(if pin_pressed {
                                    1.0
                                } else {
                                    0.0
                                }),
                                |el, p| el.size(px((32.0 - p * 3.8).max(24.0))),
                            ),
                    )
            })
            // Strictly centered circular Settings button with Q弹 press bounce
            .child({
                let press_spring = if is_solid {
                    SPRING_SOLID_SNAP
                } else {
                    SPRING_GLASS_PRESS
                };
                let cfg_pressed = self.pressed_btn == Some("open-settings-btn");
                div()
                    .id("open-settings-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pressed_btn = Some("open-settings-btn");
                            cx.notify();
                            crate::clipboard::workspace::request_open_settings(&ws_cfg, cx);
                        }),
                    )
                    .child(
                        div()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(btn_rim)
                            .bg(btn_bg)
                            .hover(move |s| s.bg(btn_hover))
                            .child(div().flex().items_center().justify_center().child(icon(
                                Icon::Settings,
                                14.0,
                                theme.text_secondary,
                            )))
                            .with_spring(
                                "settings-btn-press",
                                SpringAnimation::new(press_spring).to(if cfg_pressed {
                                    1.0
                                } else {
                                    0.0
                                }),
                                |el, p| el.size(px((32.0 - p * 3.8).max(24.0))),
                            ),
                    )
            })
            .into_any_element()
    }

    fn render_category_bar(
        &mut self,
        glass_settings: GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (active_cat, custom_cats) = {
            let ws = self.workspace.read(cx);
            (ws.category.clone(), ws.custom_categories.clone())
        };
        let is_solid = glass_settings.engine == GlassEngine::Solid;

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

        let capture_excluded = self.workspace.read(cx).panel_capture_excluded;
        let hide_rest_pill = !is_solid
            && self
                .cat_drag
                .as_ref()
                .is_some_and(|d| d.strip_capture_pending || d.strip.is_some());

        // Synthesize real Snell's-law refraction droplet ON TOP of tabs when strip_rgba is
        // captured (Windows penetration ON/OFF), or behind-text translucent capsule fallback.
        let lens_overlay: Option<(Arc<RenderImage>, f32, f32, bool)> =
            if !is_solid && let Some(drag) = self.cat_drag.as_mut() {
                if drag.strip_capture_pending {
                    None
                } else {
                    let lens_w = (drag.pill_w + 10.0).max(38.0);
                    let pill_cx_inner = drag.pill_x + drag.pill_w * 0.5;
                    let has_strip = drag.strip.is_some();
                    let strip_cx = pill_cx_inner - drag.capture_offset_x;
                    let strip_cy = CAT_STRIP_CAPTURE_PAD + CAT_TRACK_HEIGHT * 0.5;
                    let cache_key = (
                        (strip_cx * 2.0).round() as i32,
                        (lens_w * 2.0).round() as i32,
                        has_strip,
                        hovered_accent,
                        glass_settings,
                        theme.is_dark,
                    );
                    let cached_img = if let Some(ref cache) = drag.cached_lens
                        && cache.key == cache_key
                    {
                        cache.image.clone()
                    } else {
                        let built = synthesize_segmented_lens_droplet(
                            drag.strip.as_ref(),
                            drag.strip_w,
                            drag.strip_h,
                            strip_cx,
                            strip_cy,
                            lens_w,
                            CAT_LENS_HEIGHT,
                            theme.is_dark,
                            hovered_accent,
                            &glass_settings,
                        );
                        if let Some(old) = drag.cached_lens.replace(CategoryLensCache {
                            key: cache_key,
                            image: built.clone(),
                        }) && let Some(img) = old.image
                        {
                            cx.drop_image(img, None);
                        }
                        built
                    };
                    cached_img.map(|img_arc| (img_arc, pill_cx_inner, lens_w, has_strip))
                }
            } else {
                None
            };

        let measured_rects = {
            let layout = self.cat_layout.borrow();
            if layout.tab_rects.len() == tab_count {
                Some(layout.tab_rects.clone())
            } else {
                None
            }
        };
        let measured_active: Option<(f32, f32)> = self
            .cat_drag
            .as_ref()
            .map(|d| (d.pill_x, d.pill_w))
            .or_else(|| {
                measured_rects
                    .as_ref()
                    .and_then(|rects| rects.get(active_idx).copied())
            });

        let has_slider = measured_active.is_some();
        let spring_cfg = if is_solid {
            SPRING_SOLID_SNAP
        } else {
            SPRING_SLIDE_CAPSULE
        };
        let press_spring = if is_solid {
            SPRING_SOLID_SNAP
        } else {
            SPRING_GLASS_PRESS
        };
        let playback = if is_dragging {
            SpringPlayback::Completed
        } else {
            SpringPlayback::Running
        };

        let rest_pill_bg = if is_solid {
            theme.solid_card_bg
        } else {
            theme.glass_btn_bg
        };
        let rest_pill_rim = if is_solid {
            theme.divider
        } else {
            theme.glass_btn_rim
        };

        let mut tab_elements = Vec::with_capacity(tab_count);
        for (idx, (id, label, color_hex, filter)) in tabs.into_iter().enumerate() {
            let is_highlighted = highlighted_idx == idx;
            let dot_color = color_hex.map(|hex| theme.parse_hex_or_accent(&hex));
            let filters_for_tab = all_filters.clone();
            let fallback_filter = filter.clone();
            tab_elements.push(
                div()
                    .id(gpui::SharedString::from(format!("cat-{id}")))
                    .relative()
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(CAT_PILL_HEIGHT))
                    .px(px(10.5))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .rounded_full()
                    .bg(if is_highlighted && !has_slider && !hide_rest_pill {
                        rest_pill_bg
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(move |s| {
                        if is_highlighted || is_dragging {
                            s
                        } else {
                            s.bg(theme.row_hover_bg)
                        }
                    })
                    .text_size(px(12.0))
                    .font_weight(if is_highlighted {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .text_color(if is_highlighted {
                        theme.text_primary
                    } else {
                        theme.text_tertiary
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let layout = this.cat_layout.borrow().clone();
                            if layout.tab_rects.len() == tab_count
                                && let Some(&(pill_x, pill_w)) = layout.tab_rects.get(idx)
                            {
                                this.cat_drag_seq = this.cat_drag_seq.wrapping_add(1);
                                let drag_id = this.cat_drag_seq;
                                let raw_origin_x =
                                    layout.inner_origin_x - CAT_TRACK_PAD - CAT_STRIP_CAPTURE_PAD;
                                let raw_strip_w = layout.total_w
                                    + CAT_TRACK_PAD * 2.0
                                    + CAT_STRIP_CAPTURE_PAD * 2.0;
                                let win_w = window.bounds().size.width.as_f32();
                                let vp = this.cat_scroll.bounds();
                                let (vis_left, vis_right) = if vp.size.width.as_f32() > 1.0 {
                                    (
                                        vp.origin.x.as_f32().max(0.0),
                                        (vp.origin.x + vp.size.width).as_f32().min(win_w),
                                    )
                                } else {
                                    (0.0, win_w)
                                };
                                let cap_left = raw_origin_x.max(vis_left);
                                let cap_right = (raw_origin_x + raw_strip_w).min(vis_right);
                                let strip_w = (cap_right - cap_left).max(1.0);
                                let capture_offset_x = cap_left - layout.inner_origin_x;
                                let need_capture = !is_solid
                                    && cfg!(target_os = "windows")
                                    && cap_right > cap_left + 1.0;
                                let strip_h = CAT_TRACK_HEIGHT + CAT_STRIP_CAPTURE_PAD * 2.0;
                                if let Some(prev) = this.cat_drag.take()
                                    && let Some(cache) = prev.cached_lens
                                    && let Some(img) = cache.image
                                {
                                    cx.drop_image(img, None);
                                }
                                this.cat_drag = Some(ActiveCategoryDrag {
                                    drag_id,
                                    inner_origin_x: layout.inner_origin_x,
                                    capture_offset_x,
                                    total_w: layout.total_w,
                                    rects: layout.tab_rects,
                                    filters: filters_for_tab.clone(),
                                    initial_idx: idx,
                                    hover_idx: idx,
                                    pill_x,
                                    pill_w,
                                    start_x: ev.position.x.as_f32(),
                                    moved: false,
                                    strip_capture_pending: need_capture,
                                    strip: None,
                                    strip_w,
                                    strip_h,
                                    cached_lens: None,
                                });
                                if need_capture {
                                    let weak_self = cx.entity().downgrade();
                                    let track_origin_y = layout.inner_origin_y
                                        - CAT_TRACK_PAD
                                        - CAT_STRIP_CAPTURE_PAD;
                                    // Wait 1 full present cycle so Frame 1 shows the pill-free track
                                    // cleanly before capture_own_window_region_rgba grabs the strip.
                                    window.on_next_frame(move |window, _cx| {
                                        window.on_next_frame(move |window, cx| {
                                            let still_active = weak_self
                                                .read_with(cx, |this, _| {
                                                    this.cat_drag
                                                        .as_ref()
                                                        .is_some_and(|d| d.drag_id == drag_id)
                                                })
                                                .unwrap_or(false);
                                            if !still_active {
                                                return;
                                            }
                                            let capture_rect = Rect::new(
                                                cap_left,
                                                track_origin_y,
                                                strip_w,
                                                strip_h,
                                            );
                                            let captured =
                                                raw_window_handle::HasWindowHandle::window_handle(
                                                    window,
                                                )
                                                .ok()
                                                .and_then(|raw| {
                                                    capture_own_window_region_rgba(
                                                        raw.as_raw(),
                                                        0.0,
                                                        window.scale_factor(),
                                                        capture_excluded,
                                                        Some(capture_rect),
                                                    )
                                                });
                                            let _ = weak_self.update(cx, |this, cx| {
                                                if let Some(drag) = this.cat_drag.as_mut()
                                                    && drag.drag_id == drag_id
                                                {
                                                    drag.strip = captured;
                                                    drag.strip_capture_pending = false;
                                                    if let Some(old) = drag.cached_lens.take()
                                                        && let Some(img) = old.image
                                                    {
                                                        cx.drop_image(img, None);
                                                    }
                                                    cx.notify();
                                                }
                                            });
                                        });
                                    });
                                }
                                cx.notify();
                            } else {
                                let ws_c = this.workspace.clone();
                                let chosen = fallback_filter.clone();
                                cx.defer(move |cx| {
                                    ws_c.update(cx, |ws, cx| {
                                        if ws.category != chosen {
                                            ws.select_category(chosen, cx);
                                        }
                                    });
                                });
                            }
                        }),
                    )
                    .when_some(dot_color, |el, c| {
                        el.child(div().size(px(6.0)).rounded_full().bg(c))
                    })
                    .child(label),
            );
        }

        let layout_store = self.cat_layout.clone();
        let tabs_row = div()
            .relative()
            .flex_none()
            .h(px(CAT_PILL_HEIGHT))
            .flex()
            .items_center()
            .gap(px(2.0))
            .on_children_prepainted(move |bounds, window, _cx| {
                if bounds.is_empty() {
                    return;
                }
                let origin_x = bounds[0].origin.x.as_f32();
                let origin_y = bounds[0].origin.y.as_f32();
                let next_rects: Vec<(f32, f32)> = bounds
                    .iter()
                    .map(|b| (b.origin.x.as_f32() - origin_x, b.size.width.as_f32()))
                    .collect();
                let total_w = bounds
                    .last()
                    .map(|b| (b.origin.x + b.size.width).as_f32() - origin_x)
                    .unwrap_or(0.0);
                let (rects_changed, origin_changed) = {
                    let prev = layout_store.borrow();
                    let r_chg = prev.tab_rects.len() != next_rects.len()
                        || prev
                            .tab_rects
                            .iter()
                            .zip(next_rects.iter())
                            .any(|(a, b)| (a.0 - b.0).abs() > 0.5 || (a.1 - b.1).abs() > 0.5);
                    let o_chg = (prev.inner_origin_x - origin_x).abs() > 0.5
                        || (prev.inner_origin_y - origin_y).abs() > 0.5
                        || (prev.total_w - total_w).abs() > 0.5;
                    (r_chg, o_chg)
                };
                if rects_changed || origin_changed {
                    let mut store = layout_store.borrow_mut();
                    store.inner_origin_x = origin_x;
                    store.inner_origin_y = origin_y;
                    store.total_w = total_w;
                    store.tab_rects = next_rects;
                    if rects_changed {
                        window.refresh();
                    }
                }
            })
            .children(tab_elements);

        let track_pad = if is_solid { 2.0 } else { CAT_TRACK_PAD };
        let fallback_capsule = lens_overlay.as_ref().filter(|l| !l.3).cloned();
        let top_snell_lens = lens_overlay.filter(|l| l.3);

        let track = div()
            .relative()
            .flex_none()
            .h(px(CAT_TRACK_HEIGHT))
            .p(px(track_pad))
            .flex()
            .items_center()
            .rounded_full()
            .bg(theme.input_bg)
            .when(is_solid, |el| el.border_1().border_color(theme.divider))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .h(px(CAT_PILL_HEIGHT))
                    .flex()
                    .items_center()
                    // Resting capsule (hidden immediately during Windows strip capture & Snell drag)
                    .when_some(measured_active, |el, (target_x, target_w)| {
                        let base_pill = div()
                            .size_full()
                            .rounded_full()
                            .bg(rest_pill_bg)
                            .border_1()
                            .border_color(rest_pill_rim)
                            .shadow(theme.control_lift_shadow());
                        let inner_pill = if hide_rest_pill {
                            base_pill.into_any_element()
                        } else {
                            base_pill
                                .with_spring(
                                    "cat-rest-swell",
                                    SpringAnimation::new(press_spring)
                                        .to(if is_dragging && !is_solid { 1.0 } else { 0.0 }),
                                    |el, p| {
                                        let dx = p * 4.0;
                                        let dy = p * 2.5;
                                        el.mt(px(-dy))
                                            .mb(px(-dy))
                                            .ml(px(-dx))
                                            .mr(px(-dx))
                                            .opacity((1.0 - p * 1.45).clamp(0.0, 1.0))
                                    },
                                )
                                .into_any_element()
                        };
                        el.child(
                            div()
                                .absolute()
                                .top(px(0.0))
                                .h(px(CAT_PILL_HEIGHT))
                                .opacity(if hide_rest_pill { 0.0 } else { 1.0 })
                                .child(
                                    div().h(px(CAT_PILL_HEIGHT)).with_spring(
                                        "cat-slider-w",
                                        SpringAnimation::new(spring_cfg)
                                            .to(target_w.max(24.0))
                                            .playback(playback),
                                        |el, w| el.w(px(w.max(20.0))),
                                    ),
                                )
                                .child(div().absolute().inset_0().child(inner_pill))
                                .with_spring(
                                    "cat-slider-x",
                                    SpringAnimation::new(spring_cfg)
                                        .to(target_x)
                                        .playback(playback),
                                    move |el, x| {
                                        let stretch = if is_solid || is_dragging {
                                            0.0
                                        } else {
                                            ((x - target_x).abs() * 0.14).min(7.0)
                                        };
                                        el.left(px((x - stretch * 0.5).max(0.0))).pr(px(stretch))
                                    },
                                ),
                        )
                    })
                    // Fallback behind-text capsule (macOS/Linux without own-window capture)
                    .when_some(fallback_capsule, |el, (lens_img, cx_pos, lens_w, _)| {
                        let left_px = cx_pos - lens_w * 0.5;
                        let top_px = (CAT_PILL_HEIGHT - CAT_LENS_HEIGHT) * 0.5;
                        el.child(
                            div()
                                .absolute()
                                .left(px(left_px))
                                .top(px(top_px))
                                .w(px(lens_w))
                                .h(px(CAT_LENS_HEIGHT))
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(-LENS_SHADOW_PAD))
                                        .right(px(-LENS_SHADOW_PAD))
                                        .top(px(-LENS_SHADOW_PAD))
                                        .bottom(px(-LENS_SHADOW_PAD))
                                        .child(
                                            img(lens_img).size_full().object_fit(ObjectFit::Fill),
                                        ),
                                )
                                .with_spring(
                                    "cat-capsule-pop",
                                    SpringAnimation::new(SPRING_GLASS_PRESS).to(1.0).from(0.0),
                                    move |el, p| {
                                        let swell_x = (1.0 - p) * -4.0;
                                        let swell_y = (1.0 - p) * -3.0;
                                        el.left(px(left_px - swell_x))
                                            .top(px(top_px - swell_y))
                                            .w(px((lens_w + swell_x * 2.0).max(20.0)))
                                            .h(px((CAT_LENS_HEIGHT + swell_y * 2.0).max(20.0)))
                                            .opacity((p * 1.9).clamp(0.0, 1.0))
                                    },
                                ),
                        )
                    })
                    .child(tabs_row)
                    // Real Snell's-law refraction droplet ON TOP of tabs (Windows penetration ON/OFF)
                    .when_some(top_snell_lens, |el, (lens_img, cx_pos, lens_w, _)| {
                        let left_px = cx_pos - lens_w * 0.5;
                        let top_px = (CAT_PILL_HEIGHT - CAT_LENS_HEIGHT) * 0.5;
                        el.child(
                            div()
                                .absolute()
                                .left(px(left_px))
                                .top(px(top_px))
                                .w(px(lens_w))
                                .h(px(CAT_LENS_HEIGHT))
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(-LENS_SHADOW_PAD))
                                        .right(px(-LENS_SHADOW_PAD))
                                        .top(px(-LENS_SHADOW_PAD))
                                        .bottom(px(-LENS_SHADOW_PAD))
                                        .child(
                                            img(lens_img).size_full().object_fit(ObjectFit::Fill),
                                        ),
                                )
                                .with_spring(
                                    "cat-snell-pop",
                                    SpringAnimation::new(SPRING_GLASS_PRESS).to(1.0).from(0.0),
                                    move |el, p| {
                                        let swell_x = (1.0 - p) * -2.5;
                                        let swell_y = (1.0 - p) * -2.0;
                                        el.left(px(left_px - swell_x))
                                            .top(px(top_px - swell_y))
                                            .w(px((lens_w + swell_x * 2.0).max(20.0)))
                                            .h(px((CAT_LENS_HEIGHT + swell_y * 2.0).max(20.0)))
                                            .opacity((p * 2.2).clamp(0.0, 1.0))
                                    },
                                ),
                        )
                    }),
            );

        let viewport_w = self.cat_scroll.bounds().size.width.as_f32();
        let max_scroll_x = self.cat_scroll.max_offset().x.as_f32().max(0.0);
        let has_overflow = max_scroll_x > 1.0;
        let mut cur_scroll_x = self
            .cat_scroll
            .offset()
            .x
            .as_f32()
            .clamp(-max_scroll_x, 0.0);

        if self.last_scrolled_cat_idx != Some(active_idx)
            && viewport_w > 1.0
            && let Some(rects) = measured_rects.as_ref()
            && let Some(&(tab_x, tab_w)) = rects.get(active_idx)
        {
            let content_w = self.cat_layout.borrow().total_w + track_pad * 2.0;
            let scroll_ready = has_overflow || content_w <= viewport_w + 1.0;
            if scroll_ready {
                let item_left = tab_x + track_pad;
                let item_right = item_left + tab_w;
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
                    .size(px(22.0))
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
                    .child(icon(ico, 12.0, theme.text_secondary))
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
        let (count, has_filters) = {
            let ws = self.workspace.read(cx);
            let filtered = !ws.search_query.is_empty()
                || !matches!(ws.source_filter, SourceFilter::All)
                || !matches!(ws.category, CategoryFilter::System(SystemCategory::All));
            (ws.entries.len(), filtered)
        };

        if count == 0 {
            let ws_clear = self.workspace.clone();
            let search_clear = self.search_input.clone();
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .p(px(24.0))
                .child(
                    div()
                        .size(px(40.0))
                        .rounded_full()
                        .bg(theme.chip_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(
                            if has_filters {
                                Icon::Search
                            } else {
                                Icon::Clipboard
                            },
                            18.0,
                            theme.text_tertiary,
                        )),
                )
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(if has_filters {
                            t(locale, TextKey::EmptySearchTitle)
                        } else {
                            t(locale, TextKey::EmptyHistoryTitle)
                        }),
                )
                .child(
                    div()
                        .max_w(px(300.0))
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(theme.text_tertiary)
                        .child(t(locale, TextKey::EmptyHistoryHint)),
                )
                .when(has_filters, |el| {
                    el.child(
                        div()
                            .id("empty-clear-filters")
                            .cursor_pointer()
                            .mt(px(4.0))
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.accent)
                            .hover(|s| s.opacity(0.92))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_on_accent)
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                search_clear.update(cx, |inp, cx| inp.clear(window, cx));
                                ws_clear.update(cx, |ws, cx| ws.clear_filters(cx));
                            })
                            .child(t(locale, TextKey::EmptySearchAction)),
                    )
                })
                .into_any_element();
        }

        let view = cx.entity().clone();
        let ws_ent = self.workspace.clone();

        uniform_list("clipboard-entry-list", count, move |range, _window, cx| {
            let ws = ws_ent.read(cx);
            let sel_idx = ws.selected_index;
            let src_filter = ws.source_filter.clone();
            let loc = ws.locale;

            range
                .map(|ix| {
                    let Some(entry) = ws.entries.get(ix) else {
                        return div().h(px(DEFAULT_ROW_HEIGHT)).into_any_element();
                    };
                    render_entry_row(
                        ix,
                        entry,
                        ix == sel_idx,
                        &src_filter,
                        theme,
                        loc,
                        ws_ent.clone(),
                        view.clone(),
                    )
                })
                .collect()
        })
        .flex_1()
        .w_full()
        .px(px(8.0))
        .py(px(6.0))
        .track_scroll(&self.list_scroll)
        .into_any_element()
    }

    fn render_footer(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &Context<Self>,
    ) -> AnyElement {
        let kb = &self.workspace.read(cx).keybindings;
        let paste_k = compact_key_label(
            &kb.primary_label(&CommandId::PasteSelected)
                .unwrap_or_else(|| "Enter".into()),
        );
        let plain_k = compact_key_label(
            &kb.primary_label(&CommandId::PastePlainText)
                .unwrap_or_else(|| "Shift+Enter".into()),
        );
        let trans_k = compact_key_label(
            &kb.primary_label(&CommandId::TranslateToggle)
                .unwrap_or_else(|| "Ctrl+T".into()),
        );

        let paste_lbl = footer_action_label(locale, TextKey::FooterPaste);
        let trans_lbl = footer_action_label(locale, TextKey::FooterTranslate);
        let plain_lbl = footer_action_label(locale, TextKey::FooterPlainPaste);
        let close_lbl = t(locale, TextKey::FooterClose)
            .strip_prefix("Esc ")
            .unwrap_or_else(|| t(locale, TextKey::FooterClose))
            .to_string();

        // Transparent borderless keycap rail floating cleanly over Liquid Glass (also draggable!)
        let footer = div()
            .h(px(34.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .px(px(14.0))
            .window_control_area(WindowControlArea::Drag)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .overflow_hidden()
                    .child(keycap_hint(theme, paste_k, paste_lbl))
                    .child(keycap_hint(theme, trans_k, trans_lbl))
                    .child(keycap_hint(theme, plain_k, plain_lbl)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .child(keycap_hint(theme, "Esc".into(), close_lbl)),
            );
        #[cfg(target_os = "macos")]
        let footer = footer.on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        });
        footer.into_any_element()
    }

    fn render_overlay(
        &mut self,
        glass: &GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let overlay = self.overlay.clone();
        match overlay {
            ActiveOverlay::None => {
                self.live_panel_surface = None;
                if let Some(old) = self.overlay_glass_cache.take()
                    && let Some(img) = old.image
                {
                    cx.drop_image(img, None);
                }
                None
            }
            ActiveOverlay::SourceDropdown => {
                let (facets, current_filter, panel_w) = {
                    let ws = self.workspace.read(cx);
                    (
                        ws.source_facets.clone(),
                        ws.source_filter.clone(),
                        ws.panel_bounds.size.width,
                    )
                };
                let est_h = (74.0 + facets.len() as f32 * 30.0).clamp(86.0, 270.0);
                let glass_img = self.ensure_overlay_glass(
                    OverlayKindTag::SourceDropdown,
                    (panel_w - 12.0 - 236.0).max(0.0),
                    52.0,
                    236.0,
                    est_h,
                    glass,
                    theme.is_dark,
                    cx,
                );
                let ws_all = self.workspace.clone();
                let ws_unk = self.workspace.clone();
                let ws_item = self.workspace.clone();
                let view_close = cx.entity().clone();
                let is_all = matches!(current_filter, SourceFilter::All);
                let is_unknown = matches!(current_filter, SourceFilter::Unknown);

                let menu_card = div()
                    .w(px(236.0))
                    .max_h(px(270.0))
                    .flex()
                    .flex_col()
                    .p(px(6.0))
                    .child(
                        div()
                            .id("src-opt-all")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(if is_all {
                                theme.row_selected_bg
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(|s| if is_all { s } else { s.bg(theme.row_hover_bg) })
                            .text_size(px(12.0))
                            .font_weight(if is_all {
                                gpui::FontWeight::MEDIUM
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(theme.text_primary)
                            .on_mouse_down(MouseButton::Left, {
                                let v = view_close.clone();
                                move |_, _, cx| {
                                    ws_all.update(cx, |ws, cx| {
                                        ws.set_source_filter(SourceFilter::All, cx);
                                    });
                                    v.update(cx, |this, cx| {
                                        this.set_overlay(ActiveOverlay::None, None, cx);
                                    });
                                }
                            })
                            .child(t(locale, TextKey::FilterAllSources))
                            .when(is_all, |el| el.child(icon(Icon::Check, 12.0, theme.accent))),
                    )
                    .child(
                        div()
                            .id("src-opt-unknown")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(if is_unknown {
                                theme.row_selected_bg
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(|s| if is_unknown { s } else { s.bg(theme.row_hover_bg) })
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .on_mouse_down(MouseButton::Left, {
                                let v = view_close.clone();
                                move |_, _, cx| {
                                    ws_unk.update(cx, |ws, cx| {
                                        ws.set_source_filter(SourceFilter::Unknown, cx);
                                    });
                                    v.update(cx, |this, cx| {
                                        this.set_overlay(ActiveOverlay::None, None, cx);
                                    });
                                }
                            })
                            .child(t(locale, TextKey::FilterUnknownSource))
                            .when(is_unknown, |el| {
                                el.child(icon(Icon::Check, 12.0, theme.accent))
                            }),
                    )
                    .when(!facets.is_empty(), |el| {
                        el.child(div().my(px(4.0)).h(px(1.0)).bg(theme.divider))
                    })
                    .child(
                        div()
                            .id("src-facet-scroll")
                            .flex_1()
                            .overflow_y_scroll()
                            .children(facets.into_iter().map(move |facet| {
                                let ws_c = ws_item.clone();
                                let v = view_close.clone();
                                let key = facet.app_key.clone();
                                let active = matches!(
                                    &current_filter,
                                    SourceFilter::Apps(keys) if keys.len() == 1 && keys[0] == facet.app_key
                                );
                                div()
                                    .id(gpui::SharedString::from(format!("src-{}", facet.app_key)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .px(px(9.0))
                                    .py(px(6.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(if active {
                                        theme.row_selected_bg
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(|s| if active { s } else { s.bg(theme.row_hover_bg) })
                                    .text_size(px(12.0))
                                    .text_color(theme.text_primary)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        ws_c.update(cx, |ws, cx| {
                                            ws.set_source_filter(
                                                SourceFilter::Apps(vec![key.clone()]),
                                                cx,
                                            );
                                        });
                                        v.update(cx, |this, cx| {
                                            this.set_overlay(ActiveOverlay::None, None, cx);
                                        });
                                    })
                                    .child(div().truncate().child(facet.display_name))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(RADIUS_CHIP))
                                            .bg(theme.chip_bg)
                                            .font_family("monospace")
                                            .text_size(px(10.5))
                                            .text_color(theme.text_tertiary)
                                            .child(facet.entry_count.to_string()),
                                    )
                            })),
                    );

                Some(
                    div()
                        .id("src-dropdown-dismiss")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.set_overlay(ActiveOverlay::None, None, cx);
                                window.focus(&this.focus_handle, cx);
                            }),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(50.0))
                                .right(px(12.0))
                                .child(glass_popover_surface(glass_img, theme, menu_card)),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::ContextMenu(entry_id) => {
                let (entry_opt, trans_shortcut, cat_shortcut, panel_w) = {
                    let ws = self.workspace.read(cx);
                    (
                        ws.entries.iter().find(|e| e.id == entry_id).cloned(),
                        ws.keybindings
                            .primary_label(&CommandId::TranslateToggle)
                            .unwrap_or_else(|| "Ctrl+T".into()),
                        ws.keybindings
                            .primary_label(&CommandId::AssignCategory)
                            .unwrap_or_else(|| "Ctrl+G".into()),
                        ws.panel_bounds.size.width,
                    )
                };
                let entry = entry_opt?;
                let glass_img = self.ensure_overlay_glass(
                    OverlayKindTag::ContextMenu,
                    (panel_w - 14.0 - 228.0).max(0.0),
                    82.0,
                    228.0,
                    290.0,
                    glass,
                    theme.is_dark,
                    cx,
                );

                let source_name = entry
                    .latest_occurrence()
                    .and_then(|o| o.app.as_ref().map(|a| a.display_name.clone()));

                type MenuClickFn =
                    Box<dyn Fn(&mut MainPanelView, &mut Window, &mut Context<MainPanelView>)>;
                let menu_item = |id: &'static str,
                                 ic: Icon,
                                 label: String,
                                 danger: bool,
                                 on_click: MenuClickFn| {
                    let fg = if danger {
                        theme.danger
                    } else {
                        theme.text_primary
                    };
                    let ic_color = if danger {
                        theme.danger
                    } else {
                        theme.text_secondary
                    };
                    div()
                        .id(id)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(9.0))
                        .py(px(6.0))
                        .rounded(px(RADIUS_ROW))
                        .hover(|s| {
                            if danger {
                                s.bg(theme.danger_soft)
                            } else {
                                s.bg(theme.row_hover_bg)
                            }
                        })
                        .text_size(px(12.0))
                        .text_color(fg)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                on_click(this, window, cx);
                                if !matches!(
                                    this.overlay,
                                    ActiveOverlay::CategoryAssign(_) | ActiveOverlay::EditEntry(_)
                                ) {
                                    this.set_overlay(ActiveOverlay::None, None, cx);
                                }
                            }),
                        )
                        .child(icon(ic, 13.0, ic_color))
                        .child(div().truncate().child(label))
                };

                let can_translate = !matches!(entry.kind, ContentKind::Image | ContentKind::File);

                let menu_card = div()
                    .w(px(228.0))
                    .flex()
                    .flex_col()
                    .p(px(6.0))
                    .child(menu_item(
                        "ctx-paste",
                        Icon::Clipboard,
                        t(locale, TextKey::CmdPaste).into(),
                        false,
                        Box::new(|this, window, cx| {
                            this.workspace.update(cx, |ws, cx| {
                                ws.execute_paste_or_copy(false, true, false, Some(window), cx);
                            });
                        }),
                    ))
                    .child(menu_item(
                        "ctx-paste-plain",
                        Icon::FileText,
                        t(locale, TextKey::CmdPastePlain).into(),
                        false,
                        Box::new(|this, window, cx| {
                            this.workspace.update(cx, |ws, cx| {
                                ws.execute_paste_or_copy(true, true, false, Some(window), cx);
                            });
                        }),
                    ))
                    .child(menu_item(
                        "ctx-copy",
                        Icon::Copy,
                        t(locale, TextKey::CmdCopy).into(),
                        false,
                        Box::new(|this, window, cx| {
                            this.workspace.update(cx, |ws, cx| {
                                ws.execute_paste_or_copy(false, false, false, Some(window), cx);
                            });
                        }),
                    ))
                    .when(can_translate, |el| {
                        el.child(menu_item(
                            "ctx-translate",
                            Icon::Languages,
                            t_args(
                                locale,
                                TextKey::CmdTranslate,
                                &[("shortcut", &trans_shortcut)],
                            ),
                            false,
                            Box::new(|this, _, cx| {
                                this.workspace
                                    .update(cx, |ws, cx| ws.trigger_translation(false, cx));
                            }),
                        ))
                    })
                    .when(entry.kind == ContentKind::Image, |el| {
                        let pin_id = entry.id.clone();
                        let edit_id = entry.id.clone();
                        let ocr_id = entry.id.clone();
                        el.child(menu_item(
                            "ctx-pin-screen",
                            Icon::Pin,
                            t(locale, TextKey::CmdPinImage).into(),
                            false,
                            Box::new(move |this, _, cx| {
                                let cb = this
                                    .workspace
                                    .read(cx)
                                    .host_callbacks
                                    .on_pin_image_entry
                                    .clone();
                                if let Some(f) = cb {
                                    f(pin_id.clone(), cx);
                                }
                            }),
                        ))
                        .child(menu_item(
                            "ctx-reannotate",
                            Icon::Pencil,
                            t(locale, TextKey::CmdReannotateImage).into(),
                            false,
                            Box::new(move |this, _, cx| {
                                let cb = this
                                    .workspace
                                    .read(cx)
                                    .host_callbacks
                                    .on_reannotate_image_entry
                                    .clone();
                                if let Some(f) = cb {
                                    f(edit_id.clone(), cx);
                                }
                            }),
                        ))
                        .child(menu_item(
                            "ctx-ocr-image",
                            Icon::ScanText,
                            t(locale, TextKey::CmdRunOcr).into(),
                            false,
                            Box::new(move |this, _, cx| {
                                let cb = this
                                    .workspace
                                    .read(cx)
                                    .host_callbacks
                                    .on_run_ocr_entry
                                    .clone();
                                if let Some(f) = cb {
                                    f(ocr_id.clone(), cx);
                                }
                            }),
                        ))
                    })
                    .child(div().my(px(4.0)).h(px(1.0)).bg(theme.divider))
                    .child(menu_item(
                        "ctx-cat",
                        Icon::Tag,
                        t_args(
                            locale,
                            TextKey::CmdAssignCategory,
                            &[("shortcut", &cat_shortcut)],
                        ),
                        false,
                        Box::new(move |this, _, cx| {
                            this.set_overlay(
                                ActiveOverlay::CategoryAssign(entry_id.clone()),
                                None,
                                cx,
                            );
                        }),
                    ))
                    .child(menu_item(
                        "ctx-pin",
                        if entry.pinned {
                            Icon::PinFilled
                        } else {
                            Icon::Pin
                        },
                        t(
                            locale,
                            if entry.pinned {
                                TextKey::CmdUnpin
                            } else {
                                TextKey::CmdPin
                            },
                        )
                        .into(),
                        false,
                        Box::new(|this, _, cx| {
                            this.workspace
                                .update(cx, |ws, cx| ws.toggle_pin_selected(cx));
                        }),
                    ))
                    .child(menu_item(
                        "ctx-fav",
                        if entry.favorited {
                            Icon::StarFilled
                        } else {
                            Icon::Star
                        },
                        t(
                            locale,
                            if entry.favorited {
                                TextKey::CmdUnfavorite
                            } else {
                                TextKey::CmdFavorite
                            },
                        )
                        .into(),
                        false,
                        Box::new(|this, _, cx| {
                            this.workspace
                                .update(cx, |ws, cx| ws.toggle_favorite_selected(cx));
                        }),
                    ))
                    .child(menu_item(
                        "ctx-lock",
                        Icon::Lock,
                        t(
                            locale,
                            if entry.locked {
                                TextKey::CmdUnlock
                            } else {
                                TextKey::CmdLock
                            },
                        )
                        .into(),
                        false,
                        Box::new(|this, _, cx| {
                            this.workspace
                                .update(cx, |ws, cx| ws.toggle_lock_selected(cx));
                        }),
                    ))
                    .when(
                        matches!(entry.kind, ContentKind::Text | ContentKind::Code),
                        |el| {
                            let target_kind = if entry.kind == ContentKind::Code {
                                ContentKind::Text
                            } else {
                                ContentKind::Code
                            };
                            let label = if target_kind == ContentKind::Text {
                                t(locale, TextKey::CmdReclassifyText)
                            } else {
                                t(locale, TextKey::CmdReclassifyCode)
                            };
                            el.child(menu_item(
                                "ctx-reclassify",
                                if target_kind == ContentKind::Code {
                                    Icon::Code
                                } else {
                                    Icon::FileText
                                },
                                label.into(),
                                false,
                                Box::new(move |this, _, cx| {
                                    this.workspace.update(cx, |ws, cx| {
                                        ws.reclassify_selected(target_kind, cx);
                                    });
                                }),
                            ))
                        },
                    )
                    .when_some(source_name, |el, app| {
                        el.child(menu_item(
                            "ctx-blacklist",
                            Icon::Shield,
                            t_args(locale, TextKey::CmdBlacklistSource, &[("app", &app)]),
                            false,
                            Box::new(|this, _, cx| {
                                this.workspace
                                    .update(cx, |ws, cx| ws.blacklist_selected_source(cx));
                            }),
                        ))
                    })
                    .child(div().my(px(4.0)).h(px(1.0)).bg(theme.divider))
                    .child(menu_item(
                        "ctx-delete",
                        Icon::Trash,
                        t(locale, TextKey::CmdDelete).into(),
                        true,
                        Box::new(|this, _, cx| {
                            this.workspace.update(cx, |ws, cx| ws.delete_selected(cx));
                        }),
                    ));

                Some(
                    div()
                        .id("ctx-menu-dismiss")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.set_overlay(ActiveOverlay::None, None, cx);
                                window.focus(&this.focus_handle, cx);
                            }),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(82.0))
                                .right(px(14.0))
                                .child(glass_popover_surface(glass_img, theme, menu_card)),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::CategoryAssign(entry_id) => {
                let (cats, member_ids, panel_w, panel_h) = {
                    let ws = self.workspace.read(cx);
                    let m = ws
                        .entries
                        .iter()
                        .find(|e| e.id == entry_id)
                        .map(|e| e.category_ids.clone())
                        .unwrap_or_default();
                    (
                        ws.custom_categories.clone(),
                        m,
                        ws.panel_bounds.size.width,
                        ws.panel_bounds.size.height,
                    )
                };
                let max_modal_h = (panel_h - 32.0).clamp(180.0, 360.0);
                let max_list_h = (max_modal_h - 134.0).max(48.0);
                let est_h = (132.0 + cats.len() as f32 * 36.0).clamp(150.0, max_modal_h);
                let glass_img = self.ensure_overlay_glass(
                    OverlayKindTag::CategoryAssign,
                    ((panel_w - 316.0) * 0.5).max(0.0),
                    ((panel_h - est_h) * 0.5).max(0.0),
                    316.0,
                    est_h,
                    glass,
                    theme.is_dark,
                    cx,
                );
                let scroll_max_y = self.cat_assign_scroll.max_offset().y.as_f32();
                let scroll_cur_y = (-self.cat_assign_scroll.offset().y.as_f32()).max(0.0);
                let list_vis_h = self
                    .cat_assign_scroll
                    .bounds()
                    .size
                    .height
                    .as_f32()
                    .min(max_list_h);
                let list_vis_h = if list_vis_h > 1.0 {
                    list_vis_h
                } else {
                    max_list_h
                };
                let show_thumb = scroll_max_y > 1.0 && list_vis_h > 24.0;
                let thumb_h = if show_thumb {
                    let ratio = (list_vis_h / (list_vis_h + scroll_max_y)).clamp(0.18, 1.0);
                    (list_vis_h * ratio).max(20.0)
                } else {
                    0.0
                };
                let thumb_top = if show_thumb {
                    let frac = (scroll_cur_y / scroll_max_y).clamp(0.0, 1.0);
                    frac * (list_vis_h - thumb_h).max(0.0)
                } else {
                    0.0
                };
                let ws_toggle = self.workspace.clone();
                let entry_for_add = entry_id.clone();

                let modal_card = div()
                    .w(px(316.0))
                    .max_h(px(max_modal_h))
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(13.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(icon(Icon::Tag, 14.0, theme.accent))
                            .child(t(locale, TextKey::CatManage)),
                    )
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .min_h_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("cat-assign-scroll")
                                    .w_full()
                                    .max_h(px(max_list_h))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.cat_assign_scroll)
                                    .pr(px(if show_thumb { 8.0 } else { 0.0 }))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .children(cats.into_iter().map(move |cat| {
                                        let checked = member_ids.contains(&cat.id);
                                        let ws_c = ws_toggle.clone();
                                        let eid = entry_id.clone();
                                        let cid = cat.id.clone();
                                        let dot = theme.parse_hex_or_accent(&cat.color_hex);
                                        div()
                                            .id(gpui::SharedString::from(format!(
                                                "assign-{}",
                                                cat.id
                                            )))
                                            .flex_shrink_0()
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .px(px(10.0))
                                            .py(px(7.0))
                                            .rounded(px(RADIUS_ROW))
                                            .bg(if checked {
                                                theme.row_selected_bg
                                            } else {
                                                theme.input_bg
                                            })
                                            .hover(|s| {
                                                if checked { s } else { s.bg(theme.row_hover_bg) }
                                            })
                                            .text_size(px(12.5))
                                            .text_color(theme.text_primary)
                                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                                ws_c.update(cx, |ws, cx| {
                                                    if checked {
                                                        let _ =
                                                            ws.service.remove_category(&eid, &cid);
                                                    } else {
                                                        let _ =
                                                            ws.service.assign_category(&eid, &cid);
                                                    }
                                                    ws.reload_data(true);
                                                    cx.notify();
                                                });
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(7.0))
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .size(px(7.0))
                                                            .rounded_full()
                                                            .bg(dot),
                                                    )
                                                    .child(
                                                        div().min_w_0().truncate().child(cat.name),
                                                    ),
                                            )
                                            .when(checked, |el| {
                                                el.child(div().flex_shrink_0().child(icon(
                                                    Icon::Check,
                                                    13.0,
                                                    theme.accent,
                                                )))
                                            })
                                    })),
                            )
                            .when(show_thumb, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top(px(thumb_top))
                                        .right(px(1.0))
                                        .w(px(3.0))
                                        .h(px(thumb_h))
                                        .rounded_full()
                                        .bg(theme.text_tertiary.opacity(0.45)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().min_w_0().child(self.new_cat_input.clone()))
                            .child(
                                div()
                                    .id("btn-create-cat-inline")
                                    .flex_shrink_0()
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .h(px(32.0))
                                    .px(px(10.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(theme.accent)
                                    .hover(|s| s.opacity(0.92))
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_on_accent)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            let name =
                                                this.new_cat_input.read(cx).text().to_string();
                                            if !name.trim().is_empty() {
                                                this.workspace.update(cx, |ws, cx| {
                                                    if let Ok(cat) = ws
                                                        .service
                                                        .create_category(&name, "#1854B4", "tag")
                                                    {
                                                        let _ = ws.service.assign_category(
                                                            &entry_for_add,
                                                            &cat.id,
                                                        );
                                                        ws.reload_data(true);
                                                        cx.notify();
                                                    }
                                                });
                                                this.new_cat_input
                                                    .update(cx, |i, cx| i.clear(window, cx));
                                            }
                                        }),
                                    )
                                    .child(icon(Icon::Plus, 12.0, theme.text_on_accent))
                                    .child(t(locale, TextKey::CatAddCustom)),
                            ),
                    )
                    .child(
                        div()
                            .id("btn-close-cat-assign")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .self_end()
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.chip_bg)
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.set_overlay(ActiveOverlay::None, None, cx);
                                    window.focus(&this.focus_handle, cx);
                                }),
                            )
                            .child(t(locale, TextKey::SettingClose)),
                    );

                Some(
                    div()
                        .id("cat-assign-dismiss")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(theme.overlay_scrim)
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.set_overlay(ActiveOverlay::None, None, cx);
                                window.focus(&this.focus_handle, cx);
                            }),
                        )
                        .child(glass_popover_surface(glass_img, theme, modal_card))
                        .into_any_element(),
                )
            }
            ActiveOverlay::EditEntry(_) => {
                let (panel_w, panel_h) = {
                    let ws = self.workspace.read(cx);
                    (ws.panel_bounds.size.width, ws.panel_bounds.size.height)
                };
                let glass_img = self.ensure_overlay_glass(
                    OverlayKindTag::EditEntry,
                    ((panel_w - 396.0) * 0.5).max(0.0),
                    ((panel_h - 156.0) * 0.5).max(0.0),
                    396.0,
                    156.0,
                    glass,
                    theme.is_dark,
                    cx,
                );
                let modal_card = div()
                    .w(px(396.0))
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(t(locale, TextKey::CmdEditAsNew)),
                    )
                    .child(self.edit_input.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("btn-edit-cancel")
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(theme.chip_bg)
                                    .hover(|s| s.bg(theme.row_hover_bg))
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.set_overlay(ActiveOverlay::None, None, cx);
                                            window.focus(&this.focus_handle, cx);
                                        }),
                                    )
                                    .child(t(locale, TextKey::PreviewCancel)),
                            )
                            .child(
                                div()
                                    .id("btn-edit-save")
                                    .cursor_pointer()
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(theme.accent)
                                    .hover(|s| s.opacity(0.92))
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_on_accent)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            let text = this.edit_input.read(cx).text().to_string();
                                            if !text.is_empty() {
                                                this.workspace.update(cx, |ws, cx| {
                                                    let _ = ws.service.save_edited_as_new(text);
                                                    ws.reload_data(false);
                                                    cx.notify();
                                                });
                                            }
                                            this.set_overlay(ActiveOverlay::None, None, cx);
                                            window.focus(&this.focus_handle, cx);
                                        }),
                                    )
                                    .child(t(locale, TextKey::CmdEditAsNew)),
                            ),
                    );

                Some(
                    div()
                        .id("edit-entry-dismiss")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(theme.overlay_scrim)
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.set_overlay(ActiveOverlay::None, None, cx);
                                window.focus(&this.focus_handle, cx);
                            }),
                        )
                        .child(glass_popover_surface(glass_img, theme, modal_card))
                        .into_any_element(),
                )
            }
        }
    }
}

impl Focusable for MainPanelView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MainPanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            resolved_dark,
            glass_settings,
            panel_glass_image,
            locale,
            is_paused,
            show_onboarding,
            toggle_hotkey,
            toast,
            show_embedded_preview,
            embedded_preview_w,
            hide_preview,
            selected,
            translation_state,
            force_load_id,
            data_dir,
            panel_open_anchor,
            panel_revealed_epoch,
            opening_panel,
        ) = {
            let ws = self.workspace.read(cx);
            let show_emb = ws.settings.preview_mode == PreviewDisplayMode::Embedded
                || (ws.settings.preview_mode == PreviewDisplayMode::FloatingBubble
                    && ws.preview_side == PlacementSide::Embedded);
            let panel_w = ws.panel_bounds.size.width.max(480.0);
            let pref_prev_w = ws.settings.preview_width.clamp(260.0, 380.0);
            let emb_w = (panel_w * 0.44).clamp(236.0, pref_prev_w);
            let dark = if ws.has_panel_backdrop() {
                ws.resolved_dark
            } else {
                ThemeTokens::is_dark_mode(ws.settings.theme, window.appearance())
            };
            (
                dark,
                ws.settings.glass.clamped(),
                ws.panel_glass_image.clone(),
                ws.locale,
                ws.is_paused(),
                !ws.settings.onboarding_completed,
                ws.keybindings
                    .primary_label(&CommandId::TogglePanel)
                    .unwrap_or_else(|| "Ctrl+`".into()),
                ws.toast.clone(),
                show_emb,
                emb_w,
                ws.settings.privacy.hide_preview_content,
                ws.selected_entry().cloned(),
                ws.translation.state().clone(),
                ws.force_load_large_image_id.clone(),
                ws.data_dir.clone(),
                ws.panel_open_anchor,
                ws.panel_revealed_epoch,
                ws.opening_panel,
            )
        };
        let theme = if resolved_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let is_solid = glass_settings.engine == GlassEngine::Solid;
        let has_optical_backing =
            panel_glass_image.is_some() || snipark_platform::has_native_liquid_glass();
        let surface_bg = theme.floating_surface_bg(glass_settings.engine, has_optical_backing);

        let ws_resume = self.workspace.clone();
        let ws_onb_ok = self.workspace.clone();
        let ws_onb_priv = self.workspace.clone();
        let ws_undo = self.workspace.clone();
        let overlay = self.render_overlay(&glass_settings, theme, locale, cx);

        // Sleek top drag handle strip so the floating clipboard panel can be repositioned smoothly
        let drag_handle = div()
            .id("panel-drag-handle")
            .w_full()
            .h(px(14.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor_grab()
            .window_control_area(WindowControlArea::Drag)
            .child(
                div()
                    .w(px(36.0))
                    .h(px(3.5))
                    .rounded_full()
                    .bg(theme.text_muted.opacity(0.45)),
            );
        #[cfg(target_os = "macos")]
        let drag_handle = drag_handle.on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        });

        // Borderless Liquid Glass floating panel (reverts to crisp Solid frame when Solid selected)
        let card = div()
            .id("snipark-main-panel")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(px(RADIUS_PANEL))
            .bg(surface_bg)
            .when(is_solid, |el| {
                el.border_1()
                    .border_color(theme.border)
                    .shadow(theme.popover_shadow())
            })
            .text_color(theme.text_primary)
            .overflow_hidden()
            .on_action(cx.listener(Self::on_dismiss_action))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(Self::handle_pointer_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_pointer_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::handle_pointer_up))
            .child(drag_handle)
            .when(show_onboarding, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .px(px(14.0))
                        .py(px(10.0))
                        .bg(theme.accent_soft)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.accent)
                                .child(icon(Icon::Sparkles, 13.5, theme.accent))
                                .child(t(locale, TextKey::OnboardingTitle)),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(theme.text_primary)
                                .child(t_args(
                                    locale,
                                    TextKey::OnboardingBody,
                                    &[("hotkey", &toggle_hotkey)],
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .pt(px(2.0))
                                .child(
                                    div()
                                        .id("onboarding-dismiss")
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(theme.accent)
                                        .hover(|s| s.opacity(0.92))
                                        .text_size(px(11.5))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_on_accent)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            ws_onb_ok.update(cx, |ws, cx| {
                                                let mut next = ws.settings.clone();
                                                next.onboarding_completed = true;
                                                ws.apply_settings(next, false, cx);
                                            });
                                        })
                                        .child(t(locale, TextKey::OnboardingDismiss)),
                                )
                                .child(
                                    div()
                                        .id("onboarding-privacy")
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(theme.chip_bg)
                                        .hover(|s| s.bg(theme.row_hover_bg))
                                        .text_size(px(11.5))
                                        .text_color(theme.text_primary)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            crate::clipboard::workspace::request_open_settings(
                                                &ws_onb_priv,
                                                cx,
                                            );
                                        })
                                        .child(t(locale, TextKey::OnboardingPrivacyBtn)),
                                ),
                        ),
                )
            })
            .when(is_paused, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.0))
                        .py(px(7.0))
                        .bg(theme.warning_soft)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.warning)
                                .child(icon(Icon::Pause, 13.0, theme.warning))
                                .child(t(locale, TextKey::PausedBannerTitle)),
                        )
                        .child(
                            div()
                                .id("paused-resume-btn")
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(theme.accent)
                                .hover(|s| s.opacity(0.92))
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_on_accent)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    ws_resume.update(cx, |ws, cx| {
                                        let _ = ws.service.resume_capture();
                                        ws.settings = ws.service.settings();
                                        ws.request_tray_refresh();
                                        ws.notify_config_refreshed(cx);
                                        cx.notify();
                                    });
                                })
                                .child(icon(Icon::Play, 10.0, theme.text_on_accent))
                                .child(t(locale, TextKey::PausedBannerResume)),
                        ),
                )
            })
            .child(self.render_command_top_bar(theme, locale, window, cx))
            .child(self.render_category_bar(glass_settings, theme, locale, cx))
            // Horizontal body split: left clipboard history list + right embedded preview (full height!)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(self.render_list(theme, locale, cx)),
                    )
                    .when(show_embedded_preview, |el| {
                        el.child(div().w(px(1.0)).h_full().bg(theme.divider)).child(
                            div()
                                .w(px(embedded_preview_w))
                                .flex_shrink_0()
                                .h_full()
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .bg(if is_solid {
                                    theme.solid_card_bg
                                } else {
                                    theme.input_bg
                                })
                                .child(render_preview_body(
                                    self.workspace.clone(),
                                    theme,
                                    locale,
                                    hide_preview,
                                    selected,
                                    translation_state,
                                    force_load_id,
                                    data_dir,
                                )),
                        )
                    }),
            )
            .when_some(toast, |el, notice| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .py(px(7.0))
                        .bg(if notice.is_error {
                            theme.danger_soft
                        } else {
                            theme.accent_soft
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w_0()
                                .child(icon(
                                    if notice.is_error {
                                        Icon::AlertTriangle
                                    } else {
                                        Icon::Check
                                    },
                                    13.0,
                                    if notice.is_error {
                                        theme.danger
                                    } else {
                                        theme.accent
                                    },
                                ))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .text_color(if notice.is_error {
                                            theme.danger
                                        } else {
                                            theme.text_primary
                                        })
                                        .child(notice.message),
                                ),
                        )
                        .when(notice.show_undo, |el| {
                            el.child(
                                div()
                                    .id("toast-undo-btn")
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(RADIUS_CHIP))
                                    .bg(theme.accent)
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_on_accent)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        ws_undo.update(cx, |ws, cx| ws.undo_delete(cx));
                                    })
                                    .child(t(locale, TextKey::CmdUndo)),
                            )
                        })
                        .with_animation(
                            "toast-enter",
                            Animation::new(Duration::from_millis(130))
                                .with_easing(ease_out_quint()),
                            |el, delta| el.opacity(delta).mt(px((1.0 - delta) * 4.0)),
                        ),
                )
            })
            .child(self.render_footer(theme, locale, cx))
            .when_some(overlay, |el, ov| {
                el.child(div().absolute().inset_0().child(ov))
            });

        // Wrap Liquid Glass optical texture + panel card together so our Q弹 underdamped spring
        // stretches, overshoots outward into `GLASS_SHADOW_PAD`, and jiggles like liquid glass!
        let glass_shell = div()
            .relative()
            .size_full()
            .when_some(panel_glass_image, |el, img_arc| {
                el.child(
                    div()
                        .absolute()
                        .top(px(-GLASS_SHADOW_PAD))
                        .bottom(px(-GLASS_SHADOW_PAD))
                        .left(px(-GLASS_SHADOW_PAD))
                        .right(px(-GLASS_SHADOW_PAD))
                        .child(img(img_arc).size_full().object_fit(ObjectFit::Fill)),
                )
            })
            .child(card);

        if opening_panel {
            // While cloaked on Windows (Frame 0), keep root invisible and do NOT mount
            // `panel-enter` yet so the window never pre-flashes before the bloom starts.
            return div()
                .relative()
                .size_full()
                .p(px(GLASS_SHADOW_PAD))
                .opacity(0.0)
                .child(glass_shell)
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
                    // Bloom outward directly from the caret/mouse/target anchor `(ax, ay)` with
                    // crisp Q弹 overshoot into `GLASS_SHADOW_PAD` (~175ms settle).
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

fn hsla_to_rgb_u8(color: gpui::Hsla) -> [u8; 3] {
    let rgb = color.to_rgb();
    [
        (rgb.r * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgb.g * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgb.b * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn resolve_category_drag_position(
    rel_x: f32,
    total_w: f32,
    rects: &[(f32, f32)],
    initial_idx: usize,
    current_w: f32,
    moved: bool,
) -> (usize, f32, f32) {
    if rects.is_empty() {
        return (0, 0.0, current_w.max(24.0));
    }
    let safe_init = initial_idx.min(rects.len() - 1);
    if !moved {
        let (rx, rw) = rects[safe_init];
        let w = rw.max(24.0);
        let max_x = (total_w - w).max(0.0);
        return (safe_init, rx.clamp(0.0, max_x), w);
    }
    let mut best_idx = safe_init;
    let mut best_dist = f32::INFINITY;
    for (idx, &(rx, rw)) in rects.iter().enumerate() {
        let center = rx + rw * 0.5;
        let dist = (rel_x - center).abs();
        if dist < best_dist {
            best_dist = dist;
            best_idx = idx;
        }
    }
    let target_w = rects[best_idx].1.max(24.0);
    let next_w = if (target_w - current_w).abs() < 0.8 {
        target_w
    } else {
        current_w + (target_w - current_w) * 0.35
    };
    let max_x = (total_w - next_w).max(0.0);
    let next_x = (rel_x - next_w * 0.5).clamp(0.0, max_x);
    (best_idx, next_x, next_w)
}

fn glass_popover_surface(
    glass_img: Option<Arc<RenderImage>>,
    theme: ThemeTokens,
    inner_card: gpui::Div,
) -> AnyElement {
    let has_glass = glass_img.is_some();
    let spring_cfg = if has_glass {
        SPRING_POPOVER_ENTER
    } else {
        SPRING_SOLID_SNAP
    };
    let (dur, easing) = sampled_easing(spring_cfg, 0.008);

    div()
        .relative()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when_some(glass_img, |el, g_img| {
            el.child(
                div()
                    .absolute()
                    .top(px(-OVERLAY_SHADOW_PAD))
                    .bottom(px(-OVERLAY_SHADOW_PAD))
                    .left(px(-OVERLAY_SHADOW_PAD))
                    .right(px(-OVERLAY_SHADOW_PAD))
                    .child(img(g_img).size_full().object_fit(ObjectFit::Fill)),
            )
        })
        .child(
            inner_card
                .relative()
                .rounded(px(16.0))
                .overflow_hidden()
                .bg(if has_glass {
                    gpui::transparent_black()
                } else {
                    theme.solid_panel_bg
                })
                .when(!has_glass, |el| {
                    el.border_1()
                        .border_color(theme.border)
                        .shadow(theme.popover_shadow())
                }),
        )
        .with_animation(
            "popover-spring-enter",
            Animation::new(dur).with_easing(easing),
            move |el, delta| {
                let remain = 1.0 - delta;
                // Bouncy Q弹 drop-in from trigger button with gentle overshoot!
                let drop_y = -remain * if has_glass { 12.0 } else { 7.0 };
                let squeeze_x = (remain * if has_glass { 6.0 } else { 3.0 }).max(-2.5);
                el.opacity((delta * 1.6).clamp(0.0, 1.0))
                    .mt(px(drop_y))
                    .px(px(squeeze_x.max(0.0)))
            },
        )
        .into_any_element()
}

fn compact_key_label(raw: &str) -> String {
    raw.replace("Shift+", "⇧")
        .replace("Ctrl+", "⌃")
        .replace("Cmd+", "⌘")
        .replace("Alt+", "⌥")
}

fn footer_action_label(locale: ResolvedLocale, key: TextKey) -> String {
    t_args(locale, key, &[("key", "")]).trim().to_string()
}

fn keycap_hint(theme: ThemeTokens, key: String, label: String) -> AnyElement {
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
                .child(key),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme.text_tertiary)
                .child(label),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_entry_row(
    ix: usize,
    entry: &Entry,
    selected: bool,
    source_filter: &SourceFilter,
    theme: ThemeTokens,
    locale: ResolvedLocale,
    workspace: Entity<WorkspaceModel>,
    panel_view: Entity<MainPanelView>,
) -> AnyElement {
    let matched_occ = entry.matched_occurrence(source_filter);
    let (app_key, app_name, is_inferred) = match matched_occ {
        Some(occ) => match &occ.app {
            Some(app) => (
                app.app_key.clone(),
                app.display_name.clone(),
                occ.confidence == SourceConfidence::Inferred,
            ),
            None => (
                "unknown".into(),
                t(locale, TextKey::SourceUnknown).to_string(),
                false,
            ),
        },
        None => (
            "unknown".into(),
            t(locale, TextKey::SourceUnknown).to_string(),
            false,
        ),
    };

    let (tile_bg, tile_fg) = theme.app_tile_style(&app_key, entry.kind);
    let monogram: String = app_name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());

    let rel_time = format_relative_time(entry.last_copied_at, locale);
    let meta = format_entry_meta(entry, locale);
    let summary = entry.summary.clone();
    let entry_id_ctx = entry.id.clone();
    let is_code = entry.kind == ContentKind::Code;

    let ws_click = workspace.clone();
    let ws_rclick = workspace.clone();

    let leading_tile = div()
        .flex_shrink_0()
        .size(px(26.0))
        .rounded(px(7.0))
        .bg(tile_bg)
        .flex()
        .items_center()
        .justify_center()
        .child(if entry.kind != ContentKind::Text || app_key == "unknown" {
            icon(content_kind_icon(entry.kind), 13.5, tile_fg).into_any_element()
        } else {
            div()
                .text_size(px(11.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(tile_fg)
                .child(monogram)
                .into_any_element()
        });

    div()
        .id(gpui::SharedString::from(format!("row-{ix}")))
        .relative()
        .cursor_pointer()
        .h(px(DEFAULT_ROW_HEIGHT))
        .w_full()
        .pl(px(11.0))
        .pr(px(9.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .rounded(px(RADIUS_ROW))
        .bg(if selected {
            theme.row_selected_bg
        } else {
            gpui::transparent_black()
        })
        .hover(|s| {
            if selected {
                s
            } else {
                s.bg(theme.row_hover_bg)
            }
        })
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            ws_click.update(cx, |ws, cx| {
                ws.select_index(ix, cx);
                if event.click_count >= 2 {
                    ws.execute_paste_or_copy(false, true, false, Some(window), cx);
                }
            });
        })
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            ws_rclick.update(cx, |ws, cx| ws.select_index(ix, cx));
            let eid = entry_id_ctx.clone();
            panel_view.update(cx, |this, cx| {
                this.set_overlay(ActiveOverlay::ContextMenu(eid), Some(window), cx);
            });
        })
        // Crisp 3px left accent rail when selected for instant keyboard focus tracking
        .when(selected, |el| {
            el.child(
                div()
                    .absolute()
                    .left(px(3.0))
                    .top(px(13.0))
                    .bottom(px(13.0))
                    .w(px(3.0))
                    .rounded_full()
                    .bg(theme.accent),
            )
        })
        .child(leading_tile)
        // Center 2-line typographic hierarchy
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.0))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .truncate()
                        .when(is_code, |el| el.font_family("monospace"))
                        .text_size(if is_code { px(12.5) } else { px(13.5) })
                        .font_weight(if selected {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .text_color(theme.text_primary)
                        .child(summary),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(theme.text_tertiary)
                        .child(div().truncate().max_w(px(112.0)).child(app_name))
                        .when(is_inferred, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(4.0))
                                    .py(px(0.5))
                                    .rounded(px(3.0))
                                    .bg(theme.warning_soft)
                                    .text_size(px(10.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.warning)
                                    .child(t(locale, TextKey::SourceInferredTag)),
                            )
                        })
                        .child(div().text_color(theme.text_muted).child("·"))
                        .child(div().truncate().child(meta)),
                ),
        )
        // Right subtle icon badges + explicit Sensitive micro-tag (03-theme.md) + relative time
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .when(entry.is_sensitive, |el| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .px(px(5.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(theme.warning_soft)
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.warning)
                            .child(icon(Icon::ShieldAlert, 10.0, theme.warning))
                            .child(t(locale, TextKey::BadgeSensitive)),
                    )
                })
                .when(entry.pinned, |el| {
                    el.child(icon(Icon::PinFilled, 12.0, theme.accent))
                })
                .when(entry.favorited, |el| {
                    el.child(icon(Icon::StarFilled, 12.0, theme.warning))
                })
                .when(entry.locked, |el| {
                    el.child(icon(Icon::Lock, 12.0, theme.text_tertiary))
                })
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_tertiary)
                        .child(rel_time),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_drag_locks_until_moved_and_clamps_within_track() {
        let rects = vec![(0.0, 48.0), (50.0, 56.0), (108.0, 64.0)];
        let total_w = 172.0;

        // Before movement threshold, stays locked to initial tab
        let (idx0, x0, w0) = resolve_category_drag_position(90.0, total_w, &rects, 0, 48.0, false);
        assert_eq!(idx0, 0);
        assert!((x0 - 0.0).abs() < 0.01);
        assert!((w0 - 48.0).abs() < 0.01);

        // Dragging over middle tab updates hover index and smoothly tracks pointer X
        let (idx1, x1, w1) = resolve_category_drag_position(78.0, total_w, &rects, 0, 48.0, true);
        assert_eq!(idx1, 1);
        assert!(w1 > 48.0 && w1 <= 56.0);
        assert!((x1 - (78.0 - w1 * 0.5)).abs() < 0.01);

        // Dragging past left/right edges clamps cleanly inside [0, total_w - w]
        let (idx_l, x_l, _) = resolve_category_drag_position(-40.0, total_w, &rects, 1, 56.0, true);
        assert_eq!(idx_l, 0);
        assert!((x_l - 0.0).abs() < 0.01);

        let (idx_r, x_r, w_r) =
            resolve_category_drag_position(400.0, total_w, &rects, 1, 56.0, true);
        assert_eq!(idx_r, 2);
        assert!((x_r - (total_w - w_r)).abs() < 0.01);
    }

    #[test]
    fn category_track_dimensions_preserve_fixed_vertical_center() {
        const {
            assert!((CAT_TRACK_HEIGHT - (CAT_PILL_HEIGHT + CAT_TRACK_PAD * 2.0)).abs() < 0.01);
            assert!(CAT_LENS_HEIGHT >= CAT_TRACK_HEIGHT);
            assert!((CAT_LENS_HEIGHT - CAT_TRACK_HEIGHT) <= 4.0);
        }
    }
}
