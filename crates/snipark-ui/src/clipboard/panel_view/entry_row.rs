use gpui::{AnyElement, Entity, MouseButton, div, prelude::*, px, rgba};
use snipark_domain::{
    ContentKind, Entry, ResolvedLocale, SourceConfidence, SourceFilter, detect_code_language,
    parse_color,
};
use snipark_i18n::{TextKey, t};

use super::{ActiveOverlay, MainPanelView};
use crate::clipboard::preview_view::{content_kind_icon, format_entry_meta, format_relative_time};
use crate::clipboard::workspace::WorkspaceModel;
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::GLASS_SHADOW_PAD;
use crate::shared::theme::{RADIUS_ROW, ThemeTokens};
use crate::shared::ui_kit::simple_tooltip;

/// Parameters for [`render_entry_row`], encapsulating row geometry, visual state, and callbacks.
pub(super) struct EntryRowProps<'a> {
    pub ix: usize,
    pub entry: &'a Entry,
    pub selected: bool,
    pub row_h: f32,
    pub quick_index: Option<usize>,
    pub source_filter: &'a SourceFilter,
    pub local_device_id: Option<&'a str>,
    pub theme: ThemeTokens,
    pub locale: ResolvedLocale,
    pub workspace: Entity<WorkspaceModel>,
    pub panel: Entity<MainPanelView>,
}

