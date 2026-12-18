use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Entity, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, ObjectFit, RenderImage, ScrollStrategy, SpringAnimation, Subscription,
    UniformListScrollHandle, Window, WindowControlArea, div, ease_out_quint, img, prelude::*, px,
    sampled_easing, uniform_list,
};

use snipark_application::TranslationViewState;
use snipark_domain::{
    CategoryFilter, CommandId, ContentKind, Entry, GlassEngine, GlassSettings, PlacementSide,
    Point, PreviewDisplayMode, ResolvedLocale, SourceConfidence, SourceFilter, SystemCategory,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{BackdropRgba, capture_screen_region_rgba};

use crate::icons::{Icon, icon};
use crate::liquid_glass::{
    GLASS_SHADOW_PAD, OVERLAY_SHADOW_PAD, PILL_SHADOW_PAD, SPRING_PANEL_ENTER,
    SPRING_POPOVER_ENTER, SPRING_SLIDE_CAPSULE, SPRING_SOLID_SNAP,
    synthesize_glass_capsule_thumb_image, synthesize_glass_pill_image,
    synthesize_popover_glass_image,
};
use crate::preview_view::{
    content_kind_icon, format_entry_meta, format_relative_time, render_preview_body,
};
use crate::text_input::TextInput;
use crate::theme::{DEFAULT_ROW_HEIGHT, RADIUS_CHIP, RADIUS_PANEL, RADIUS_ROW, ThemeTokens};
use crate::workspace::{
    DismissPanel, WorkspaceModel, close_panel_and_preview_from, handle_panel_window_moved,
    open_settings_window, schedule_dual_window_blur_check, spawn_idle_memory_trim,
};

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

struct GlassPillCache {
    key: (GlassSettings, bool),
    tab_pill: Option<Arc<RenderImage>>,
    source_pill: Option<Arc<RenderImage>>,
    source_pill_active: Option<Arc<RenderImage>>,
    circle_btn: Option<Arc<RenderImage>>,
    circle_btn_accent: Option<Arc<RenderImage>>,
}

struct OverlayGlassCache {
    key: (OverlayKindTag, u32, GlassSettings, bool),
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
    overlay: ActiveOverlay,
    /// Live snapshot of the visible MainPanel card captured right before opening any overlay so
    /// dropdowns and context menus refract the actual clipboard rows directly underneath them.
    live_panel_surface: Option<BackdropRgba>,
    pill_cache: Option<GlassPillCache>,
    overlay_glass_cache: Option<OverlayGlassCache>,
    /// Measured `(left_offset, width)` for each category tab so the Apple Liquid Glass capsule
    /// glides smoothly with spring physics across variable-width localized & custom tabs.
    tab_rects: Rc<RefCell<Vec<(f32, f32)>>>,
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
            let tm = if ws.panel_backdrop.is_some() {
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
                let effective = if ws.panel_backdrop.is_some() {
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
            if moved_far && !matches!(this.overlay, ActiveOverlay::None) {
                this.set_overlay(ActiveOverlay::None, cx);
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

        window.focus(&focus_handle, cx);

        Self {
            workspace,
            focus_handle,
            search_input,
            new_cat_input,
            edit_input,
            list_scroll: UniformListScrollHandle::new(),
            overlay: ActiveOverlay::None,
            live_panel_surface: None,
            pill_cache: None,
            overlay_glass_cache: None,
            tab_rects: Rc::new(RefCell::new(Vec::new())),
            _subscriptions: vec![ws_obs, act_obs, bounds_obs],
        }
    }

    fn set_overlay(&mut self, next: ActiveOverlay, cx: &mut Context<Self>) {
        if matches!(next, ActiveOverlay::None) {
            self.overlay = ActiveOverlay::None;
            self.live_panel_surface = None;
            self.overlay_glass_cache = None;
            cx.notify();
            return;
        }
        // Capture the live composited MainPanel card BEFORE the overlay renders so dropdowns and
        // context menus optically refract the actual clipboard rows/icons directly underneath them.
        if matches!(self.overlay, ActiveOverlay::None) {
            let (panel_rect, scale, is_glass) = {
                let ws = self.workspace.read(cx);
                (
                    ws.panel_bounds,
                    ws.target_scale,
                    ws.settings.glass.engine != GlassEngine::Solid,
                )
            };
            self.live_panel_surface = if is_glass {
                capture_screen_region_rgba(panel_rect, scale)
            } else {
                None
            };
        }
        self.overlay = next;
        self.overlay_glass_cache = None;
        cx.notify();
    }

    fn ensure_pill_cache(&mut self, glass: &GlassSettings, is_dark: bool) {
        let key = (*glass, is_dark);
        if self.pill_cache.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let accent_rgb = if is_dark {
            [0.24, 0.56, 0.98]
        } else {
            [0.145, 0.388, 0.922]
        };
        let soft_accent_rgb = if is_dark {
            [0.22, 0.44, 0.78]
        } else {
            [0.32, 0.56, 0.96]
        };
        self.pill_cache = Some(GlassPillCache {
            key,
            tab_pill: synthesize_glass_capsule_thumb_image(76.0, 26.0, is_dark, glass, true),
            source_pill: synthesize_glass_pill_image(108.0, 34.0, 17.0, is_dark, glass, None),
            source_pill_active: synthesize_glass_pill_image(
                108.0,
                34.0,
                17.0,
                is_dark,
                glass,
                Some(soft_accent_rgb),
            ),
            circle_btn: synthesize_glass_pill_image(32.0, 32.0, 16.0, is_dark, glass, None),
            circle_btn_accent: synthesize_glass_pill_image(
                32.0,
                32.0,
                16.0,
                is_dark,
                glass,
                Some(accent_rgb),
            ),
        });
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
        cx: &Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let key = (tag, overlay_h.round().max(1.0) as u32, *glass, is_dark);
        if let Some(cache) = &self.overlay_glass_cache
            && cache.key == key
        {
            return cache.image.clone();
        }
        let ws = self.workspace.read(cx);
        let image = synthesize_popover_glass_image(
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
        );
        self.overlay_glass_cache = Some(OverlayGlassCache {
            key,
            image: image.clone(),
        });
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
    /// IME composition (handled by OS) -> active overlay -> translation -> search query -> close panel.
    fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing_ime(cx) {
            return;
        }
        if !matches!(self.overlay, ActiveOverlay::None) {
            self.set_overlay(ActiveOverlay::None, cx);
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
                self.set_overlay(ActiveOverlay::None, cx);
                window.focus(&self.focus_handle, cx);
                cx.stop_propagation();
                return;
            }
            return;
        }

        match ks.key.as_str() {
            "escape" => {
                self.handle_escape(window, cx);
                cx.stop_propagation();
            }
            "tab" => {
                if search_focused {
                    window.focus(&self.focus_handle, cx);
                } else {
                    let fh = self.search_input.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                }
                cx.stop_propagation();
            }
            "f" if primary => {
                let fh = self.search_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
                cx.stop_propagation();
            }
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
            "enter" => {
                let plain = ks.modifiers.shift;
                let keep = primary;
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(plain, true, keep, Some(window), cx);
                });
                cx.stop_propagation();
            }
            "c" if primary && !search_focused => {
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, false, false, Some(window), cx);
                });
                cx.stop_propagation();
            }
            "t" if primary => {
                self.workspace.update(cx, |ws, cx| {
                    ws.trigger_translation(false, cx);
                });
                cx.stop_propagation();
            }
            "g" if primary => {
                if let Some(id) = self.workspace.read(cx).selected_entry_id.clone() {
                    self.set_overlay(ActiveOverlay::CategoryAssign(id), cx);
                }
                cx.stop_propagation();
            }
            "p" if primary => {
                self.workspace
                    .update(cx, |ws, cx| ws.toggle_pin_selected(cx));
                cx.stop_propagation();
            }
            "d" if primary => {
                self.workspace
                    .update(cx, |ws, cx| ws.toggle_favorite_selected(cx));
                cx.stop_propagation();
            }
            "e" if primary => {
                if let Some(entry) = self.workspace.read(cx).selected_entry().cloned()
                    && let Some(text) = entry.plain_text()
                {
                    let initial = text.to_string();
                    self.edit_input
                        .update(cx, |inp, cx| inp.set_text(initial, cx));
                    self.set_overlay(ActiveOverlay::EditEntry(entry.id), cx);
                    let fh = self.edit_input.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                }
                cx.stop_propagation();
            }
            "space" if !search_focused => {
                self.workspace
                    .update(cx, |ws, cx| ws.toggle_large_preview(cx));
                cx.stop_propagation();
            }
            "delete" | "backspace" if !search_focused => {
                self.workspace.update(cx, |ws, cx| ws.delete_selected(cx));
                cx.stop_propagation();
            }
            "z" if primary && !search_focused => {
                self.workspace.update(cx, |ws, cx| ws.undo_delete(cx));
                cx.stop_propagation();
            }
            k if primary && k.len() == 1 && k.chars().all(|c| ('1'..='9').contains(&c)) => {
                if let Ok(digit) = k.parse::<u8>() {
                    self.workspace.update(cx, |ws, cx| {
                        ws.quick_paste_visible(digit, Some(window), cx);
                    });
                }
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

        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(12.0))
            .pt(px(1.0))
            .pb(px(8.0))
            // Borderless pill search well over Liquid Glass (strictly min_w_0 so right icons never clip)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(34.0))
                    .px(px(11.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .rounded_full()
                    .bg(theme.input_bg)
                    .when(search_focused, |el| el.shadow(theme.focus_shadow()))
                    .child(icon(
                        Icon::Search,
                        14.0,
                        if search_focused {
                            theme.accent
                        } else {
                            theme.text_tertiary
                        },
                    ))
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
                                .child(icon(Icon::Close, 10.5, theme.text_secondary)),
                        )
                    }),
            )
            // Liquid Glass droplet source filter pill
            .child({
                let source_glass = self.pill_cache.as_ref().and_then(|c| {
                    if has_source_filter {
                        c.source_pill_active.clone()
                    } else {
                        c.source_pill.clone()
                    }
                });
                let has_glass = source_glass.is_some();
                let fg_color = if has_source_filter {
                    if has_glass {
                        theme.text_on_accent
                    } else {
                        theme.accent
                    }
                } else {
                    theme.text_primary
                };
                let icon_color = if has_source_filter {
                    fg_color
                } else {
                    theme.text_secondary
                };
                div()
                    .id("source-filter-btn")
                    .relative()
                    .cursor_pointer()
                    .flex_shrink_0()
                    .max_w(px(112.0))
                    .h(px(34.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(4.5))
                    .rounded_full()
                    .bg(if has_glass {
                        gpui::transparent_black()
                    } else if has_source_filter {
                        theme.accent_soft
                    } else {
                        theme.input_bg
                    })
                    .hover(|s| {
                        if has_glass {
                            s.opacity(0.92)
                        } else if has_source_filter {
                            s
                        } else {
                            s.bg(theme.row_selected_bg)
                        }
                    })
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(fg_color)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            let next = if matches!(this.overlay, ActiveOverlay::SourceDropdown) {
                                ActiveOverlay::None
                            } else {
                                ActiveOverlay::SourceDropdown
                            };
                            this.set_overlay(next, cx);
                        }),
                    )
                    .when_some(source_glass, |el, g_img| {
                        el.child(glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                    })
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .gap(px(4.5))
                            .min_w_0()
                            .child(icon(Icon::Filter, 12.0, icon_color))
                            .child(div().truncate().child(source_label))
                            .child(icon(
                                Icon::ChevronDown,
                                11.0,
                                if has_source_filter {
                                    fg_color
                                } else {
                                    theme.text_tertiary
                                },
                            )),
                    )
            })
            // Liquid Glass circular Pin droplet button
            .child({
                let pin_glass = self.pill_cache.as_ref().and_then(|c| {
                    if pinned_win {
                        c.circle_btn_accent.clone()
                    } else {
                        c.circle_btn.clone()
                    }
                });
                let has_glass = pin_glass.is_some();
                div()
                    .id("pin-window-btn")
                    .relative()
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(32.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if has_glass {
                        gpui::transparent_black()
                    } else if pinned_win {
                        theme.accent
                    } else {
                        theme.input_bg
                    })
                    .hover(|s| {
                        if has_glass || pinned_win {
                            s.opacity(0.90)
                        } else {
                            s.bg(theme.row_selected_bg)
                        }
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        ws_pin.update(cx, |ws, cx| {
                            let mut next = ws.settings.clone();
                            next.pinned_window = !next.pinned_window;
                            ws.apply_settings(next, false, cx);
                        });
                    })
                    .when_some(pin_glass, |el, g_img| {
                        el.child(glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                    })
                    .child(div().relative().child(icon(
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
            })
            // Liquid Glass circular Settings droplet button
            .child({
                let cfg_glass = self.pill_cache.as_ref().and_then(|c| c.circle_btn.clone());
                let has_glass = cfg_glass.is_some();
                div()
                    .id("open-settings-btn")
                    .relative()
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(32.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if has_glass {
                        gpui::transparent_black()
                    } else {
                        theme.input_bg
                    })
                    .hover(|s| {
                        if has_glass {
                            s.opacity(0.90)
                        } else {
                            s.bg(theme.row_selected_bg)
                        }
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        open_settings_window(ws_cfg.clone(), cx);
                    })
                    .when_some(cfg_glass, |el, g_img| {
                        el.child(glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                    })
                    .child(
                        div()
                            .relative()
                            .child(icon(Icon::Settings, 14.0, theme.text_secondary)),
                    )
            })
            .into_any_element()
    }

    fn render_category_bar(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ws = self.workspace.read(cx);
        let active_cat = ws.category.clone();
        let custom_cats = ws.custom_categories.clone();
        let is_solid = ws.settings.glass.engine == GlassEngine::Solid;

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
        let measured_active = {
            let rects = self.tab_rects.borrow();
            if rects.len() == tab_count {
                rects.get(active_idx).copied()
            } else {
                None
            }
        };

        let ws_ent = self.workspace.clone();
        let tab_pill_img = self.pill_cache.as_ref().and_then(|c| c.tab_pill.clone());
        let has_slider = measured_active.is_some();
        let spring_cfg = if is_solid {
            SPRING_SOLID_SNAP
        } else {
            SPRING_SLIDE_CAPSULE
        };

        let tab_rects_store = self.tab_rects.clone();
        let tabs_row = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(2.0))
            .on_children_prepainted(move |bounds, window, _cx| {
                if bounds.is_empty() {
                    return;
                }
                let origin_x = bounds[0].origin.x.as_f32();
                let next: Vec<(f32, f32)> = bounds
                    .iter()
                    .map(|b| (b.origin.x.as_f32() - origin_x, b.size.width.as_f32()))
                    .collect();
                let changed = {
                    let prev = tab_rects_store.borrow();
                    prev.len() != next.len()
                        || prev
                            .iter()
                            .zip(next.iter())
                            .any(|(a, b)| (a.0 - b.0).abs() > 0.5 || (a.1 - b.1).abs() > 0.5)
                };
                if changed {
                    *tab_rects_store.borrow_mut() = next;
                    window.refresh();
                }
            })
            .children(tabs.into_iter().map(move |(id, label, color_hex, filter)| {
                let is_active = filter == active_cat;
                let ws_click = ws_ent.clone();
                let dot_color = color_hex.map(|hex| theme.parse_hex_or_accent(&hex));
                let fallback_glass = if is_active && !has_slider {
                    tab_pill_img.clone()
                } else {
                    None
                };
                let has_fallback_glass = fallback_glass.is_some();
                div()
                    .id(gpui::SharedString::from(format!("cat-{id}")))
                    .relative()
                    .cursor_pointer()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .px(px(10.5))
                    .py(px(4.5))
                    .rounded_full()
                    .bg(if is_active && !has_slider && !has_fallback_glass {
                        if is_solid {
                            theme.solid_card_bg
                        } else {
                            theme.row_selected_bg
                        }
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| {
                        if is_active {
                            s
                        } else {
                            s.bg(theme.row_hover_bg)
                        }
                    })
                    .text_size(px(12.0))
                    .font_weight(if is_active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .text_color(if is_active {
                        theme.text_primary
                    } else {
                        theme.text_tertiary
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        ws_click.update(cx, |ws, cx| ws.select_category(filter.clone(), cx));
                    })
                    .when_some(fallback_glass, |el, g_img| {
                        el.child(glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                    })
                    .when_some(dot_color, |el, c| {
                        el.child(div().relative().size(px(6.0)).rounded_full().bg(c))
                    })
                    .child(div().relative().child(label))
            }));

        let slider_glass_img = self.pill_cache.as_ref().and_then(|c| c.tab_pill.clone());
        let track = div()
            .relative()
            .flex_shrink_0()
            .flex()
            .items_center()
            .p(px(3.0))
            .rounded_full()
            .bg(theme.input_bg)
            .when(is_solid, |el| el.border_1().border_color(theme.divider))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .when_some(measured_active, |el, (target_x, target_w)| {
                        let has_glass = slider_glass_img.is_some();
                        let inner_pill = div()
                            .relative()
                            .size_full()
                            .rounded_full()
                            .bg(if has_glass {
                                gpui::transparent_black()
                            } else if is_solid {
                                theme.solid_card_bg
                            } else {
                                theme.row_selected_bg
                            })
                            .when(!has_glass, |p| p.shadow(theme.control_lift_shadow()))
                            .when_some(slider_glass_img, |p, g_img| {
                                p.child(glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                            });
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .child(div().h_full().with_spring(
                                    "cat-slider-w",
                                    SpringAnimation::new(spring_cfg).to(target_w.max(24.0)),
                                    |el, w| el.w(px(w.max(20.0))),
                                ))
                                .child(div().absolute().inset_0().child(inner_pill))
                                .with_spring(
                                    "cat-slider-x",
                                    SpringAnimation::new(spring_cfg).to(target_x),
                                    move |el, x| {
                                        // Subtle Apple Liquid Glass lensing elongation while gliding
                                        let stretch = if is_solid {
                                            0.0
                                        } else {
                                            ((x - target_x).abs() * 0.14).min(7.0)
                                        };
                                        el.left(px((x - stretch * 0.5).max(0.0))).pr(px(stretch))
                                    },
                                ),
                        )
                    })
                    .child(tabs_row),
            );

        div()
            .id("category-strip")
            .flex_shrink_0()
            .flex()
            .items_center()
            .px(px(12.0))
            .pt(px(2.0))
            .pb(px(7.0))
            .overflow_x_scroll()
            .child(track)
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
                self.overlay_glass_cache = None;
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
                                        this.set_overlay(ActiveOverlay::None, cx);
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
                                        this.set_overlay(ActiveOverlay::None, cx);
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
                                            this.set_overlay(ActiveOverlay::None, cx);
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
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.set_overlay(ActiveOverlay::None, cx);
                                window.focus(&this.focus_handle, cx);
                            }),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(52.0))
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
                                    this.set_overlay(ActiveOverlay::None, cx);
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
                            this.set_overlay(ActiveOverlay::CategoryAssign(entry_id.clone()), cx);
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
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.set_overlay(ActiveOverlay::None, cx);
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
                let est_h = (132.0 + cats.len() as f32 * 36.0).clamp(150.0, 320.0);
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
                let ws_toggle = self.workspace.clone();
                let entry_for_add = entry_id.clone();

                let modal_card = div()
                    .w(px(316.0))
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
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
                                    .id(gpui::SharedString::from(format!("assign-{}", cat.id)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(if checked {
                                        theme.row_selected_bg
                                    } else {
                                        theme.input_bg
                                    })
                                    .hover(|s| if checked { s } else { s.bg(theme.row_hover_bg) })
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        ws_c.update(cx, |ws, cx| {
                                            if checked {
                                                let _ = ws.service.remove_category(&eid, &cid);
                                            } else {
                                                let _ = ws.service.assign_category(&eid, &cid);
                                            }
                                            ws.reload_data(true);
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .child(div().size(px(7.0)).rounded_full().bg(dot))
                                            .child(cat.name),
                                    )
                                    .when(checked, |el| {
                                        el.child(icon(Icon::Check, 13.0, theme.accent))
                                    })
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().child(self.new_cat_input.clone()))
                            .child(
                                div()
                                    .id("btn-create-cat-inline")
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
                                    this.set_overlay(ActiveOverlay::None, cx);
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
                        .bg(theme.overlay_scrim)
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.set_overlay(ActiveOverlay::None, cx);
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
                                            this.set_overlay(ActiveOverlay::None, cx);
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
                                            this.set_overlay(ActiveOverlay::None, cx);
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
                        .bg(theme.overlay_scrim)
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.set_overlay(ActiveOverlay::None, cx);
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
        ) = {
            let ws = self.workspace.read(cx);
            let show_emb = ws.settings.preview_mode == PreviewDisplayMode::Embedded
                || (ws.settings.preview_mode == PreviewDisplayMode::FloatingBubble
                    && ws.preview_side == PlacementSide::Embedded);
            let panel_w = ws.panel_bounds.size.width.max(480.0);
            let pref_prev_w = ws.settings.preview_width.clamp(260.0, 380.0);
            let emb_w = (panel_w * 0.44).clamp(236.0, pref_prev_w);
            let dark = if ws.panel_backdrop.is_some() {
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
            )
        };
        let theme = if resolved_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        self.ensure_pill_cache(&glass_settings, resolved_dark);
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
                                            open_settings_window(ws_onb_priv.clone(), cx);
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
                                        ws.tray_needs_refresh = true;
                                        cx.notify();
                                    });
                                })
                                .child(icon(Icon::Play, 10.0, theme.text_on_accent))
                                .child(t(locale, TextKey::PausedBannerResume)),
                        ),
                )
            })
            .child(self.render_command_top_bar(theme, locale, window, cx))
            .child(self.render_category_bar(theme, locale, cx))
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
    }
}

fn glass_bleed_layer(g_img: Arc<RenderImage>, pad: f32) -> gpui::Div {
    div()
        .absolute()
        .top(px(-pad))
        .bottom(px(-pad))
        .left(px(-pad))
        .right(px(-pad))
        .child(img(g_img).size_full().object_fit(ObjectFit::Fill))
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
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when_some(glass_img, |el, g_img| {
            el.child(glass_bleed_layer(g_img, OVERLAY_SHADOW_PAD))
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
        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
            ws_rclick.update(cx, |ws, cx| ws.select_index(ix, cx));
            let eid = entry_id_ctx.clone();
            panel_view.update(cx, |this, cx| {
                this.set_overlay(ActiveOverlay::ContextMenu(eid), cx);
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
