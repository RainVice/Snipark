use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, ScrollStrategy,
    Subscription, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};

use snipark_application::TranslationViewState;
use snipark_domain::{
    CategoryFilter, CommandId, ContentKind, Entry, PlacementSide, PreviewDisplayMode,
    ResolvedLocale, SourceConfidence, SourceFilter, SystemCategory,
};
use snipark_i18n::{TextKey, t, t_args};

use crate::preview_view::{format_entry_meta, format_relative_time, render_preview_body};
use crate::text_input::TextInput;
use crate::theme::{DEFAULT_ROW_HEIGHT, RADIUS_CHIP, RADIUS_PANEL, RADIUS_ROW, ThemeTokens};
use crate::workspace::{
    WorkspaceModel, close_panel_and_preview, open_settings_window, schedule_dual_window_blur_check,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActiveOverlay {
    None,
    SourceDropdown,
    ContextMenu(snipark_domain::EntryId),
    CategoryAssign(snipark_domain::EntryId),
    EditEntry(snipark_domain::EntryId),
}

/// Primary `480 × 420` borderless floating Snipark workbench panel (`doc/02-interaction.md`).
pub struct MainPanelView {
    workspace: Entity<WorkspaceModel>,
    focus_handle: FocusHandle,
    search_input: Entity<TextInput>,
    new_cat_input: Entity<TextInput>,
    edit_input: Entity<TextInput>,
    list_scroll: UniformListScrollHandle,
    overlay: ActiveOverlay,
    _subscriptions: Vec<Subscription>,
}

impl MainPanelView {
    pub fn new(
        workspace: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let (locale, theme_mode) = {
            let ws = workspace.read(cx);
            (ws.locale, ws.settings.theme)
        };

        let ws_for_search = workspace.clone();
        let search_input = cx.new(|cx| {
            let mut input =
                TextInput::new(t(locale, TextKey::SearchPlaceholder), false, theme_mode, cx);
            input.set_on_change(move |text, _, cx| {
                let query = text.to_string();
                ws_for_search.update(cx, |ws, cx| {
                    ws.set_search_query(query, cx);
                });
            });
            input
        });

        let new_cat_input = cx.new(|cx| {
            TextInput::new(
                t(locale, TextKey::CatNamePlaceholder),
                false,
                theme_mode,
                cx,
            )
        });

        let edit_input =
            cx.new(|cx| TextInput::new(t(locale, TextKey::CmdEditAsNew), false, theme_mode, cx));

        let search_sync = search_input.clone();
        let cat_sync = new_cat_input.clone();
        let edit_sync = edit_input.clone();
        let ws_obs = cx.observe(&workspace, move |_, ws_ent, cx| {
            let (loc, tm) = {
                let ws = ws_ent.read(cx);
                (ws.locale, ws.settings.theme)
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

        // P08 dual-window blur coordination
        let ws_act = workspace.clone();
        let act_obs = cx.observe_window_activation(window, move |_, window, cx| {
            let active = window.is_window_active();
            ws_act.update(cx, |ws, _| {
                ws.panel_active = active;
            });
            if !active {
                schedule_dual_window_blur_check(ws_act.clone(), cx);
            }
        });

        let ws_close = workspace.clone();
        window.on_window_should_close(cx, move |_, cx| {
            ws_close.update(cx, |ws, cx| {
                close_panel_and_preview(ws, cx);
            });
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
            _subscriptions: vec![ws_obs, act_obs],
        }
    }

    fn is_search_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Never intercept while IME is composing inside search input (Q06)
        if self.search_input.read(cx).is_composing_ime()
            || self.new_cat_input.read(cx).is_composing_ime()
            || self.edit_input.read(cx).is_composing_ime()
        {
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
                self.overlay = ActiveOverlay::None;
                window.focus(&self.focus_handle, cx);
                cx.notify();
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
                self.overlay = ActiveOverlay::None;
                window.focus(&self.focus_handle, cx);
                cx.notify();
                return;
            }
            return;
        }

        match ks.key.as_str() {
            // Hierarchical Esc: overlay -> exit translation -> clear search -> close panel
            "escape" => {
                let in_translation = !matches!(
                    self.workspace.read(cx).translation.state(),
                    TranslationViewState::Idle
                );
                if in_translation {
                    self.workspace.update(cx, |ws, cx| {
                        ws.translation.return_to_original();
                        cx.notify();
                    });
                } else if !self.search_input.read(cx).text().is_empty() {
                    self.search_input
                        .update(cx, |inp, cx| inp.clear(window, cx));
                    window.focus(&self.focus_handle, cx);
                } else {
                    self.workspace.update(cx, |ws, cx| {
                        close_panel_and_preview(ws, cx);
                    });
                }
            }
            "tab" => {
                if search_focused {
                    window.focus(&self.focus_handle, cx);
                } else {
                    let fh = self.search_input.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                }
            }
            "f" if primary => {
                let fh = self.search_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
            "up" => {
                let next_idx = self.workspace.update(cx, |ws, cx| {
                    let next = ws.selected_index.saturating_sub(1);
                    ws.select_index(next, cx);
                    ws.selected_index
                });
                self.list_scroll
                    .scroll_to_item(next_idx, ScrollStrategy::Nearest);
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
            }
            "home" if !search_focused => {
                self.workspace.update(cx, |ws, cx| ws.select_index(0, cx));
                self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
            "end" if !search_focused => {
                let last = self.workspace.update(cx, |ws, cx| {
                    let l = ws.entries.len().saturating_sub(1);
                    ws.select_index(l, cx);
                    l
                });
                self.list_scroll
                    .scroll_to_item(last, ScrollStrategy::Bottom);
            }
            "left" if !search_focused => {
                self.workspace
                    .update(cx, |ws, cx| ws.cycle_category(-1, cx));
            }
            "right" if !search_focused => {
                self.workspace.update(cx, |ws, cx| ws.cycle_category(1, cx));
            }
            "enter" => {
                let plain = ks.modifiers.shift;
                let keep = primary;
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(plain, true, keep, cx);
                });
            }
            "c" if primary && !search_focused => {
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, false, false, cx);
                });
            }
            "t" if primary => {
                self.workspace.update(cx, |ws, cx| {
                    ws.trigger_translation(false, cx);
                });
            }
            "g" if primary => {
                if let Some(id) = self.workspace.read(cx).selected_entry_id.clone() {
                    self.overlay = ActiveOverlay::CategoryAssign(id);
                    cx.notify();
                }
            }
            "p" if primary => {
                self.workspace
                    .update(cx, |ws, cx| ws.toggle_pin_selected(cx));
            }
            "d" if primary => {
                self.workspace
                    .update(cx, |ws, cx| ws.toggle_favorite_selected(cx));
            }
            "e" if primary => {
                if let Some(entry) = self.workspace.read(cx).selected_entry().cloned()
                    && let Some(text) = entry.plain_text()
                {
                    let initial = text.to_string();
                    self.edit_input
                        .update(cx, |inp, cx| inp.set_text(initial, cx));
                    self.overlay = ActiveOverlay::EditEntry(entry.id);
                    let fh = self.edit_input.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                    cx.notify();
                }
            }
            "space" if !search_focused => {
                self.workspace.update(cx, |ws, cx| {
                    ws.large_preview = !ws.large_preview;
                    cx.notify();
                });
            }
            "delete" | "backspace" if !search_focused => {
                self.workspace.update(cx, |ws, cx| ws.delete_selected(cx));
            }
            "z" if primary && !search_focused => {
                self.workspace.update(cx, |ws, cx| ws.undo_delete(cx));
            }
            k if primary && k.len() == 1 && k.chars().all(|c| ('1'..='9').contains(&c)) => {
                if let Ok(digit) = k.parse::<u8>() {
                    self.workspace
                        .update(cx, |ws, cx| ws.quick_paste_visible(digit, cx));
                }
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
                }
            }
            _ => {}
        }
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

        let ws_ent = self.workspace.clone();
        div()
            .id("category-strip")
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(12.0))
            .pt(px(8.0))
            .pb(px(4.0))
            .border_b_1()
            .border_color(theme.divider)
            .overflow_x_scroll()
            .children(tabs.into_iter().map(move |(id, label, color_hex, filter)| {
                let is_active = filter == active_cat;
                let ws_click = ws_ent.clone();
                let dot_color = color_hex.map(|hex| theme.parse_hex_or_accent(&hex));
                div()
                    .id(gpui::SharedString::from(format!("cat-{id}")))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .px(px(8.0))
                    .py(px(5.0))
                    .border_b_2()
                    .border_color(if is_active {
                        theme.accent
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(theme.row_hover_bg).rounded_t(px(RADIUS_CHIP)))
                    .text_size(px(12.0))
                    .font_weight(if is_active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(if is_active {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        ws_click.update(cx, |ws, cx| ws.select_category(filter.clone(), cx));
                    })
                    .when_some(dot_color, |el, c| {
                        el.child(div().size(px(6.0)).rounded_full().bg(c))
                    })
                    .child(label)
            }))
            .into_any_element()
    }

    fn render_search_toolbar(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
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
        let ws_pin = self.workspace.clone();
        let ws_cfg = self.workspace.clone();

        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(12.0))
            .py(px(8.0))
            .child(div().flex_1().min_w_0().child(self.search_input.clone()))
            .child(
                div()
                    .id("source-filter-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .max_w(px(124.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(if has_source_filter {
                        theme.accent_soft
                    } else {
                        theme.input_bg
                    })
                    .border_1()
                    .border_color(if has_source_filter {
                        theme.accent
                    } else {
                        theme.border
                    })
                    .text_size(px(12.0))
                    .text_color(if has_source_filter {
                        theme.accent
                    } else {
                        theme.text_secondary
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.overlay = if matches!(this.overlay, ActiveOverlay::SourceDropdown)
                            {
                                ActiveOverlay::None
                            } else {
                                ActiveOverlay::SourceDropdown
                            };
                            cx.notify();
                        }),
                    )
                    .child(div().truncate().child(source_label))
                    .child(div().text_size(px(10.0)).child("▾")),
            )
            .child(
                div()
                    .id("pin-window-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(30.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(RADIUS_ROW))
                    .bg(if pinned_win {
                        theme.accent_soft
                    } else {
                        theme.input_bg
                    })
                    .border_1()
                    .border_color(if pinned_win {
                        theme.accent
                    } else {
                        theme.border
                    })
                    .text_size(px(11.0))
                    .text_color(if pinned_win {
                        theme.accent
                    } else {
                        theme.text_secondary
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        ws_pin.update(cx, |ws, cx| {
                            let mut next = ws.settings.clone();
                            next.pinned_window = !next.pinned_window;
                            ws.apply_settings(next, false, cx);
                        });
                    })
                    .child(if pinned_win {
                        t(locale, TextKey::BadgePinned)
                    } else {
                        t(locale, TextKey::CmdPin)
                    }),
            )
            .child(
                div()
                    .id("open-settings-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(30.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(RADIUS_ROW))
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(theme.border)
                    .hover(|s| s.bg(theme.row_hover_bg))
                    .text_size(px(11.0))
                    .text_color(theme.text_secondary)
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        open_settings_window(ws_cfg.clone(), cx);
                    })
                    .child(t(locale, TextKey::CmdOpenSettings)),
            )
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
                .gap(px(8.0))
                .p(px(24.0))
                .child(
                    div()
                        .text_size(px(14.0))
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
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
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
                            .text_size(px(12.0))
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
        .py(px(4.0))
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
        let paste_k = kb
            .primary_label(&CommandId::PasteSelected)
            .unwrap_or_else(|| "Enter".into());
        let plain_k = kb
            .primary_label(&CommandId::PastePlainText)
            .unwrap_or_else(|| "Shift+Enter".into());
        let trans_k = kb
            .primary_label(&CommandId::TranslateToggle)
            .unwrap_or_else(|| "Ctrl+T".into());
        let cat_k = kb
            .primary_label(&CommandId::AssignCategory)
            .unwrap_or_else(|| "Ctrl+G".into());

        // Dynamic context-aware footer legend generated from live keybindings (02-interaction.md)
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .px(px(12.0))
            .py(px(6.0))
            .border_t_1()
            .border_color(theme.divider)
            .bg(theme.elevated_bg)
            .text_size(px(11.0))
            .text_color(theme.text_tertiary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .overflow_hidden()
                    .child(t_args(locale, TextKey::FooterPaste, &[("key", &paste_k)]))
                    .child(t_args(
                        locale,
                        TextKey::FooterTranslate,
                        &[("key", &trans_k)],
                    ))
                    .child(t_args(
                        locale,
                        TextKey::FooterPlainPaste,
                        &[("key", &plain_k)],
                    ))
                    .child(t_args(locale, TextKey::FooterCategory, &[("key", &cat_k)])),
            )
            .child(div().flex_shrink_0().child(t(locale, TextKey::FooterClose)))
            .into_any_element()
    }

    fn render_overlay(
        &self,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match &self.overlay {
            ActiveOverlay::None => None,
            ActiveOverlay::SourceDropdown => {
                let facets = self.workspace.read(cx).source_facets.clone();
                let ws_all = self.workspace.clone();
                let ws_unk = self.workspace.clone();
                let ws_item = self.workspace.clone();
                let view_close = cx.entity().clone();

                Some(
                    div()
                        .absolute()
                        .top(px(76.0))
                        .right(px(12.0))
                        .w(px(236.0))
                        .max_h(px(260.0))
                        .flex()
                        .flex_col()
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.elevated_bg)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_md()
                        .p(px(4.0))
                        .child(
                            div()
                                .id("src-opt-all")
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(RADIUS_CHIP))
                                .hover(|s| s.bg(theme.row_hover_bg))
                                .text_size(px(12.0))
                                .text_color(theme.text_primary)
                                .on_mouse_down(MouseButton::Left, {
                                    let v = view_close.clone();
                                    move |_, _, cx| {
                                        ws_all.update(cx, |ws, cx| {
                                            ws.set_source_filter(SourceFilter::All, cx);
                                        });
                                        v.update(cx, |this, cx| {
                                            this.overlay = ActiveOverlay::None;
                                            cx.notify();
                                        });
                                    }
                                })
                                .child(t(locale, TextKey::FilterAllSources)),
                        )
                        .child(
                            div()
                                .id("src-opt-unknown")
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(RADIUS_CHIP))
                                .hover(|s| s.bg(theme.row_hover_bg))
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .on_mouse_down(MouseButton::Left, {
                                    let v = view_close.clone();
                                    move |_, _, cx| {
                                        ws_unk.update(cx, |ws, cx| {
                                            ws.set_source_filter(SourceFilter::Unknown, cx);
                                        });
                                        v.update(cx, |this, cx| {
                                            this.overlay = ActiveOverlay::None;
                                            cx.notify();
                                        });
                                    }
                                })
                                .child(t(locale, TextKey::FilterUnknownSource)),
                        )
                        .child(
                            div()
                                .id("src-facet-scroll")
                                .flex_1()
                                .overflow_y_scroll()
                                .children(facets.into_iter().map(move |facet| {
                                    let ws_c = ws_item.clone();
                                    let v = view_close.clone();
                                    let key = facet.app_key.clone();
                                    div()
                                        .id(gpui::SharedString::from(format!(
                                            "src-{}",
                                            facet.app_key
                                        )))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .hover(|s| s.bg(theme.row_hover_bg))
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
                                                this.overlay = ActiveOverlay::None;
                                                cx.notify();
                                            });
                                        })
                                        .child(div().truncate().child(facet.display_name))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(theme.text_tertiary)
                                                .child(facet.entry_count.to_string()),
                                        )
                                })),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::ContextMenu(entry_id) => {
                let entry_id = entry_id.clone();
                let ws = self.workspace.read(cx);
                let entry_opt = ws.entries.iter().find(|e| e.id == entry_id).cloned();
                let trans_shortcut = ws
                    .keybindings
                    .primary_label(&CommandId::TranslateToggle)
                    .unwrap_or_else(|| "Ctrl+T".into());
                let cat_shortcut = ws
                    .keybindings
                    .primary_label(&CommandId::AssignCategory)
                    .unwrap_or_else(|| "Ctrl+G".into());
                let entry = entry_opt?;

                let source_name = entry
                    .latest_occurrence()
                    .and_then(|o| o.app.as_ref().map(|a| a.display_name.clone()));

                type MenuClickFn =
                    Box<dyn Fn(&mut MainPanelView, &mut Window, &mut Context<MainPanelView>)>;
                let menu_item =
                    |id: &'static str, label: String, danger: bool, on_click: MenuClickFn| {
                        div()
                            .id(id)
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_CHIP))
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .text_size(px(12.0))
                            .text_color(if danger {
                                theme.danger
                            } else {
                                theme.text_primary
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    on_click(this, window, cx);
                                    if !matches!(
                                        this.overlay,
                                        ActiveOverlay::CategoryAssign(_)
                                            | ActiveOverlay::EditEntry(_)
                                    ) {
                                        this.overlay = ActiveOverlay::None;
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(label)
                    };

                let can_translate = !matches!(entry.kind, ContentKind::Image | ContentKind::File);

                Some(
                    div()
                        .absolute()
                        .top(px(88.0))
                        .right(px(16.0))
                        .w(px(220.0))
                        .flex()
                        .flex_col()
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.elevated_bg)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .p(px(4.0))
                        .child(menu_item(
                            "ctx-paste",
                            t(locale, TextKey::CmdPaste).into(),
                            false,
                            Box::new(|this, _, cx| {
                                this.workspace.update(cx, |ws, cx| {
                                    ws.execute_paste_or_copy(false, true, false, cx);
                                });
                            }),
                        ))
                        .child(menu_item(
                            "ctx-paste-plain",
                            t(locale, TextKey::CmdPastePlain).into(),
                            false,
                            Box::new(|this, _, cx| {
                                this.workspace.update(cx, |ws, cx| {
                                    ws.execute_paste_or_copy(true, true, false, cx);
                                });
                            }),
                        ))
                        .child(menu_item(
                            "ctx-copy",
                            t(locale, TextKey::CmdCopy).into(),
                            false,
                            Box::new(|this, _, cx| {
                                this.workspace.update(cx, |ws, cx| {
                                    ws.execute_paste_or_copy(false, false, false, cx);
                                });
                            }),
                        ))
                        .when(can_translate, |el| {
                            el.child(menu_item(
                                "ctx-translate",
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
                        .child(menu_item(
                            "ctx-cat",
                            t_args(
                                locale,
                                TextKey::CmdAssignCategory,
                                &[("shortcut", &cat_shortcut)],
                            ),
                            false,
                            Box::new(move |this, _, _| {
                                this.overlay = ActiveOverlay::CategoryAssign(entry_id.clone());
                            }),
                        ))
                        .child(menu_item(
                            "ctx-pin",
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
                                t_args(locale, TextKey::CmdBlacklistSource, &[("app", &app)]),
                                false,
                                Box::new(|this, _, cx| {
                                    this.workspace
                                        .update(cx, |ws, cx| ws.blacklist_selected_source(cx));
                                }),
                            ))
                        })
                        .child(menu_item(
                            "ctx-delete",
                            t(locale, TextKey::CmdDelete).into(),
                            true,
                            Box::new(|this, _, cx| {
                                this.workspace.update(cx, |ws, cx| ws.delete_selected(cx));
                            }),
                        ))
                        .into_any_element(),
                )
            }
            ActiveOverlay::CategoryAssign(entry_id) => {
                let entry_id = entry_id.clone();
                let (cats, member_ids) = {
                    let ws = self.workspace.read(cx);
                    let m = ws
                        .entries
                        .iter()
                        .find(|e| e.id == entry_id)
                        .map(|e| e.category_ids.clone())
                        .unwrap_or_default();
                    (ws.custom_categories.clone(), m)
                };
                let ws_toggle = self.workspace.clone();
                let entry_for_add = entry_id.clone();

                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(theme.overlay_scrim)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(px(300.0))
                                .p(px(12.0))
                                .rounded(px(RADIUS_PANEL))
                                .bg(theme.elevated_bg)
                                .border_1()
                                .border_color(theme.border)
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.text_primary)
                                        .child(t(locale, TextKey::CatManage)),
                                )
                                .child(div().flex().flex_col().gap(px(4.0)).children(
                                    cats.into_iter().map(move |cat| {
                                        let checked = member_ids.contains(&cat.id);
                                        let ws_c = ws_toggle.clone();
                                        let eid = entry_id.clone();
                                        let cid = cat.id.clone();
                                        div()
                                            .id(gpui::SharedString::from(format!(
                                                "assign-{}",
                                                cat.id
                                            )))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .px(px(8.0))
                                            .py(px(6.0))
                                            .rounded(px(RADIUS_ROW))
                                            .bg(if checked {
                                                theme.row_selected_bg
                                            } else {
                                                theme.input_bg
                                            })
                                            .text_size(px(12.0))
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
                                            .child(cat.name)
                                            .child(if checked { "✓" } else { "" })
                                    }),
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .child(div().flex_1().child(self.new_cat_input.clone()))
                                        .child(
                                            div()
                                                .id("btn-create-cat-inline")
                                                .cursor_pointer()
                                                .px(px(10.0))
                                                .py(px(5.0))
                                                .rounded(px(RADIUS_ROW))
                                                .bg(theme.accent)
                                                .text_size(px(12.0))
                                                .text_color(theme.text_on_accent)
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, window, cx| {
                                                        let name = this
                                                            .new_cat_input
                                                            .read(cx)
                                                            .text()
                                                            .to_string();
                                                        if !name.trim().is_empty() {
                                                            this.workspace.update(cx, |ws, cx| {
                                                                if let Ok(cat) =
                                                                    ws.service.create_category(
                                                                        &name, "#1854B4", "tag",
                                                                    )
                                                                {
                                                                    let _ =
                                                                        ws.service.assign_category(
                                                                            &entry_for_add,
                                                                            &cat.id,
                                                                        );
                                                                    ws.reload_data(true);
                                                                    cx.notify();
                                                                }
                                                            });
                                                            this.new_cat_input
                                                                .update(cx, |i, cx| {
                                                                    i.clear(window, cx)
                                                                });
                                                        }
                                                    }),
                                                )
                                                .child(t(locale, TextKey::CatAddCustom)),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("btn-close-cat-assign")
                                        .cursor_pointer()
                                        .self_end()
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded(px(RADIUS_ROW))
                                        .bg(theme.chip_bg)
                                        .text_size(px(12.0))
                                        .text_color(theme.text_secondary)
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                this.overlay = ActiveOverlay::None;
                                                window.focus(&this.focus_handle, cx);
                                                cx.notify();
                                            }),
                                        )
                                        .child(t(locale, TextKey::SettingClose)),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ActiveOverlay::EditEntry(_) => Some(
                div()
                    .absolute()
                    .inset_0()
                    .bg(theme.overlay_scrim)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(380.0))
                            .p(px(12.0))
                            .rounded(px(RADIUS_PANEL))
                            .bg(theme.elevated_bg)
                            .border_1()
                            .border_color(theme.border)
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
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
                                            .text_size(px(12.0))
                                            .text_color(theme.text_secondary)
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, window, cx| {
                                                    this.overlay = ActiveOverlay::None;
                                                    window.focus(&this.focus_handle, cx);
                                                    cx.notify();
                                                }),
                                            )
                                            .child(t(locale, TextKey::PreviewCancel)),
                                    )
                                    .child(
                                        div()
                                            .id("btn-edit-save")
                                            .cursor_pointer()
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(RADIUS_ROW))
                                            .bg(theme.accent)
                                            .text_size(px(12.0))
                                            .text_color(theme.text_on_accent)
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, window, cx| {
                                                    let text =
                                                        this.edit_input.read(cx).text().to_string();
                                                    if !text.is_empty() {
                                                        this.workspace.update(cx, |ws, cx| {
                                                            let _ =
                                                                ws.service.save_edited_as_new(text);
                                                            ws.reload_data(false);
                                                            cx.notify();
                                                        });
                                                    }
                                                    this.overlay = ActiveOverlay::None;
                                                    window.focus(&this.focus_handle, cx);
                                                    cx.notify();
                                                }),
                                            )
                                            .child(t(locale, TextKey::CmdEditAsNew)),
                                    ),
                            ),
                    )
                    .into_any_element(),
            ),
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
            theme_mode,
            locale,
            is_paused,
            show_onboarding,
            toggle_hotkey,
            toast,
            show_embedded_preview,
            hide_preview,
            selected,
            translation_state,
            force_load_id,
            data_dir,
        ) = {
            let ws = self.workspace.read(cx);
            let show_emb = ws.settings.preview_mode == PreviewDisplayMode::Embedded
                || (ws.settings.preview_mode == PreviewDisplayMode::FloatingBubble
                    && ws.preview_side == PlacementSide::Embedded)
                || ws.large_preview;
            (
                ws.settings.theme,
                ws.locale,
                ws.is_paused(),
                !ws.settings.onboarding_completed,
                ws.keybindings
                    .primary_label(&CommandId::TogglePanel)
                    .unwrap_or_else(|| "Ctrl+`".into()),
                ws.toast.clone(),
                show_emb,
                ws.settings.privacy.hide_preview_content,
                ws.selected_entry().cloned(),
                ws.translation.state().clone(),
                ws.force_load_large_image_id.clone(),
                ws.data_dir.clone(),
            )
        };
        let theme = ThemeTokens::resolve(theme_mode, window.appearance());

        let ws_resume = self.workspace.clone();
        let ws_onb_ok = self.workspace.clone();
        let ws_onb_priv = self.workspace.clone();
        let ws_undo = self.workspace.clone();
        let overlay = self.render_overlay(theme, locale, cx);

        div()
            .id("snipark-main-panel")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(RADIUS_PANEL))
            .bg(theme.panel_bg)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text_primary)
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_key_down))
            .when(show_onboarding, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .px(px(12.0))
                        .py(px(10.0))
                        .bg(theme.accent_soft)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.accent)
                                .child(t(locale, TextKey::OnboardingTitle)),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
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
                                .child(
                                    div()
                                        .id("onboarding-dismiss")
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(theme.accent)
                                        .text_size(px(11.0))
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
                                        .bg(theme.panel_bg)
                                        .text_size(px(11.0))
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
                        .py(px(6.0))
                        .bg(theme.warning_soft)
                        .border_b_1()
                        .border_color(theme.divider)
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.warning)
                                .child(t(locale, TextKey::PausedBannerTitle)),
                        )
                        .child(
                            div()
                                .id("paused-resume-btn")
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(theme.accent)
                                .text_size(px(11.0))
                                .text_color(theme.text_on_accent)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    ws_resume.update(cx, |ws, cx| {
                                        let _ = ws.service.resume_capture();
                                        ws.settings = ws.service.settings();
                                        ws.tray_needs_refresh = true;
                                        cx.notify();
                                    });
                                })
                                .child(t(locale, TextKey::PausedBannerResume)),
                        ),
                )
            })
            .child(self.render_category_bar(theme, locale, cx))
            .child(self.render_search_toolbar(theme, locale, cx))
            .child(self.render_list(theme, locale, cx))
            .when(show_embedded_preview, |el| {
                el.child(
                    div()
                        .h(px(148.0))
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.elevated_bg)
                        .flex()
                        .flex_col()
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
            })
            .when_some(toast, |el, notice| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.0))
                        .py(px(6.0))
                        .bg(if notice.is_error {
                            theme.danger_soft
                        } else {
                            theme.accent_soft
                        })
                        .border_t_1()
                        .border_color(theme.divider)
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(if notice.is_error {
                                    theme.danger
                                } else {
                                    theme.text_primary
                                })
                                .child(notice.message),
                        )
                        .when(notice.show_undo, |el| {
                            el.child(
                                div()
                                    .id("toast-undo-btn")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(2.0))
                                    .rounded(px(RADIUS_CHIP))
                                    .bg(theme.accent)
                                    .text_size(px(11.0))
                                    .text_color(theme.text_on_accent)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        ws_undo.update(cx, |ws, cx| ws.undo_delete(cx));
                                    })
                                    .child(t(locale, TextKey::CmdUndo)),
                            )
                        }),
                )
            })
            .child(self.render_footer(theme, locale, cx))
            .when_some(overlay, |el, ov| el.child(ov))
    }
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

    let monogram: String = app_name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    let badge_bg = if app_key == "unknown" {
        theme.text_muted
    } else {
        theme.app_badge_color(&app_key)
    };

    let rel_time = format_relative_time(entry.last_copied_at, locale);
    let meta = format_entry_meta(entry, locale);
    let summary = entry.summary.clone();
    let entry_id_ctx = entry.id.clone();

    let ws_click = workspace.clone();
    let ws_rclick = workspace.clone();
    let kind_label = match entry.kind {
        ContentKind::Code => Some("CODE"),
        ContentKind::Link => Some("URL"),
        ContentKind::Image => Some("IMG"),
        ContentKind::File => Some("FILE"),
        ContentKind::Text => None,
    };

    div()
        .id(gpui::SharedString::from(format!("row-{ix}")))
        .cursor_pointer()
        .h(px(DEFAULT_ROW_HEIGHT))
        .w_full()
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .rounded(px(RADIUS_ROW))
        .bg(if selected {
            theme.row_selected_bg
        } else {
            gpui::transparent_black()
        })
        .border(if selected { px(2.0) } else { px(1.0) })
        .border_color(if selected {
            theme.accent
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
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            ws_click.update(cx, |ws, cx| {
                ws.select_index(ix, cx);
                if event.click_count >= 2 {
                    ws.execute_paste_or_copy(false, true, false, cx);
                }
            });
        })
        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
            ws_rclick.update(cx, |ws, cx| ws.select_index(ix, cx));
            let eid = entry_id_ctx.clone();
            panel_view.update(cx, |this, cx| {
                this.overlay = ActiveOverlay::ContextMenu(eid);
                cx.notify();
            });
        })
        // 20x20 app provenance badge (03-theme.md)
        .child(
            div()
                .flex_shrink_0()
                .size(px(20.0))
                .rounded(px(RADIUS_CHIP))
                .bg(badge_bg)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(gpui::white())
                .child(monogram),
        )
        // Center summary + metadata
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(1.0))
                .child(
                    div().flex().items_center().gap(px(5.0)).min_w_0().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(if selected {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(theme.text_primary)
                            .child(summary),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(11.0))
                        .text_color(theme.text_tertiary)
                        .child(div().truncate().max_w(px(110.0)).child(app_name))
                        .when(is_inferred, |el| {
                            el.child(
                                div()
                                    .text_color(theme.warning)
                                    .child(t(locale, TextKey::SourceInferredTag)),
                            )
                        })
                        .child(meta),
                ),
        )
        // Right state micro-stamps & relative timestamp
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(4.0))
                .when_some(kind_label, |el, lbl| {
                    el.child(
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.chip_bg)
                            .font_family("monospace")
                            .text_size(px(10.0))
                            .text_color(theme.text_secondary)
                            .child(lbl),
                    )
                })
                .when(entry.is_sensitive, |el| {
                    el.child(
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.warning_soft)
                            .text_size(px(10.0))
                            .text_color(theme.warning)
                            .child(t(locale, TextKey::BadgeSensitive)),
                    )
                })
                .when(entry.pinned, |el| {
                    el.child(
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.accent_soft)
                            .text_size(px(10.0))
                            .text_color(theme.accent)
                            .child(t(locale, TextKey::BadgePinned)),
                    )
                })
                .when(entry.favorited, |el| {
                    el.child(
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.warning_soft)
                            .text_size(px(10.0))
                            .text_color(theme.warning)
                            .child(t(locale, TextKey::BadgeFavorite)),
                    )
                })
                .when(entry.locked, |el| {
                    el.child(
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(theme.chip_bg)
                            .text_size(px(10.0))
                            .text_color(theme.text_secondary)
                            .child(t(locale, TextKey::BadgeLocked)),
                    )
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
