use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Focusable, KeyDownEvent, MouseButton,
    RenderImage, Window, div, ease_out_quint, prelude::*, px, sampled_easing,
};
use snipark_domain::{
    CommandId, ContentKind, Entry, EntryId, GlassSettings, KeybindingProfile, ResolvedLocale,
    SourceFilter, TextTransform,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_storage::SourceFacet;

use super::MainPanelView;
use crate::clipboard::workspace::text_transform_label_key;
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    OVERLAY_SHADOW_PAD, SPRING_POPOVER_ENTER, motion_duration_ms, spring_for_motion,
};
use crate::shared::theme::{RADIUS_CHIP, RADIUS_MENU_ITEM, RADIUS_POPOVER, ThemeTokens};
use crate::shared::ui_kit::{
    BannerTone, SolidButtonTone, format_keycap_label, render_glass_backdrop_outset,
    render_overlay_dismiss_scrim, solid_button, status_banner, subtle_button,
};

#[derive(Debug, Clone, PartialEq)]
pub(super) enum ActiveOverlay {
    None,
    SourceDropdown,
    ContextMenu {
        entry_id: EntryId,
        anchor: (f32, f32),
    },
    TextTransformMenu {
        entry_id: EntryId,
        anchor: (f32, f32),
    },
    CategoryAssign(EntryId),
    EditEntry(EntryId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OverlayKindTag {
    SourceDropdown,
    ContextMenu,
    TextTransformMenu,
    CategoryAssign,
    EditEntry,
}

pub(super) struct OverlayGlassCache {
    pub key: (OverlayKindTag, u64, i32, i32, i32, i32, bool, GlassSettings),
    pub image: Option<Arc<RenderImage>>,
}

#[derive(Clone)]
pub(super) enum ContextAction {
    Paste,
    PastePlain,
    Copy,
    EditAsNew,
    OpenTextTransforms,
    Translate,
    PinImage,
    ReannotateImage,
    RunOcr,
    CopyOcrText,
    TranslateOcrText,
    AssignCategory,
    TogglePin,
    ToggleFavorite,
    ToggleLock,
    Reclassify(ContentKind),
    BlacklistSource,
    SendFileToPeer,
    DownloadFullImage,
    Delete,
    DeleteGlobal,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ContextMenuCaps {
    pub has_pin_image: bool,
    pub has_reannotate_image: bool,
    pub has_run_ocr: bool,
    pub has_send_file: bool,
    pub has_delete_global: bool,
    pub can_download_full_image: bool,
}

pub(super) struct ContextItem {
    pub id: &'static str,
    pub icon: Icon,
    pub label: String,
    pub shortcut: Option<String>,
    pub danger: bool,
    pub divider_before: bool,
    pub action: ContextAction,
}

/// Computes pointer-anchored `(left, top, max_height)` for the context menu inside the panel,
/// flipping upward/leftward near the bottom or right edges with crisp `8px` breathing margins.
pub(super) fn clamp_context_menu_rect(
    anchor: (f32, f32),
    menu_w: f32,
    est_h: f32,
    panel_w: f32,
    panel_h: f32,
) -> (f32, f32, f32) {
    let margin = 8.0f32;
    let max_h = (panel_h - margin * 2.0).max(120.0);
    let clamped_h = est_h.min(max_h);
    let x = if anchor.0 + menu_w <= panel_w - margin {
        anchor.0.max(margin)
    } else {
        (anchor.0 - menu_w).clamp(margin, (panel_w - menu_w - margin).max(margin))
    };
    let y = if anchor.1 + clamped_h <= panel_h - margin {
        anchor.1.max(margin)
    } else {
        (anchor.1 - clamped_h).clamp(margin, (panel_h - clamped_h - margin).max(margin))
    };
    (x, y, max_h)
}

pub(super) fn filtered_source_facets(facets: &[SourceFacet], query: &str) -> Vec<SourceFacet> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return facets.to_vec();
    }
    facets
        .iter()
        .filter(|f| {
            f.display_name.to_ascii_lowercase().contains(&q)
                || f.app_key.to_ascii_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

pub(super) fn build_context_items(
    entry: &Entry,
    source_filter: &SourceFilter,
    keybindings: &KeybindingProfile,
    locale: ResolvedLocale,
    caps: ContextMenuCaps,
) -> Vec<ContextItem> {
    let ContextMenuCaps {
        has_pin_image,
        has_reannotate_image,
        has_run_ocr,
        has_send_file,
        has_delete_global,
        can_download_full_image,
    } = caps;
    let sc = |cmd: &CommandId| {
        keybindings
            .primary_label(cmd)
            .map(|raw| format_keycap_label(&raw))
    };
    let can_edit_text = matches!(
        entry.kind,
        ContentKind::Text | ContentKind::Code | ContentKind::Link
    ) && entry.plain_text().is_some();
    let is_image = entry.kind == ContentKind::Image;
    let has_ocr_text = is_image
        && entry
            .ocr_text
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());

    let reclassify_target = match entry.kind {
        ContentKind::Text => Some((ContentKind::Code, TextKey::CmdReclassifyCode)),
        ContentKind::Code => Some((ContentKind::Text, TextKey::CmdReclassifyText)),
        _ => None,
    };
    let source_app_name = entry
        .matched_occurrence(source_filter)
        .and_then(|o| o.app.as_ref())
        .map(|a| a.display_name.clone());

    let mut items = Vec::with_capacity(14);
    items.push(ContextItem {
        id: "ctx-paste",
        icon: Icon::Clipboard,
        label: t(locale, TextKey::CmdPaste).into(),
        shortcut: sc(&CommandId::PasteSelected),
        danger: false,
        divider_before: false,
        action: ContextAction::Paste,
    });
    if can_edit_text {
        items.push(ContextItem {
            id: "ctx-paste-plain",
            icon: Icon::FileText,
            label: t(locale, TextKey::CmdPastePlain).into(),
            shortcut: sc(&CommandId::PastePlainText),
            danger: false,
            divider_before: false,
            action: ContextAction::PastePlain,
        });
    }
    items.push(ContextItem {
        id: "ctx-copy",
        icon: Icon::Copy,
        label: t(locale, TextKey::CmdCopy).into(),
        shortcut: sc(&CommandId::CopySelected),
        danger: false,
        divider_before: false,
        action: ContextAction::Copy,
    });
    if can_edit_text {
        items.push(ContextItem {
            id: "ctx-edit",
            icon: Icon::Pencil,
            label: t(locale, TextKey::CmdEditAsNew).into(),
            shortcut: sc(&CommandId::EditEntry),
            danger: false,
            divider_before: true,
            action: ContextAction::EditAsNew,
        });
        items.push(ContextItem {
            id: "ctx-text-transforms",
            icon: Icon::Sparkles,
            label: t(locale, TextKey::CmdTextTransforms).into(),
            shortcut: Some("▸".into()),
            danger: false,
            divider_before: false,
            action: ContextAction::OpenTextTransforms,
        });
        items.push(ContextItem {
            id: "ctx-translate",
            icon: Icon::Languages,
            label: t(locale, TextKey::CmdTranslate).into(),
            shortcut: sc(&CommandId::TranslateToggle),
            danger: false,
            divider_before: false,
            action: ContextAction::Translate,
        });
    }

    if is_image {
        let mut first_img_action = true;
        if has_pin_image {
            items.push(ContextItem {
                id: "ctx-pin-image",
                icon: Icon::Pin,
                label: t(locale, TextKey::CmdPinImage).into(),
                shortcut: None,
                danger: false,
                divider_before: first_img_action,
                action: ContextAction::PinImage,
            });
            first_img_action = false;
        }
        if has_reannotate_image {
            items.push(ContextItem {
                id: "ctx-reannotate-image",
                icon: Icon::Pencil,
                label: t(locale, TextKey::CmdReannotateImage).into(),
                shortcut: None,
                danger: false,
                divider_before: first_img_action,
                action: ContextAction::ReannotateImage,
            });
            first_img_action = false;
        }
        if has_run_ocr {
            items.push(ContextItem {
                id: "ctx-run-ocr",
                icon: Icon::ScanText,
                label: t(locale, TextKey::CmdRunOcr).into(),
                shortcut: None,
                danger: false,
                divider_before: first_img_action,
                action: ContextAction::RunOcr,
            });
            first_img_action = false;
        }
        if can_download_full_image {
            items.push(ContextItem {
                id: "ctx-download-full-img",
                icon: Icon::Download,
                label: t(locale, TextKey::SyncDownloadFullImageBtn).into(),
                shortcut: None,
                danger: false,
                divider_before: first_img_action,
                action: ContextAction::DownloadFullImage,
            });
            first_img_action = false;
        }
        if has_ocr_text {
            items.push(ContextItem {
                id: "ctx-copy-ocr",
                icon: Icon::Copy,
                label: t(locale, TextKey::CmdCopyOcrText).into(),
                shortcut: None,
                danger: false,
                divider_before: first_img_action,
                action: ContextAction::CopyOcrText,
            });
            items.push(ContextItem {
                id: "ctx-translate-ocr",
                icon: Icon::Languages,
                label: t(locale, TextKey::CmdTranslateOcrText).into(),
                shortcut: sc(&CommandId::TranslateToggle),
                danger: false,
                divider_before: false,
                action: ContextAction::TranslateOcrText,
            });
        }
    }

    if entry.kind == ContentKind::File && has_send_file {
        items.push(ContextItem {
            id: "ctx-send-file-peer",
            icon: Icon::Globe,
            label: t(locale, TextKey::SyncMenuSendFile).into(),
            shortcut: None,
            danger: false,
            divider_before: true,
            action: ContextAction::SendFileToPeer,
        });
    }

    items.push(ContextItem {
        id: "ctx-category",
        icon: Icon::Tag,
        label: t(locale, TextKey::CmdAssignCategory).into(),
        shortcut: sc(&CommandId::AssignCategory),
        danger: false,
        divider_before: true,
        action: ContextAction::AssignCategory,
    });
    items.push(ContextItem {
        id: "ctx-pin",
        icon: if entry.pinned {
            Icon::PinFilled
        } else {
            Icon::Pin
        },
        label: t(
            locale,
            if entry.pinned {
                TextKey::CmdUnpin
            } else {
                TextKey::CmdPin
            },
        )
        .into(),
        shortcut: sc(&CommandId::TogglePin),
        danger: false,
        divider_before: false,
        action: ContextAction::TogglePin,
    });
    items.push(ContextItem {
        id: "ctx-fav",
        icon: if entry.favorited {
            Icon::StarFilled
        } else {
            Icon::Star
        },
        label: t(
            locale,
            if entry.favorited {
                TextKey::CmdUnfavorite
            } else {
                TextKey::CmdFavorite
            },
        )
        .into(),
        shortcut: sc(&CommandId::ToggleFavorite),
        danger: false,
        divider_before: false,
        action: ContextAction::ToggleFavorite,
    });
    items.push(ContextItem {
        id: "ctx-lock",
        icon: Icon::Lock,
        label: t(
            locale,
            if entry.locked {
                TextKey::CmdUnlock
            } else {
                TextKey::CmdLock
            },
        )
        .into(),
        shortcut: sc(&CommandId::ToggleLock),
        danger: false,
        divider_before: false,
        action: ContextAction::ToggleLock,
    });

    if let Some((target_kind, key)) = reclassify_target {
        items.push(ContextItem {
            id: "ctx-reclassify",
            icon: Icon::Code,
            label: t(locale, key).into(),
            shortcut: None,
            danger: false,
            divider_before: true,
            action: ContextAction::Reclassify(target_kind),
        });
    }

    if let Some(app_name) = source_app_name {
        items.push(ContextItem {
            id: "ctx-blacklist",
            icon: Icon::Shield,
            label: t_args(locale, TextKey::CmdBlacklistSource, &[("app", &app_name)]),
            shortcut: None,
            danger: false,
            divider_before: reclassify_target.is_none(),
            action: ContextAction::BlacklistSource,
        });
    }

    items.push(ContextItem {
        id: "ctx-delete",
        icon: Icon::Trash,
        label: t(locale, TextKey::CmdDelete).into(),
        shortcut: sc(&CommandId::DeleteEntry),
        danger: true,
        divider_before: true,
        action: ContextAction::Delete,
    });
    if has_delete_global {
        items.push(ContextItem {
            id: "ctx-delete-global",
            icon: Icon::Trash,
            label: t(locale, TextKey::SyncMenuDeleteAllDevices).into(),
            shortcut: None,
            danger: true,
            divider_before: false,
            action: ContextAction::DeleteGlobal,
        });
    }

    items
}

fn entry_missing_local_image(entry: &Entry, data_dir: &std::path::Path) -> bool {
    entry.kind == ContentKind::Image
        && entry
            .image_attachment()
            .is_some_and(|att| !data_dir.join("attachments").join(&att.rel_path).is_file())
}

impl MainPanelView {
    pub(super) fn handle_overlay_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let is_macos = snipark_platform::is_macos();
        let primary = if is_macos {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };

        if ks.key == "escape" {
            self.close_overlay_and_refocus(window, cx);
            cx.stop_propagation();
            return;
        }

        match self.overlay.clone() {
            ActiveOverlay::None => {}
            ActiveOverlay::SourceDropdown => {
                let query = self.source_search_input.read(cx).text().to_string();
                let (facets, devices) = {
                    let ws = self.workspace.read(cx);
                    (
                        filtered_source_facets(&ws.source_facets, &query),
                        ws.known_devices.clone(),
                    )
                };
                let dev_rows = if devices.is_empty() {
                    0
                } else {
                    1 + devices.len()
                };
                let total = 2 + facets.len() + dev_rows;
                match ks.key.as_str() {
                    "down" => {
                        if total > 0 {
                            self.overlay_selected_idx = (self.overlay_selected_idx + 1) % total;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        if total > 0 {
                            self.overlay_selected_idx =
                                (self.overlay_selected_idx + total - 1) % total;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "enter" => {
                        self.activate_source_dropdown_index(
                            self.overlay_selected_idx,
                            &facets,
                            &devices,
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }
            ActiveOverlay::ContextMenu { entry_id, .. } => {
                let (entry_opt, src_filter, keybindings, locale, caps) = {
                    let ws = self.workspace.read(cx);
                    let entry_opt = ws.entries.iter().find(|e| e.id == entry_id).cloned();
                    let can_dl = ws.host_callbacks.on_download_pending_attachment.is_some()
                        && entry_opt
                            .as_ref()
                            .is_some_and(|e| entry_missing_local_image(e, &ws.data_dir));
                    let caps = ContextMenuCaps {
                        has_pin_image: ws.host_callbacks.on_pin_image_entry.is_some(),
                        has_reannotate_image: ws.host_callbacks.on_reannotate_image_entry.is_some(),
                        has_run_ocr: ws.host_callbacks.on_run_ocr_entry.is_some(),
                        has_send_file: ws.host_callbacks.on_send_file_to_peer.is_some(),
                        has_delete_global: ws.host_callbacks.on_delete_entry_global.is_some(),
                        can_download_full_image: can_dl,
                    };
                    (
                        entry_opt,
                        ws.source_filter.clone(),
                        ws.keybindings.clone(),
                        ws.locale,
                        caps,
                    )
                };
                let Some(entry) = entry_opt else {
                    self.close_overlay_and_refocus(window, cx);
                    return;
                };
                let items = build_context_items(&entry, &src_filter, &keybindings, locale, caps);
                let total = items.len();
                match ks.key.as_str() {
                    "down" => {
                        if total > 0 {
                            self.overlay_selected_idx = (self.overlay_selected_idx + 1) % total;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        if total > 0 {
                            self.overlay_selected_idx =
                                (self.overlay_selected_idx + total - 1) % total;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(item) = items.get(self.overlay_selected_idx) {
                            self.execute_context_action(&entry, item.action.clone(), window, cx);
                        }
                        cx.stop_propagation();
                    }
                    "right" => {
                        if let Some(item) = items.get(self.overlay_selected_idx)
                            && matches!(item.action, ContextAction::OpenTextTransforms)
                        {
                            self.execute_context_action(&entry, item.action.clone(), window, cx);
                            cx.stop_propagation();
                        }
                    }
                    _ => {}
                }
            }
            ActiveOverlay::TextTransformMenu { entry_id, anchor } => {
                let total = TextTransform::ALL.len();
                match ks.key.as_str() {
                    "down" => {
                        self.overlay_selected_idx = (self.overlay_selected_idx + 1) % total;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "up" => {
                        self.overlay_selected_idx = (self.overlay_selected_idx + total - 1) % total;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "left" => {
                        self.set_overlay(
                            ActiveOverlay::ContextMenu { entry_id, anchor },
                            Some(window),
                            cx,
                        );
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(&tf) = TextTransform::ALL.get(self.overlay_selected_idx) {
                            let raw_opt = self
                                .workspace
                                .read(cx)
                                .entries
                                .iter()
                                .find(|e| e.id == entry_id)
                                .and_then(|e| e.plain_text().map(str::to_string));
                            self.close_overlay_and_refocus(window, cx);
                            if let Some(raw) = raw_opt {
                                self.workspace
                                    .update(cx, |ws, cx| ws.copy_transformed_text(&raw, tf, cx));
                            }
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }
            ActiveOverlay::CategoryAssign(entry_id) => {
                let input_focused = self.new_cat_input.focus_handle(cx).is_focused(window);
                let cats = self.workspace.read(cx).custom_categories.clone();
                let total = cats.len();
                match ks.key.as_str() {
                    "down" => {
                        if total > 0 {
                            if input_focused {
                                self.focus_list(window, cx);
                            }
                            self.overlay_selected_idx = (self.overlay_selected_idx + 1) % total;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        if total > 0 {
                            if input_focused {
                                self.focus_list(window, cx);
                            }
                            self.overlay_selected_idx =
                                (self.overlay_selected_idx + total - 1) % total;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "space" | "enter" if !input_focused => {
                        if let Some(cat) = cats.get(self.overlay_selected_idx) {
                            self.toggle_entry_category(&entry_id, &cat.id, cx);
                        }
                        cx.stop_propagation();
                    }
                    "tab" => {
                        if input_focused {
                            self.focus_list(window, cx);
                        } else {
                            let h = self.new_cat_input.focus_handle(cx);
                            window.focus(&h, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }
            ActiveOverlay::EditEntry(_) => {
                if ks.key == "enter" && primary {
                    self.commit_edit_entry(window, cx);
                    cx.stop_propagation();
                }
            }
        }
    }

    pub(super) fn activate_source_dropdown_index(
        &mut self,
        idx: usize,
        facets: &[SourceFacet],
        devices: &[(String, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dev_start = 2 + facets.len();
        if idx < dev_start {
            let next_filter = match idx {
                0 => SourceFilter::All,
                1 => SourceFilter::Unknown,
                n => facets
                    .get(n - 2)
                    .map(|f| SourceFilter::Apps(vec![f.app_key.clone()]))
                    .unwrap_or(SourceFilter::All),
            };
            self.workspace
                .update(cx, |ws, cx| ws.set_source_filter(next_filter, cx));
        } else {
            let dev_idx = idx - dev_start;
            let next_dev = if dev_idx == 0 {
                None
            } else {
                devices.get(dev_idx - 1).map(|(id, _)| id.clone())
            };
            self.workspace
                .update(cx, |ws, cx| ws.set_device_filter(next_dev, cx));
        }
        self.close_overlay_and_refocus(window, cx);
    }

    pub(super) fn execute_context_action(
        &mut self,
        entry: &Entry,
        action: ContextAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ContextAction::Paste => {
                self.close_overlay_and_refocus(window, cx);
                self.release_panel_images(window, cx);
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, true, false, Some(window), cx);
                });
            }
            ContextAction::PastePlain => {
                self.close_overlay_and_refocus(window, cx);
                self.release_panel_images(window, cx);
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(true, true, false, Some(window), cx);
                });
            }
            ContextAction::Copy => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace.update(cx, |ws, cx| {
                    ws.execute_paste_or_copy(false, false, true, Some(window), cx);
                });
            }
            ContextAction::EditAsNew => {
                self.open_edit_overlay(entry, window, cx);
            }
            ContextAction::OpenTextTransforms => {
                let anchor = match self.overlay {
                    ActiveOverlay::ContextMenu { anchor, .. } => anchor,
                    _ => (120.0, 120.0),
                };
                self.set_overlay(
                    ActiveOverlay::TextTransformMenu {
                        entry_id: entry.id.clone(),
                        anchor,
                    },
                    Some(window),
                    cx,
                );
            }
            ContextAction::Translate => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace
                    .update(cx, |ws, cx| ws.trigger_translation(false, cx));
            }
            ContextAction::PinImage => {
                self.close_overlay_and_refocus(window, cx);
                let cb = self
                    .workspace
                    .read(cx)
                    .host_callbacks
                    .on_pin_image_entry
                    .clone();
                if let Some(f) = cb {
                    f(entry.id.clone(), cx);
                }
            }
            ContextAction::ReannotateImage => {
                self.close_overlay_and_refocus(window, cx);
                let cb = self
                    .workspace
                    .read(cx)
                    .host_callbacks
                    .on_reannotate_image_entry
                    .clone();
                if let Some(f) = cb {
                    f(entry.id.clone(), cx);
                }
            }
            ContextAction::RunOcr => {
                self.close_overlay_and_refocus(window, cx);
                let cb = self
                    .workspace
                    .read(cx)
                    .host_callbacks
                    .on_run_ocr_entry
                    .clone();
                if let Some(f) = cb {
                    f(entry.id.clone(), cx);
                }
            }
            ContextAction::CopyOcrText => {
                self.close_overlay_and_refocus(window, cx);
                let id = entry.id.clone();
                self.workspace
                    .update(cx, |ws, cx| ws.copy_ocr_text(&id, cx));
            }
            ContextAction::TranslateOcrText => {
                self.close_overlay_and_refocus(window, cx);
                let id = entry.id.clone();
                self.workspace
                    .update(cx, |ws, cx| ws.translate_ocr_text(&id, cx));
            }
            ContextAction::AssignCategory => {
                self.open_category_assign_overlay(entry.id.clone(), window, cx);
            }
            ContextAction::TogglePin => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace
                    .update(cx, |ws, cx| ws.toggle_pin_selected(cx));
            }
            ContextAction::ToggleFavorite => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace
                    .update(cx, |ws, cx| ws.toggle_favorite_selected(cx));
            }
            ContextAction::ToggleLock => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace
                    .update(cx, |ws, cx| ws.toggle_lock_selected(cx));
            }
            ContextAction::Reclassify(kind) => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace
                    .update(cx, |ws, cx| ws.reclassify_selected(kind, cx));
            }
            ContextAction::BlacklistSource => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace
                    .update(cx, |ws, cx| ws.blacklist_selected_source(cx));
            }
            ContextAction::SendFileToPeer => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace
                    .update(cx, |ws, cx| ws.send_selected_file_to_peer(cx));
            }
            ContextAction::DownloadFullImage => {
                self.close_overlay_and_refocus(window, cx);
                if let Some(att_id) = entry.image_attachment().map(|a| a.attachment_id.clone()) {
                    let cb = self
                        .workspace
                        .read(cx)
                        .host_callbacks
                        .on_download_pending_attachment
                        .clone();
                    if let Some(f) = cb {
                        f(att_id, cx);
                    }
                }
            }
            ContextAction::Delete => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace.update(cx, |ws, cx| ws.delete_selected(cx));
            }
            ContextAction::DeleteGlobal => {
                self.close_overlay_and_refocus(window, cx);
                self.workspace
                    .update(cx, |ws, cx| ws.delete_selected_global(cx));
            }
        }
    }

    fn toggle_entry_category(&mut self, entry_id: &EntryId, cat_id: &str, cx: &mut Context<Self>) {
        self.workspace.update(cx, |ws, cx| {
            let assigned = ws
                .entries
                .iter()
                .find(|e| &e.id == entry_id)
                .is_some_and(|e| e.category_ids.iter().any(|c| c == cat_id));
            if assigned {
                let _ = ws.service.remove_category(entry_id, cat_id);
            } else {
                let _ = ws.service.assign_category(entry_id, cat_id);
            }
            if let Some(cb) = ws.host_callbacks.on_entry_category_changed.clone() {
                cb(entry_id.clone(), cat_id.to_string(), !assigned, cx);
            }
            ws.reload_data(true);
            cx.notify();
        });
    }

    pub(super) fn commit_new_category(
        &mut self,
        entry_id: EntryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.new_cat_input.read(cx).text().trim().to_string();
        if name.is_empty() {
            let loc = self.workspace.read(cx).locale;
            self.cat_assign_error = Some(t(loc, TextKey::ErrCategoryEmpty).to_string());
            cx.notify();
            return;
        }
        let res = self.workspace.update(cx, |ws, cx| {
            match ws.service.create_category(&name, "#2563EB", "tag") {
                Ok(cat) => {
                    let _ = ws.service.assign_category(&entry_id, &cat.id);
                    if let Some(cb) = ws.host_callbacks.on_category_upserted.clone() {
                        cb(cat.clone(), cx);
                    }
                    if let Some(cb) = ws.host_callbacks.on_entry_category_changed.clone() {
                        cb(entry_id.clone(), cat.id, true, cx);
                    }
                    ws.reload_data(true);
                    cx.notify();
                    Ok(())
                }
                Err(err) => Err(ws.localize_app_error(&err)),
            }
        });
        match res {
            Ok(()) => {
                self.cat_assign_error = None;
                self.new_cat_input
                    .update(cx, |inp, cx| inp.clear(window, cx));
            }
            Err(msg) => {
                self.cat_assign_error = Some(msg);
            }
        }
        cx.notify();
    }

    pub(super) fn commit_edit_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.edit_input.read(cx).text().to_string();
        if text.trim().is_empty() {
            return;
        }
        self.workspace.update(cx, |ws, cx| {
            let _ = ws.service.save_edited_as_new(text);
            ws.reload_data(false);
            let msg = t(ws.locale, TextKey::ToastSaved).to_string();
            ws.show_toast(msg, false, false, cx);
        });
        self.close_overlay_and_refocus(window, cx);
    }

    pub(super) fn render_overlay(
        &mut self,
        glass_settings: GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match self.overlay.clone() {
            ActiveOverlay::None => None,
            ActiveOverlay::SourceDropdown => {
                Some(self.render_source_dropdown(glass_settings, theme, locale, cx))
            }
            ActiveOverlay::ContextMenu { entry_id, anchor } => {
                Some(self.render_context_menu(entry_id, anchor, glass_settings, theme, locale, cx))
            }
            ActiveOverlay::TextTransformMenu { entry_id, anchor } => {
                Some(self.render_text_transform_menu(
                    entry_id,
                    anchor,
                    glass_settings,
                    theme,
                    locale,
                    cx,
                ))
            }
            ActiveOverlay::CategoryAssign(entry_id) => {
                Some(self.render_category_assign(entry_id, glass_settings, theme, locale, cx))
            }
            ActiveOverlay::EditEntry(entry_id) => {
                Some(self.render_edit_modal(entry_id, glass_settings, theme, locale, cx))
            }
        }
    }

    fn render_source_dropdown(
        &mut self,
        glass_settings: GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (all_facets, active, active_dev, devices, panel_w) = {
            let ws = self.workspace.read(cx);
            (
                ws.source_facets.clone(),
                ws.source_filter.clone(),
                ws.device_filter.clone(),
                ws.known_devices.clone(),
                ws.panel_bounds.size.width.max(360.0),
            )
        };
        let query = self.source_search_input.read(cx).text().to_string();
        let facets = filtered_source_facets(&all_facets, &query);
        let dev_rows = if devices.is_empty() {
            0
        } else {
            1 + devices.len()
        };
        let total = 2 + facets.len() + dev_rows;
        let kb_idx = self.overlay_selected_idx.min(total.saturating_sub(1));

        let menu_w = 248.0f32;
        let est_h = (52.0 + (total as f32) * 32.0 + 18.0).clamp(112.0, 320.0);
        let menu_x = (panel_w - menu_w - 12.0).max(8.0);
        let menu_y = 48.0f32;
        let glass_img = self.ensure_overlay_glass(
            OverlayKindTag::SourceDropdown,
            (menu_x, menu_y, menu_w, est_h),
            glass_settings,
            theme.is_dark,
            cx,
        );

        let all_active = active == SourceFilter::All;
        let unk_active = active == SourceFilter::Unknown;
        let facets_for_clicks = facets.clone();
        let devices_for_clicks = devices.clone();

        let dropdown_row = |id: gpui::SharedString,
                            idx: usize,
                            is_active: bool,
                            dot_color: Option<gpui::Hsla>,
                            label: String,
                            count: Option<u64>,
                            cx: &mut Context<Self>| {
            let highlighted = kb_idx == idx;
            let facets_c = facets_for_clicks.clone();
            let devices_c = devices_for_clicks.clone();
            div()
                .id(id)
                .cursor_pointer()
                .px(px(9.0))
                .py(px(6.0))
                .rounded(px(RADIUS_MENU_ITEM))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .bg(if is_active {
                    theme.row_selected_bg
                } else if highlighted {
                    theme.row_hover_bg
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
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.activate_source_dropdown_index(idx, &facets_c, &devices_c, window, cx);
                    }),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .when_some(dot_color, |el, c| {
                            el.child(div().flex_shrink_0().size(px(8.0)).rounded_full().bg(c))
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .font_weight(if is_active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .text_color(theme.text_primary)
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when_some(count, |el, n| {
                            el.child(
                                div()
                                    .font_family("monospace")
                                    .text_size(px(11.0))
                                    .text_color(theme.text_tertiary)
                                    .child(n.to_string()),
                            )
                        })
                        .when(is_active, |el| {
                            el.child(icon(Icon::Check, 12.0, theme.accent))
                        }),
                )
        };

        let mut list = div()
            .id("source-dropdown-scroll")
            .max_h(px(250.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(dropdown_row(
                "src-opt-all".into(),
                0,
                all_active,
                None,
                t(locale, TextKey::FilterAllSources).into(),
                None,
                cx,
            ))
            .child(dropdown_row(
                "src-opt-unknown".into(),
                1,
                unk_active,
                Some(theme.text_muted),
                t(locale, TextKey::FilterUnknownSource).into(),
                None,
                cx,
            ));

        for (offset, facet) in facets.iter().enumerate() {
            let is_active =
                matches!(&active, SourceFilter::Apps(keys) if keys.contains(&facet.app_key));
            let (dot_col, _) = theme.app_tile_style(&facet.app_key, ContentKind::Text);
            list = list.child(dropdown_row(
                gpui::SharedString::from(format!("src-opt-{}", facet.app_key)),
                offset + 2,
                is_active,
                Some(dot_col),
                facet.display_name.clone(),
                Some(facet.entry_count),
                cx,
            ));
        }

        if !devices.is_empty() {
            let dev_start = 2 + facets.len();
            list = list
                .child(div().h(px(1.0)).mx(px(6.0)).my(px(4.0)).bg(theme.divider))
                .child(
                    div()
                        .px(px(9.0))
                        .py(px(2.0))
                        .text_size(px(10.5))
                        .text_color(theme.text_muted)
                        .child(t(locale, TextKey::SyncFilterDevicesHeading)),
                )
                .child(dropdown_row(
                    "dev-opt-all".into(),
                    dev_start,
                    active_dev.is_none(),
                    None,
                    t(locale, TextKey::SyncFilterAllDevices).into(),
                    None,
                    cx,
                ));
            for (d_off, (dev_id, dev_name)) in devices.iter().enumerate() {
                let is_active = active_dev.as_deref() == Some(dev_id.as_str());
                list = list.child(dropdown_row(
                    gpui::SharedString::from(format!("dev-opt-{dev_id}")),
                    dev_start + 1 + d_off,
                    is_active,
                    Some(theme.accent),
                    dev_name.clone(),
                    None,
                    cx,
                ));
            }
        }

        let card = div()
            .w(px(menu_w))
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(self.source_search_input.clone())
            .child(list);

        let view_weak = cx.entity().downgrade();
        render_overlay_dismiss_scrim("src-drop-scrim", move |window, cx| {
            let _ = view_weak.update(cx, |this, cx| this.close_overlay_and_refocus(window, cx));
        })
        .child(
            div()
                .absolute()
                .top(px(menu_y))
                .left(px(menu_x))
                .child(glass_popover_surface(glass_img, theme, card)),
        )
        .into_any_element()
    }

    fn render_context_menu(
        &mut self,
        entry_id: EntryId,
        anchor: (f32, f32),
        glass_settings: GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (entry_opt, src_filter, keybindings, panel_w, panel_h, caps) = {
            let ws = self.workspace.read(cx);
            let entry_opt = ws.entries.iter().find(|e| e.id == entry_id).cloned();
            let can_dl = ws.host_callbacks.on_download_pending_attachment.is_some()
                && entry_opt
                    .as_ref()
                    .is_some_and(|e| entry_missing_local_image(e, &ws.data_dir));
            let caps = ContextMenuCaps {
                has_pin_image: ws.host_callbacks.on_pin_image_entry.is_some(),
                has_reannotate_image: ws.host_callbacks.on_reannotate_image_entry.is_some(),
                has_run_ocr: ws.host_callbacks.on_run_ocr_entry.is_some(),
                has_send_file: ws.host_callbacks.on_send_file_to_peer.is_some(),
                has_delete_global: ws.host_callbacks.on_delete_entry_global.is_some(),
                can_download_full_image: can_dl,
            };
            (
                entry_opt,
                ws.source_filter.clone(),
                ws.keybindings.clone(),
                ws.panel_bounds.size.width.max(360.0),
                ws.panel_bounds.size.height.max(260.0),
                caps,
            )
        };
        let Some(entry) = entry_opt else {
            return div().into_any_element();
        };

        let items = build_context_items(&entry, &src_filter, &keybindings, locale, caps);
        let kb_idx = self.overlay_selected_idx.min(items.len().saturating_sub(1));

        let menu_w = 240.0f32.min((panel_w - 16.0).max(196.0));
        let div_count = items.iter().filter(|i| i.divider_before).count();
        let est_h = (items.len() as f32) * 30.0 + (div_count as f32) * 9.0 + 12.0;
        let (menu_x, menu_y, max_h) =
            clamp_context_menu_rect(anchor, menu_w, est_h, panel_w, panel_h);
        let glass_img = self.ensure_overlay_glass(
            OverlayKindTag::ContextMenu,
            (menu_x, menu_y, menu_w, est_h.min(max_h)),
            glass_settings,
            theme.is_dark,
            cx,
        );

        let mut list = div()
            .id("ctx-menu-scroll")
            .w(px(menu_w))
            .max_h(px(max_h))
            .overflow_y_scroll()
            .p(px(5.0))
            .flex()
            .flex_col()
            .gap(px(2.0));

        for (idx, item) in items.into_iter().enumerate() {
            if item.divider_before {
                list = list.child(div().h(px(1.0)).mx(px(6.0)).my(px(3.0)).bg(theme.divider));
            }
            let highlighted = kb_idx == idx;
            let text_col = if item.danger {
                theme.danger
            } else {
                theme.text_primary
            };
            let ico_col = if item.danger {
                theme.danger
            } else {
                theme.text_secondary
            };
            let hover_bg = if item.danger {
                theme.danger_soft
            } else {
                theme.row_hover_bg
            };
            let entry_c = entry.clone();
            let action_c = item.action.clone();
            list = list.child(
                div()
                    .id(item.id)
                    .cursor_pointer()
                    .px(px(9.0))
                    .py(px(6.0))
                    .rounded(px(RADIUS_MENU_ITEM))
                    .bg(if highlighted {
                        hover_bg
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.execute_context_action(&entry_c, action_c.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(icon(item.icon, 13.0, ico_col))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(text_col)
                                    .child(item.label),
                            ),
                    )
                    .when_some(item.shortcut, |el, sc| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .font_family("monospace")
                                .text_size(px(10.5))
                                .text_color(if item.danger {
                                    theme.danger.opacity(0.85)
                                } else {
                                    theme.text_tertiary
                                })
                                .child(sc),
                        )
                    }),
            );
        }

        let view_weak = cx.entity().downgrade();
        render_overlay_dismiss_scrim("ctx-menu-dismiss", move |window, cx| {
            let _ = view_weak.update(cx, |this, cx| this.close_overlay_and_refocus(window, cx));
        })
        .child(
            div()
                .absolute()
                .top(px(menu_y))
                .left(px(menu_x))
                .child(glass_popover_surface(glass_img, theme, list)),
        )
        .into_any_element()
    }

    fn render_text_transform_menu(
        &mut self,
        entry_id: EntryId,
        anchor: (f32, f32),
        glass_settings: GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (raw_opt, panel_w, panel_h) = {
            let ws = self.workspace.read(cx);
            let raw = ws
                .entries
                .iter()
                .find(|e| e.id == entry_id)
                .and_then(|e| e.plain_text().map(str::to_string));
            (
                raw,
                ws.panel_bounds.size.width.max(360.0),
                ws.panel_bounds.size.height.max(260.0),
            )
        };
        let Some(raw) = raw_opt else {
            return div().into_any_element();
        };

        let kb_idx = self
            .overlay_selected_idx
            .min(TextTransform::ALL.len().saturating_sub(1));
        let menu_w = 236.0f32.min((panel_w - 16.0).max(196.0));
        let est_h = 34.0 + (TextTransform::ALL.len() as f32) * 29.0 + 18.0;
        let (menu_x, menu_y, max_h) =
            clamp_context_menu_rect(anchor, menu_w, est_h, panel_w, panel_h);
        let glass_img = self.ensure_overlay_glass(
            OverlayKindTag::TextTransformMenu,
            (menu_x, menu_y, menu_w, est_h.min(max_h)),
            glass_settings,
            theme.is_dark,
            cx,
        );

        let entry_id_back = entry_id.clone();
        let mut list = div()
            .id("ctx-transform-scroll")
            .w(px(menu_w))
            .max_h(px(max_h))
            .overflow_y_scroll()
            .p(px(5.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .id("ctx-transform-back")
                    .cursor_pointer()
                    .px(px(8.0))
                    .py(px(5.5))
                    .rounded(px(RADIUS_MENU_ITEM))
                    .hover(|s| s.bg(theme.row_hover_bg))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.set_overlay(
                                ActiveOverlay::ContextMenu {
                                    entry_id: entry_id_back.clone(),
                                    anchor,
                                },
                                Some(window),
                                cx,
                            );
                        }),
                    )
                    .child(icon(Icon::ArrowLeft, 12.0, theme.text_secondary))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(t(locale, TextKey::CmdTextTransforms)),
                    ),
            )
            .child(div().h(px(1.0)).mx(px(6.0)).my(px(2.0)).bg(theme.divider));

        for (idx, &tf) in TextTransform::ALL.iter().enumerate() {
            if matches!(
                tf,
                TextTransform::UpperCase
                    | TextTransform::JsonPretty
                    | TextTransform::UrlEncode
                    | TextTransform::TimestampToDate
            ) {
                list = list.child(div().h(px(1.0)).mx(px(6.0)).my(px(2.0)).bg(theme.divider));
            }
            let highlighted = kb_idx == idx;
            let raw_c = raw.clone();
            let label = t(locale, text_transform_label_key(tf));
            list = list.child(
                div()
                    .id(("ctx-tf-item", idx))
                    .cursor_pointer()
                    .px(px(9.0))
                    .py(px(5.5))
                    .rounded(px(RADIUS_MENU_ITEM))
                    .bg(if highlighted {
                        theme.row_hover_bg
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(theme.row_hover_bg))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            let txt = raw_c.clone();
                            this.close_overlay_and_refocus(window, cx);
                            this.workspace
                                .update(cx, |ws, cx| ws.copy_transformed_text(&txt, tf, cx));
                        }),
                    )
                    .child(icon(Icon::Sparkles, 12.0, theme.accent))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child(label),
                    ),
            );
        }

        let view_weak = cx.entity().downgrade();
        render_overlay_dismiss_scrim("ctx-tf-dismiss", move |window, cx| {
            let _ = view_weak.update(cx, |this, cx| this.close_overlay_and_refocus(window, cx));
        })
        .child(
            div()
                .absolute()
                .top(px(menu_y))
                .left(px(menu_x))
                .child(glass_popover_surface(glass_img, theme, list)),
        )
        .into_any_element()
    }

    fn render_category_assign(
        &mut self,
        entry_id: EntryId,
        glass_settings: GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (cats, assigned, panel_w, panel_h) = {
            let ws = self.workspace.read(cx);
            let assigned = ws
                .entries
                .iter()
                .find(|e| e.id == entry_id)
                .map(|e| e.category_ids.clone())
                .unwrap_or_default();
            (
                ws.custom_categories.clone(),
                assigned,
                ws.panel_bounds.size.width.max(360.0),
                ws.panel_bounds.size.height.max(260.0),
            )
        };

        let kb_idx = self.overlay_selected_idx.min(cats.len().saturating_sub(1));
        let modal_w = 328.0f32.min((panel_w - 24.0).max(240.0));
        let max_modal_h = (panel_h - 32.0).max(196.0);
        let max_list_h = (max_modal_h - 126.0).clamp(80.0, 224.0);
        let list_est_h: f32 = if cats.is_empty() {
            54.0
        } else {
            ((cats.len() as f32) * 34.0).min(max_list_h)
        };
        let err_extra: f32 = if self.cat_assign_error.is_some() {
            44.0
        } else {
            0.0
        };
        let est_h = (118.0f32 + list_est_h + err_extra).clamp(164.0, max_modal_h);
        let glass_img = self.ensure_overlay_glass(
            OverlayKindTag::CategoryAssign,
            (
                (panel_w - modal_w) * 0.5,
                (panel_h - est_h) * 0.5,
                modal_w,
                est_h,
            ),
            glass_settings,
            theme.is_dark,
            cx,
        );

        let entry_id_add = entry_id.clone();
        let err_msg = self.cat_assign_error.clone();
        let can_add = !self.new_cat_input.read(cx).text().trim().is_empty();
        let view_add = cx.entity().downgrade();
        let view_close_err = cx.entity().downgrade();
        let view_close_btn = cx.entity().downgrade();

        let list_section: AnyElement = if cats.is_empty() {
            div()
                .w_full()
                .px(px(10.0))
                .py(px(12.0))
                .rounded(px(RADIUS_CHIP))
                .bg(theme.input_bg)
                .text_size(px(12.0))
                .line_height(px(17.0))
                .text_color(theme.text_tertiary)
                .child(t(locale, TextKey::CatAssignEmptyHint))
                .into_any_element()
        } else {
            let mut rows_col = div().w_full().min_w_0().flex().flex_col().gap(px(3.0));
            for (idx, cat) in cats.into_iter().enumerate() {
                let is_on = assigned.contains(&cat.id);
                let highlighted = kb_idx == idx;
                let eid = entry_id.clone();
                let cid = cat.id.clone();
                rows_col = rows_col.child(
                    div()
                        .id(gpui::SharedString::from(format!("cat-assign-{}", cat.id)))
                        .cursor_pointer()
                        .w_full()
                        .min_w_0()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(RADIUS_CHIP))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .bg(if is_on {
                            theme.row_selected_bg
                        } else if highlighted {
                            theme.row_hover_bg
                        } else {
                            theme.input_bg
                        })
                        .hover(|s| if is_on { s } else { s.bg(theme.row_hover_bg) })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.overlay_selected_idx = idx;
                                this.toggle_entry_category(&eid, &cid, cx);
                            }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .size(px(8.0))
                                        .rounded_full()
                                        .bg(theme.parse_hex_or_accent(&cat.color_hex)),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_primary)
                                        .child(cat.name),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .size(px(16.0))
                                .rounded(px(4.0))
                                .bg(if is_on {
                                    theme.accent_solid
                                } else {
                                    gpui::transparent_black()
                                })
                                .border_1()
                                .border_color(if is_on {
                                    theme.accent_solid
                                } else {
                                    theme.border
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(is_on, |el| {
                                    el.child(icon(Icon::Check, 10.5, theme.text_on_accent))
                                }),
                        ),
                );
            }
            div()
                .id("cat-assign-list-scroll")
                .w_full()
                .min_w_0()
                .max_h(px(max_list_h))
                .overflow_y_scroll()
                .track_scroll(&self.cat_assign_scroll)
                .child(rows_col)
                .into_any_element()
        };

        let card = div()
            .w(px(modal_w))
            .p(px(14.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(13.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(icon(Icon::Tag, 13.5, theme.accent))
                            .child(t(locale, TextKey::CmdAssignCategory)),
                    )
                    .child(
                        div()
                            .id("cat-assign-close")
                            .cursor_pointer()
                            .size(px(24.0))
                            .rounded(px(RADIUS_CHIP))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                let _ = view_close_btn.update(cx, |this, cx| {
                                    this.close_overlay_and_refocus(window, cx)
                                });
                            })
                            .child(icon(Icon::Close, 11.5, theme.text_secondary)),
                    ),
            )
            .when_some(err_msg, |el, msg| {
                let v_clear = view_close_err.clone();
                el.child(status_banner(
                    BannerTone::Error,
                    msg,
                    theme,
                    Some(Box::new(move |_, cx| {
                        let _ = v_clear.update(cx, |this, cx| {
                            this.cat_assign_error = None;
                            cx.notify();
                        });
                    })),
                ))
            })
            .child(list_section)
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pt(px(4.0))
                    .child(div().flex_1().min_w_0().child(self.new_cat_input.clone()))
                    .child(solid_button(
                        "cat-create-btn",
                        t(locale, TextKey::CatAddCustom),
                        SolidButtonTone::Primary,
                        can_add,
                        Some(Icon::Plus),
                        theme,
                        move |window, cx| {
                            let id = entry_id_add.clone();
                            let _ = view_add
                                .update(cx, |this, cx| this.commit_new_category(id, window, cx));
                        },
                    )),
            );

        let view_dismiss = cx.entity().downgrade();
        render_overlay_dismiss_scrim("cat-modal-scrim", move |window, cx| {
            let _ = view_dismiss.update(cx, |this, cx| this.close_overlay_and_refocus(window, cx));
        })
        .bg(theme.overlay_scrim)
        .flex()
        .items_center()
        .justify_center()
        .child(glass_popover_surface(glass_img, theme, card))
        .into_any_element()
    }

    fn render_edit_modal(
        &mut self,
        _entry_id: EntryId,
        glass_settings: GlassSettings,
        theme: ThemeTokens,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (panel_w, panel_h) = {
            let b = self.workspace.read(cx).panel_bounds.size;
            (b.width.max(360.0), b.height.max(260.0))
        };
        let modal_w = 372.0f32.min((panel_w - 24.0).max(260.0));
        let modal_h = 152.0f32;
        let glass_img = self.ensure_overlay_glass(
            OverlayKindTag::EditEntry,
            (
                (panel_w - modal_w) * 0.5,
                (panel_h - modal_h) * 0.5,
                modal_w,
                modal_h,
            ),
            glass_settings,
            theme.is_dark,
            cx,
        );

        let can_save = !self.edit_input.read(cx).text().trim().is_empty();
        let enter_key = format_keycap_label("Enter");
        let hint = t_args(locale, TextKey::CmdEditShortcutHint, &[("key", &enter_key)]);
        let view_cancel = cx.entity().downgrade();
        let view_save = cx.entity().downgrade();

        let card = div()
            .w(px(modal_w))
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
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(theme.text_tertiary)
                            .child(hint),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(subtle_button(
                                "edit-cancel",
                                t(locale, TextKey::PreviewCancel),
                                true,
                                None,
                                None,
                                theme,
                                move |window, cx| {
                                    let _ = view_cancel.update(cx, |this, cx| {
                                        this.close_overlay_and_refocus(window, cx)
                                    });
                                },
                            ))
                            .child(solid_button(
                                "edit-save",
                                t(locale, TextKey::CmdSaveAsNew),
                                SolidButtonTone::Primary,
                                can_save,
                                Some(Icon::Check),
                                theme,
                                move |window, cx| {
                                    let _ = view_save
                                        .update(cx, |this, cx| this.commit_edit_entry(window, cx));
                                },
                            )),
                    ),
            );