/// Renders a single clipboard history list row with anti-swallow app/type icon tile,
/// two-line summary + metadata, tooltipped status badges, quick-paste index cue, and tabular time.
pub(super) fn render_entry_row(props: EntryRowProps<'_>) -> AnyElement {
    let EntryRowProps {
        ix,
        entry,
        selected,
        row_h,
        quick_index,
        source_filter,
        local_device_id,
        theme,
        locale,
        workspace,
        panel,
    } = props;

    let occ = entry.matched_occurrence(source_filter);
    let app_key = occ
        .and_then(|o| o.app.as_ref().map(|a| a.app_key.as_str()))
        .unwrap_or("unknown");
    let app_name = occ
        .and_then(|o| o.app.as_ref().map(|a| a.display_name.clone()))
        .unwrap_or_else(|| t(locale, TextKey::SourceUnknown).to_string());
    let inferred = occ.is_some_and(|o| o.confidence == SourceConfidence::Inferred);
    let remote_device_name = occ.and_then(|o| {
        let dev_id = o.origin_device_id.as_deref()?;
        if local_device_id == Some(dev_id) {
            return None;
        }
        o.origin_device_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });

    let (tile_bg, tile_fg) = theme.app_tile_style(app_key, entry.kind);
    let monogram = app_name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string());
    let summary = if entry.summary.is_empty() {
        format_entry_meta(entry, locale)
    } else {
        entry.summary.clone()
    };
    let meta = format_entry_meta(entry, locale);
    let rel_time = format_relative_time(entry.last_copied_at, locale);

    let detected_color = matches!(entry.kind, ContentKind::Text | ContentKind::Code)
        .then(|| entry.plain_text().and_then(parse_color))
        .flatten();
    let detected_lang = (entry.kind == ContentKind::Code)
        .then(|| entry.plain_text().and_then(detect_code_language))
        .flatten();

    let leading_tile: AnyElement = if let Some(col) = detected_color {
        let border_c = if col.perceived_luma() > 0.72 {
            rgba(0x00000033)
        } else {
            rgba(0xFFFFFF33)
        };
        div()
            .size(px(26.0))
            .rounded(px(7.0))
            .bg(rgba(col.to_rgba_u32()))
            .border_1()
            .border_color(border_c)
            .into_any_element()
    } else if entry.kind == ContentKind::Text && app_key != "unknown" {
        div()
            .size(px(26.0))
            .rounded(px(7.0))
            .bg(tile_bg)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.5))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(tile_fg)
            .child(monogram.unwrap_or_else(|| "T".into()))
            .into_any_element()
    } else {
        div()
            .size(px(26.0))
            .rounded(px(7.0))
            .bg(tile_bg)
            .flex()
            .items_center()
            .justify_center()
            .child(icon(content_kind_icon(entry.kind), 13.5, tile_fg))
            .into_any_element()
    };

    let ws_down = workspace.clone();
    let ws_click = workspace.clone();
    let ws_rclick = workspace;
    let panel_down = panel.clone();
    let panel_click = panel.clone();
    let panel_rclick = panel;
    let entry_id_rclick = entry.id.clone();

    let badge_icon = |id_prefix: &'static str, ic: Icon, color: gpui::Hsla, tip: TextKey| {
        div()
            .id((id_prefix, ix))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .tooltip(move |_, cx| simple_tooltip(t(locale, tip), theme, cx))
            .child(icon(ic, 11.0, color))
    };

    div()
        .id(("entry-row", ix))
        .relative()
        .cursor_pointer()
        .w_full()
        .h(px(row_h))
        .pl(px(11.0))
        .pr(px(10.0))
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
        .flex()
        .items_center()
        .gap(px(9.0))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            ws_down.update(cx, |ws, cx| ws.select_index(ix, cx));
            // Always return focus from search_input to the list so Space/Delete/Arrows work immediately.
            panel_down.update(cx, |this, cx| this.focus_list(window, cx));
        })
        .on_click(move |ev, window, cx| {
            if ev.click_count() >= 2 {
                cx.stop_propagation();
                panel_click.update(cx, |this, cx| this.release_panel_images(window, cx));
                ws_click.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, true, false, Some(window), cx);
                });
            }
        })
        .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
            ws_rclick.update(cx, |ws, cx| ws.select_index(ix, cx));
            let anchor = (
                (ev.position.x.as_f32() - GLASS_SHADOW_PAD).max(0.0),
                (ev.position.y.as_f32() - GLASS_SHADOW_PAD).max(0.0),
            );
            let id = entry_id_rclick.clone();
            panel_rclick.update(cx, |this, cx| {
                this.set_overlay(
                    ActiveOverlay::ContextMenu {
                        entry_id: id,
                        anchor,
                    },
                    Some(window),
                    cx,
                );
                this.focus_list(window, cx);
            });
        })
        // Crisp 3px Cobalt focus rail on selected row (borderless Liquid Glass hierarchy)
        .when(selected, |el| {
            el.child(
                div()
                    .absolute()
                    .left(px(3.0))
                    .top(px(10.0))
                    .bottom(px(10.0))
                    .w(px(3.0))
                    .rounded_full()
                    .bg(theme.accent),
            )
        })
        // Solid anti-swallow app/type icon tile or live E05 color swatch
        .child(div().flex_shrink_0().child(leading_tile))
        // Center two-line summary + metadata
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(13.0))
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
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(px(11.0))
                        .text_color(theme.text_tertiary)
                        .child(
                            div()
                                .max_w(px(112.0))
                                .truncate()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(app_name),
                        )
                        .when_some(detected_lang, |el, lang| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(4.0))
                                    .py(px(0.5))
                                    .rounded(px(3.0))
                                    .bg(theme.chip_bg)
                                    .font_family("monospace")
                                    .text_size(px(9.5))
                                    .text_color(theme.text_secondary)
                                    .child(lang.label()),
                            )
                        })
                        .when_some(remote_device_name, |el, dev_name| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(84.0))
                                    .truncate()
                                    .px(px(4.0))
                                    .py(px(0.5))
                                    .rounded(px(3.0))
                                    .bg(theme.accent_soft)
                                    .text_size(px(9.5))
                                    .text_color(theme.accent)
                                    .child(dev_name),
                            )
                        })
                        .when(inferred, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(4.0))
                                    .py(px(0.5))
                                    .rounded(px(3.0))
                                    .bg(theme.chip_bg)
                                    .text_size(px(9.5))
                                    .text_color(theme.text_tertiary)
                                    .child(t(locale, TextKey::SourceInferredTag)),
                            )
                        })
                        .child(div().text_color(theme.text_muted).child("·"))
                        .child(div().min_w_0().flex_1().truncate().child(meta)),
                ),
        )
        // Right semantic status indicators, quick-paste index cue, & tabular relative timestamp
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(5.0))
                .when(entry.is_sensitive, |el| {
                    el.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(theme.warning_soft)
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.warning)
                            .child(t(locale, TextKey::BadgeSensitive)),
                    )
                })
                .when(entry.pinned, |el| {
                    el.child(badge_icon(
                        "row-pin-badge",
                        Icon::PinFilled,
                        theme.accent,
                        TextKey::BadgePinned,
                    ))
                })
                .when(entry.favorited, |el| {
                    el.child(badge_icon(
                        "row-fav-badge",
                        Icon::StarFilled,
                        theme.warning,
                        TextKey::BadgeFavorite,
                    ))
                })
                .when(entry.locked, |el| {
                    el.child(badge_icon(
                        "row-lock-badge",
                        Icon::Lock,
                        theme.text_secondary,
                        TextKey::BadgeLocked,
                    ))
                })
                .when_some(quick_index, |el, num| {
                    el.child(
                        div()
                            .min_w(px(14.0))
                            .h(px(15.0))
                            .px(px(3.0))
                            .rounded(px(4.0))
                            .bg(theme.keycap_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family("monospace")
                            .text_size(px(9.5))
                            .text_color(if selected {
                                theme.text_secondary
                            } else {
                                theme.text_muted
                            })
                            .child(num.to_string()),
                    )
                })
                .child(
                    div()
                        .min_w(px(36.0))
                        .flex()
                        .justify_end()
                        .font_family("monospace")
                        .text_size(px(10.5))
                        .text_color(theme.text_tertiary)
                        .child(rel_time),
                ),
        )
        .into_any_element()
}