        let view_dismiss = cx.entity().downgrade();
        render_overlay_dismiss_scrim("edit-modal-scrim", move |window, cx| {
            let _ = view_dismiss.update(cx, |this, cx| this.close_overlay_and_refocus(window, cx));
        })
        .bg(theme.overlay_scrim)
        .flex()
        .items_center()
        .justify_center()
        .child(glass_popover_surface(glass_img, theme, card))
        .into_any_element()
    }
}

/// Wraps an in-panel popover or modal card in secondary-refraction Liquid Glass (with automatic
/// Solid fallback), concentric `RADIUS_POPOVER`, occluding hitbox, and reduced-motion entrance.
fn glass_popover_surface(
    glass_img: Option<Arc<RenderImage>>,
    theme: ThemeTokens,
    content: impl IntoElement,
) -> AnyElement {
    let has_glass = glass_img.is_some();
    let reduce_motion = snipark_platform::prefers_reduced_motion();
    let base = div()
        .relative()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .when_some(
            render_glass_backdrop_outset(glass_img, OVERLAY_SHADOW_PAD),
            |el, bg| el.child(bg),
        )
        .child(
            div()
                .relative()
                .rounded(px(RADIUS_POPOVER))
                .overflow_hidden()
                .bg(if has_glass {
                    gpui::transparent_black()
                } else {
                    theme.solid_card_bg
                })
                .when(!has_glass, |el| {
                    el.border_1()
                        .border_color(theme.border)
                        .shadow(theme.popover_shadow())
                })
                .child(content),
        );

    if reduce_motion {
        let dur = Duration::from_millis(motion_duration_ms(110, true));
        base.with_animation(
            "popover-fade-enter",
            Animation::new(dur).with_easing(ease_out_quint()),
            |el, delta| el.opacity((0.35 + 0.65 * delta).clamp(0.0, 1.0)),
        )
        .into_any_element()
    } else {
        let (dur, easing) = sampled_easing(spring_for_motion(SPRING_POPOVER_ENTER, false), 0.008);
        base.with_animation(
            "popover-spring-enter",
            Animation::new(dur).with_easing(easing),
            |el, delta| {
                let remain = 1.0 - delta;
                el.opacity((delta * 1.9).clamp(0.0, 1.0))
                    .mt(px((remain * -10.0).clamp(-12.0, 6.0)))
            },
        )
        .into_any_element()
    }
}
