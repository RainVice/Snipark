use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use chrono::Utc;
use gpui::{
    AnyWindowHandle, App, Bounds, Context, DisplayId, Entity, KeyBinding, Point as GpuiPoint,
    QuitMode, Size as GpuiSize, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, actions, prelude::*, px,
};

actions!(snipark, [DismissPanel]);

use snipark_application::{
    ClipboardService, PasteResult, TargetWindowContext, TranslationSession, TranslationViewState,
    compute_panel_bounds, compute_preview_bounds, positioner::resolve_display_for_panel,
};
use snipark_domain::{
    AppSettings, Category, CategoryFilter, ContentKind, Entry, EntryId, IngestOutcome,
    KeybindingProfile, PlacementSide, PreviewDisplayMode, Rect, ResolvedLocale, Size, SourceFilter,
    SystemCategory,
};
use snipark_i18n::{TextKey, resolve_locale, t, t_args};
use snipark_platform::{
    ListenerEvent, NativeHotkeyController, NativeTrayController, TrayAction, TrayStatus,
    configure_floating_window, display_id_from_work_area, position_floating_window,
};
use snipark_storage::{EntryQuery, SourceFacet};
use snipark_translation::TranslationRequest;

use crate::panel_view::MainPanelView;
use crate::preview_view::PreviewBubbleView;
use crate::settings_view::SettingsWindowView;

#[derive(Debug, Clone)]
pub struct ToastNotice {
    pub message: String,
    pub is_error: bool,
    pub show_undo: bool,
    pub expires_at: Instant,
}

/// Shared reactive state observed by MainPanelView, PreviewBubbleView, and SettingsWindowView.
pub struct WorkspaceModel {
    pub service: Arc<ClipboardService>,
    pub runtime: tokio::runtime::Handle,
    pub data_dir: PathBuf,
    pub settings: AppSettings,
    pub locale: ResolvedLocale,
    pub keybindings: KeybindingProfile,

    pub category: CategoryFilter,
    pub source_filter: SourceFilter,
    pub search_query: String,
    pub entries: Vec<Entry>,
    pub custom_categories: Vec<Category>,
    pub source_facets: Vec<SourceFacet>,

    pub selected_entry_id: Option<EntryId>,
    pub selected_index: usize,
    pub large_preview: bool,
    pub force_load_large_image_id: Option<EntryId>,

    pub target_context: Option<TargetWindowContext>,
    pub translation: TranslationSession,
    pub toast: Option<ToastNotice>,

    // Dual-window coordination (P08 / Q05)
    pub panel_window: Option<AnyWindowHandle>,
    pub preview_window: Option<AnyWindowHandle>,
    pub settings_window: Option<AnyWindowHandle>,
    pub panel_bounds: Rect,
    pub preview_side: PlacementSide,
    pub panel_active: bool,
    pub preview_active: bool,
    pub last_open_instant: Option<Instant>,

    // Status dirty flag so background controller updates native tray menu/hotkeys immediately
    pub tray_needs_refresh: bool,
    pub hotkeys_need_refresh: bool,
    pub last_read_error: bool,
}

impl WorkspaceModel {
    pub fn new(
        service: Arc<ClipboardService>,
        runtime: tokio::runtime::Handle,
        data_dir: PathBuf,
    ) -> Self {
        let settings = service.settings();
        let locale = resolve_locale(settings.language);
        let keybindings = service.load_keybindings().unwrap_or_else(|_| {
            KeybindingProfile::default_for_platform(snipark_domain::current_platform_tag())
        });

        let mut model = Self {
            service,
            runtime,
            data_dir,
            settings,
            locale,
            keybindings,
            category: CategoryFilter::default(),
            source_filter: SourceFilter::All,
            search_query: String::new(),
            entries: Vec::new(),
            custom_categories: Vec::new(),
            source_facets: Vec::new(),
            selected_entry_id: None,
            selected_index: 0,
            large_preview: false,
            force_load_large_image_id: None,
            target_context: None,
            translation: TranslationSession::new_open(),
            toast: None,
            panel_window: None,
            preview_window: None,
            settings_window: None,
            panel_bounds: Rect::new(120.0, 120.0, 480.0, 420.0),
            preview_side: PlacementSide::Right,
            panel_active: false,
            preview_active: false,
            last_open_instant: None,
            tray_needs_refresh: false,
            hotkeys_need_refresh: false,
            last_read_error: false,
        };
        model.reload_data(false);
        model
    }

    pub fn tray_status(&self) -> TrayStatus {
        if self.settings.privacy.is_paused_at(Utc::now()) {
            TrayStatus::Paused
        } else if self.last_read_error {
            TrayStatus::Error
        } else {
            TrayStatus::Recording
        }
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        self.entries.get(self.selected_index)
    }

    pub fn is_paused(&self) -> bool {
        self.settings.privacy.is_paused_at(Utc::now())
    }

    pub fn reload_data(&mut self, preserve_selected_id: bool) {
        let prev_id = if preserve_selected_id {
            self.selected_entry_id.clone()
        } else {
            None
        };

        let query = EntryQuery {
            category: self.category.clone(),
            source: self.source_filter.clone(),
            search_query: self.search_query.clone(),
            limit: 500,
            offset: 0,
        };
        self.entries = self.service.query(&query).unwrap_or_default();
        self.custom_categories = self.service.list_custom_categories().unwrap_or_default();
        self.source_facets = self.service.source_facets().unwrap_or_default();

        if let Some(pid) = prev_id
            && let Some(idx) = self.entries.iter().position(|e| e.id == pid)
        {
            self.selected_index = idx;
            self.selected_entry_id = Some(pid);
        } else if let Some(first_unpinned) = self.entries.iter().position(|e| !e.pinned) {
            // 07-product.md: default focus on newest unpinned entry while pinned stay at top
            if !preserve_selected_id && self.search_query.is_empty() {
                self.selected_index = first_unpinned;
                self.selected_entry_id = Some(self.entries[first_unpinned].id.clone());
            } else {
                self.selected_index = 0;
                self.selected_entry_id = self.entries.first().map(|e| e.id.clone());
            }
        } else if let Some(first) = self.entries.first() {
            self.selected_index = 0;
            self.selected_entry_id = Some(first.id.clone());
        } else {
            self.selected_index = 0;
            self.selected_entry_id = None;
        }

        let sel_info = self
            .selected_entry()
            .map(|e| (e.id.clone(), e.content_version));
        match sel_info {
            Some((id, ver)) => self.translation.on_selection_changed(Some(id), ver),
            None => self.translation.on_selection_changed(None, 0),
        }
    }

    pub fn select_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            self.selected_index = 0;
            self.selected_entry_id = None;
            self.translation.on_selection_changed(None, 0);
            cx.notify();
            return;
        }
        let clamped = idx.min(self.entries.len() - 1);
        self.selected_index = clamped;
        let entry = &self.entries[clamped];
        self.selected_entry_id = Some(entry.id.clone());
        self.translation
            .on_selection_changed(Some(entry.id.clone()), entry.content_version);
        cx.notify();
    }

    pub fn select_category(&mut self, cat: CategoryFilter, cx: &mut Context<Self>) {
        self.category = cat;
        if self.settings.remember_last_category {
            self.settings.last_category_id = Some(match &self.category {
                CategoryFilter::System(s) => s.id().to_string(),
                CategoryFilter::Custom(id) => id.clone(),
            });
            let _ = self.service.update_settings(self.settings.clone(), false);
        }
        // Switching category preserves search_query & source_filter and jumps to first result (02-interaction.md)
        self.reload_data(false);
        if !self.entries.is_empty() {
            self.selected_index = 0;
            self.selected_entry_id = Some(self.entries[0].id.clone());
        }
        cx.notify();
    }

    pub fn cycle_category(&mut self, delta: isize, cx: &mut Context<Self>) {
        let mut all_cats: Vec<CategoryFilter> = SystemCategory::ORDERED
            .iter()
            .copied()
            .map(CategoryFilter::System)
            .collect();
        for c in &self.custom_categories {
            if !c.hidden {
                all_cats.push(CategoryFilter::Custom(c.id.clone()));
            }
        }
        if all_cats.is_empty() {
            return;
        }
        let cur = all_cats
            .iter()
            .position(|c| c == &self.category)
            .unwrap_or(0) as isize;
        let next = (cur + delta).rem_euclid(all_cats.len() as isize) as usize;
        self.select_category(all_cats[next].clone(), cx);
    }

    pub fn set_search_query(&mut self, q: String, cx: &mut Context<Self>) {
        if self.search_query == q {
            return;
        }
        self.search_query = q;
        self.reload_data(false);
        if !self.entries.is_empty() {
            self.selected_index = 0;
            self.selected_entry_id = Some(self.entries[0].id.clone());
        }
        cx.notify();
    }

    pub fn set_source_filter(&mut self, filter: SourceFilter, cx: &mut Context<Self>) {
        self.source_filter = filter;
        self.reload_data(false);
        cx.notify();
    }

    pub fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.category = CategoryFilter::System(SystemCategory::All);
        self.source_filter = SourceFilter::All;
        self.search_query.clear();
        self.reload_data(false);
        cx.notify();
    }

    pub fn show_toast(
        &mut self,
        message: impl Into<String>,
        is_error: bool,
        show_undo: bool,
        cx: &mut Context<Self>,
    ) {
        self.toast = Some(ToastNotice {
            message: message.into(),
            is_error,
            show_undo,
            expires_at: Instant::now() + Duration::from_secs(4),
        });
        cx.notify();
    }

    pub fn expire_toast_if_needed(&mut self) -> bool {
        if let Some(toast) = &self.toast
            && Instant::now() >= toast.expires_at
        {
            self.toast = None;
            return true;
        }
        false
    }

    pub fn apply_settings(
        &mut self,
        new_settings: AppSettings,
        apply_prune: bool,
        cx: &mut Context<Self>,
    ) {
        let old_locale = self.locale;
        let old_paused = self.is_paused();
        if self
            .service
            .update_settings(new_settings.clone(), apply_prune)
            .is_ok()
        {
            self.settings = new_settings;
            self.locale = resolve_locale(self.settings.language);
            if self.locale != old_locale || self.is_paused() != old_paused {
                self.tray_needs_refresh = true;
            }
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn trigger_translation(&mut self, sensitive_confirmed: bool, cx: &mut Context<Self>) {
        // Toggle back to original if already showing translated result
        if !sensitive_confirmed
            && matches!(
                self.translation.state(),
                TranslationViewState::Translated { .. }
            )
        {
            self.translation.return_to_original();
            cx.notify();
            return;
        }

        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };

        // Check content type support (10-translation.md)
        match entry.kind {
            ContentKind::Image => {
                self.translation.set_state(TranslationViewState::Error {
                    message: t(self.locale, TextKey::PreviewTranslateUnsupportedImage).into(),
                    retryable: false,
                });
                cx.notify();
                return;
            }
            ContentKind::File => {
                self.translation.set_state(TranslationViewState::Error {
                    message: t(self.locale, TextKey::PreviewTranslateUnsupportedFile).into(),
                    retryable: false,
                });
                cx.notify();
                return;
            }
            _ => {}
        }

        let Some(plain_text) = entry.plain_text().map(str::to_string) else {
            return;
        };

        let ts = &self.settings.translation;
        if ts.offline_only {
            self.translation.set_state(TranslationViewState::Error {
                message: t(self.locale, TextKey::PreviewTranslateOfflineBlocked).into(),
                retryable: false,
            });
            cx.notify();
            return;
        }

        if !ts.enabled || ts.endpoint_url.trim().is_empty() {
            self.translation.set_state(TranslationViewState::Error {
                message: t(self.locale, TextKey::PreviewTranslateNotConfigured).into(),
                retryable: false,
            });
            cx.notify();
            return;
        }

        if !ts.consent_accepted {
            self.translation
                .set_state(TranslationViewState::NeedsConsent {
                    endpoint: ts.endpoint_url.clone(),
                });
            cx.notify();
            return;
        }

        // D07 & T02: Sensitive items are blocked by default until explicit secondary confirmation
        if entry.is_sensitive && ts.require_sensitive_confirm && !sensitive_confirmed {
            self.translation
                .set_state(TranslationViewState::NeedsSensitiveConfirm);
            cx.notify();
            return;
        }

        let target_code = ts.target_language.code(self.locale).to_string();
        if let Some(cached) =
            self.translation
                .lookup_cached(&entry.id, entry.content_version, &target_code)
        {
            self.translation
                .set_state(TranslationViewState::Translated {
                    text: cached.to_string(),
                    target_lang_code: target_code,
                });
            cx.notify();
            return;
        }

        let req = TranslationRequest::new(
            plain_text,
            ts,
            self.locale,
            entry.is_sensitive,
            sensitive_confirmed,
        );
        let req_id = req.request_id.clone();
        let session_id = self.translation.session_id().to_string();
        let entry_id = entry.id.clone();
        let content_version = entry.content_version;

        self.translation.begin_loading(
            entry_id.clone(),
            content_version,
            req_id.clone(),
            target_code,
        );
        cx.notify();

        let service = self.service.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            rt.spawn(async move {
                let res = service.translate_text(req).await;
                let _ = tx.send(res);
            });

            if let Ok(result) = rx.await {
                let mapped = result.map_err(|e| match e {
                    snipark_application::AppError::Translation(te) => te,
                    other => snipark_translation::TranslationError::Network(other.to_string()),
                });
                let _ = this.update(cx, |model, cx| {
                    if model.translation.apply_response(
                        &session_id,
                        &entry_id,
                        content_version,
                        &req_id,
                        mapped,
                    ) {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub fn accept_translation_consent_and_run(&mut self, cx: &mut Context<Self>) {
        let mut next = self.settings.clone();
        next.translation.consent_accepted = true;
        self.apply_settings(next, false, cx);
        self.trigger_translation(false, cx);
    }

    pub fn execute_paste_or_copy(
        &mut self,
        plain_only: bool,
        perform_paste: bool,
        keep_open: bool,
        cx: &mut Context<Self>,
    ) {
        // 02-interaction.md: Block accidental paste while translation is loading or failed!
        match self.translation.state() {
            TranslationViewState::Loading { .. }
            | TranslationViewState::Error { .. }
            | TranslationViewState::NeedsConsent { .. }
            | TranslationViewState::NeedsSensitiveConfirm => {
                if perform_paste {
                    return;
                }
            }
            TranslationViewState::Translated { text, .. } => {
                let translated = text.clone();
                let target = self.target_context.clone();
                if perform_paste && !keep_open {
                    close_panel_and_preview(self, cx);
                }
                match self
                    .service
                    .copy_or_paste_text(&translated, perform_paste, target.as_ref())
                {
                    Ok(PasteResult::Pasted) => {}
                    Ok(PasteResult::CopiedOnlyFallback(_)) => {
                        let key = if perform_paste {
                            TextKey::ToastCopiedManualPaste
                        } else {
                            TextKey::ToastCopiedOnly
                        };
                        self.show_toast(t(self.locale, key), false, false, cx);
                    }
                    Ok(PasteResult::WriteFailed(_)) | Err(_) => {
                        self.show_toast(t(self.locale, TextKey::ToastWriteFailed), true, false, cx);
                    }
                }
                return;
            }
            TranslationViewState::Idle => {}
        }

        let Some(entry_id) = self.selected_entry_id.clone() else {
            return;
        };
        let target = self.target_context.clone();

        // Hide panel BEFORE invoking OS paste so target app receives focus cleanly (P04)
        if perform_paste && !keep_open {
            close_panel_and_preview(self, cx);
        }

        match self.service.copy_or_paste_entry(
            &entry_id,
            plain_only,
            perform_paste,
            target.as_ref(),
        ) {
            Ok(PasteResult::Pasted) => {}
            Ok(PasteResult::CopiedOnlyFallback(_)) => {
                if !perform_paste && !keep_open {
                    close_panel_and_preview(self, cx);
                } else {
                    let key = if perform_paste {
                        TextKey::ToastCopiedManualPaste
                    } else {
                        TextKey::ToastCopiedOnly
                    };
                    self.show_toast(t(self.locale, key), false, false, cx);
                }
            }
            Ok(PasteResult::WriteFailed(_)) | Err(_) => {
                self.show_toast(t(self.locale, TextKey::ToastWriteFailed), true, false, cx);
            }
        }
    }

    pub fn quick_paste_visible(&mut self, one_based_idx: u8, cx: &mut Context<Self>) {
        if one_based_idx == 0 {
            return;
        }
        let idx = (one_based_idx - 1) as usize;
        if idx < self.entries.len() {
            self.select_index(idx, cx);
            self.execute_paste_or_copy(false, true, false, cx);
        }
    }

    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_entry_id.clone() else {
            return;
        };
        match self.service.delete_entry_with_undo(&id) {
            Ok(_) => {
                self.reload_data(false);
                self.show_toast(t(self.locale, TextKey::ToastDeletedUndo), false, true, cx);
            }
            Err(err) => {
                self.show_toast(err.to_string(), true, false, cx);
            }
        }
    }

    pub fn undo_delete(&mut self, cx: &mut Context<Self>) {
        if let Ok(restored_id) = self.service.undo_last_delete() {
            self.selected_entry_id = Some(restored_id);
            self.reload_data(true);
            self.toast = None;
            cx.notify();
        }
    }

    pub fn toggle_pin_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let _ = self.service.set_pin(&entry.id, !entry.pinned);
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn toggle_favorite_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let _ = self.service.set_favorite(&entry.id, !entry.favorited);
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn toggle_lock_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let _ = self.service.set_lock(&entry.id, !entry.locked);
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn reclassify_selected(&mut self, kind: ContentKind, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            let _ = self.service.reclassify(&entry.id, kind);
            self.reload_data(true);
            cx.notify();
        }
    }

    pub fn blacklist_selected_source(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned()
            && let Some(app) = entry
                .matched_occurrence(&self.source_filter)
                .and_then(|o| o.app.clone())
        {
            let _ = self.service.add_to_blacklist(&app.display_name);
            self.settings = self.service.settings();
            let msg = t_args(
                self.locale,
                TextKey::ToastBlacklistAdded,
                &[("app", &app.display_name)],
            );
            self.show_toast(msg, false, false, cx);
        }
    }
}

/// Top-level window coordinator driving MainPanelView, PreviewBubbleView, SettingsWindowView,
/// native tray menu, global hotkeys, and background clipboard listener events.
pub struct SniparkAppController;

impl SniparkAppController {
    pub fn bootstrap(
        service: Arc<ClipboardService>,
        runtime: tokio::runtime::Handle,
        data_dir: PathBuf,
        listener_rx: Receiver<ListenerEvent>,
        stop_flag: Arc<AtomicBool>,
        open_panel_on_start: bool,
        cx: &mut App,
    ) {
        // Keep background tray + hotkey + clipboard listener alive indefinitely when all windows close
        cx.set_quit_mode(QuitMode::Explicit);
        cx.bind_keys([KeyBinding::new("escape", DismissPanel, None)]);

        let workspace = cx.new(|_| WorkspaceModel::new(service.clone(), runtime, data_dir));

        let (initial_locale, initial_status, initial_bindings) = {
            let ws = workspace.read(cx);
            (ws.locale, ws.tray_status(), ws.keybindings.clone())
        };

        let tray = NativeTrayController::new(initial_locale, initial_status);
        let mut hotkeys = NativeHotkeyController::new();
        if let Err(_err) = hotkeys.apply_profile(&initial_bindings) {
            let label = initial_bindings
                .primary_label(&snipark_domain::CommandId::TogglePanel)
                .unwrap_or_else(|| "Ctrl+`".into());
            workspace.update(cx, |ws, cx| {
                let msg = t_args(
                    ws.locale,
                    TextKey::ToastHotkeyRegFailed,
                    &[("hotkey", &label)],
                );
                ws.show_toast(msg, true, false, cx);
            });
        }

        if open_panel_on_start {
            open_or_toggle_panel(workspace.clone(), None, cx);
        }

        // Lightweight event-pump task polling bounded OS channels (tray, global hotkey, clipboard)
        // at 35ms intervals — zero busy-spinning, <0.1% idle CPU, stops cleanly on shutdown.
        let ws_poll = workspace.clone();
        let stop_poll = stop_flag.clone();
        cx.spawn(async move |cx| {
            let mut tray = tray;
            let mut hotkeys = hotkeys;

            while !stop_poll.load(Ordering::Relaxed) {
                cx.background_executor()
                    .timer(Duration::from_millis(35))
                    .await;

                // 1. Drain clipboard snapshots from native listener
                let mut snapshots = Vec::new();
                let mut had_read_err = false;
                while let Ok(evt) = listener_rx.try_recv() {
                    match evt {
                        ListenerEvent::Snapshot(snap) => snapshots.push(snap),
                        ListenerEvent::ReadFailed => had_read_err = true,
                    }
                }

                // 2. Poll global hotkeys & tray actions
                let hotkey_actions = hotkeys.poll_pressed();
                let tray_actions = tray.poll_actions();

                let should_update = !snapshots.is_empty()
                    || had_read_err
                    || !hotkey_actions.is_empty()
                    || !tray_actions.is_empty();

                cx.update(|cx| {
                    if should_update {
                        for snap in snapshots {
                            match service.ingest(snap) {
                                Ok(IngestOutcome::Created(_))
                                | Ok(IngestOutcome::Deduplicated(_)) => {
                                    ws_poll.update(cx, |ws, cx| {
                                        ws.last_read_error = false;
                                        // Preserve current selected entry ID when panel is open (02-interaction.md)
                                        ws.reload_data(ws.panel_window.is_some());
                                        cx.notify();
                                    });
                                }
                                Ok(IngestOutcome::SkippedSizeExceeded { .. }) => {
                                    ws_poll.update(cx, |ws, cx| {
                                        let msg = t(ws.locale, TextKey::ToastSizeFuseSkipped);
                                        ws.show_toast(msg, false, false, cx);
                                    });
                                }
                                Ok(_) => {}
                                Err(err) => {
                                    tracing::warn!("clipboard ingest error: {err}");
                                }
                            }
                        }

                        if had_read_err {
                            service.record_read_failure();
                            ws_poll.update(cx, |ws, _| {
                                ws.last_read_error = true;
                                ws.tray_needs_refresh = true;
                            });
                        }

                        for action in hotkey_actions {
                            match action {
                                snipark_platform::hotkey::GlobalHotkeyAction::TogglePanel => {
                                    open_or_toggle_panel(ws_poll.clone(), None, cx);
                                }
                                snipark_platform::hotkey::GlobalHotkeyAction::OpenCategory(cid) => {
                                    open_or_toggle_panel(
                                        ws_poll.clone(),
                                        Some(CategoryFilter::Custom(cid)),
                                        cx,
                                    );
                                }
                            }
                        }

                        for action in tray_actions {
                            match action {
                                TrayAction::OpenPanel => {
                                    open_or_toggle_panel(ws_poll.clone(), None, cx);
                                }
                                TrayAction::Pause5m => {
                                    let _ = service.pause_capture(Some(5));
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::Pause15m => {
                                    let _ = service.pause_capture(Some(15));
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::Pause60m => {
                                    let _ = service.pause_capture(Some(60));
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::PauseManual => {
                                    let _ = service.pause_capture(None);
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::Resume => {
                                    let _ = service.resume_capture();
                                    sync_after_pause_change(&ws_poll, cx);
                                }
                                TrayAction::OpenSettings => {
                                    open_settings_window(ws_poll.clone(), cx);
                                }
                                TrayAction::Quit => {
                                    stop_poll.store(true, Ordering::Relaxed);
                                    service.shutdown_checkpoint();
                                    cx.quit();
                                    return;
                                }
                            }
                        }
                    }

                    // Expire toasts & sync dynamic tray / hotkeys when settings changed
                    let (refresh_tray, refresh_hk, locale, status, bindings) =
                        ws_poll.update(cx, |ws, cx| {
                            if ws.expire_toast_if_needed() {
                                cx.notify();
                            }
                            let rt = std::mem::take(&mut ws.tray_needs_refresh);
                            let rh = std::mem::take(&mut ws.hotkeys_need_refresh);
                            (rt, rh, ws.locale, ws.tray_status(), ws.keybindings.clone())
                        });

                    if refresh_tray {
                        tray.update(locale, status);
                    }
                    if refresh_hk && let Err(_e) = hotkeys.apply_profile(&bindings) {
                        ws_poll.update(cx, |ws, cx| {
                            let label = bindings
                                .primary_label(&snipark_domain::CommandId::TogglePanel)
                                .unwrap_or_else(|| "Ctrl+`".into());
                            let msg = t_args(
                                ws.locale,
                                TextKey::ToastHotkeyRegFailed,
                                &[("hotkey", &label)],
                            );
                            ws.show_toast(msg, true, false, cx);
                        });
                    }
                });
            }
        })
        .detach();
    }
}

fn sync_after_pause_change(workspace: &Entity<WorkspaceModel>, cx: &mut App) {
    workspace.update(cx, |ws, cx| {
        ws.settings = ws.service.settings();
        ws.tray_needs_refresh = true;
        cx.notify();
    });
}

pub fn close_panel_and_preview(ws: &mut WorkspaceModel, cx: &mut App) {
    ws.translation.close_session();
    ws.large_preview = false;
    ws.panel_active = false;
    ws.preview_active = false;

    if let Some(handle) = ws.preview_window.take() {
        let _ = handle.update(cx, |_, window, _| {
            window.remove_window();
        });
    }
    if let Some(handle) = ws.panel_window.take() {
        let _ = handle.update(cx, |_, window, _| {
            window.remove_window();
        });
    }
}

pub fn open_or_toggle_panel(
    workspace: Entity<WorkspaceModel>,
    forced_category: Option<CategoryFilter>,
    cx: &mut App,
) {
    // If panel is already open, close it cleanly (D01: pressing Ctrl+` again dismisses)
    let is_open = workspace.read(cx).panel_window.is_some();
    if is_open && forced_category.is_none() {
        workspace.update(cx, |ws, cx| {
            close_panel_and_preview(ws, cx);
        });
        return;
    }

    // D03: Capture target app context & caret/cursor BEFORE opening our window!
    let (panel_bounds, preview_anchor, target_display_id, target_scale) =
        workspace.update(cx, |ws, _| {
            let platform = ws.service.platform();
            ws.target_context = platform.capture_target_context();
            let displays = platform.current_displays();
            let (caret, cursor) = platform.caret_or_cursor_anchor();

            // Reset session filters on reopen (07-product.md)
            ws.search_query.clear();
            ws.source_filter = SourceFilter::All;
            ws.translation.reset_for_panel_open();
            ws.large_preview = false;
            ws.last_open_instant = Some(Instant::now());

            if let Some(cat) = forced_category {
                ws.category = cat;
            } else if ws.settings.remember_last_category
                && let Some(last_id) = ws.settings.last_category_id.clone()
            {
                ws.category = SystemCategory::from_id(&last_id)
                    .map(CategoryFilter::System)
                    .unwrap_or(CategoryFilter::Custom(last_id));
            } else {
                ws.category = CategoryFilter::System(SystemCategory::All);
            }

            ws.reload_data(false);

            let target_disp = resolve_display_for_panel(
                ws.settings.placement,
                caret,
                cursor,
                ws.settings.last_window_pos,
                &displays,
            );
            let display_id = display_id_from_work_area(&target_disp.id).map(DisplayId::new);
            let scale = target_disp.scale_factor;

            let panel_rect = compute_panel_bounds(
                ws.settings.placement,
                Size {
                    width: ws.settings.panel_width,
                    height: ws.settings.panel_height,
                },
                caret,
                cursor,
                ws.settings.last_window_pos,
                &displays,
            );
            ws.panel_bounds = panel_rect;

            let preview_anchor = compute_preview_bounds(
                panel_rect,
                100.0,
                ws.settings.preview_width,
                340.0,
                ws.settings.preview_mode,
                &displays,
            );
            ws.preview_side = preview_anchor.side;
            (panel_rect, preview_anchor, display_id, scale)
        });

    if is_open {
        return;
    }

    let bounds = Bounds::new(
        GpuiPoint::new(px(panel_bounds.origin.x), px(panel_bounds.origin.y)),
        GpuiSize::new(px(panel_bounds.size.width), px(panel_bounds.size.height)),
    );

    let ws_main = workspace.clone();
    let ws_bubble = workspace.clone();

    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: target_display_id,
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Opaque,
            ..Default::default()
        },
        move |window, cx| {
            if let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(window) {
                configure_floating_window(raw.as_raw(), false);
                position_floating_window(raw.as_raw(), panel_bounds, target_scale);
            }
            // Explicitly activate native window so Windows breaks Foreground Lock and routes keyboard/Esc immediately
            window.activate_window();
            let handle = window.window_handle();
            ws_main.update(cx, |ws, _| {
                ws.panel_window = Some(handle);
                ws.panel_active = true;
            });
            cx.new(|cx| MainPanelView::new(ws_main.clone(), window, cx))
        },
    )
    .detach_and_log_err(cx);

    // P08: Open independent borderless side Preview Bubble window when FloatingBubble fits!
    if preview_anchor.side != PlacementSide::Embedded
        && let Some(pb) = preview_anchor.bounds
        && ws_bubble.read(cx).settings.preview_mode == PreviewDisplayMode::FloatingBubble
    {
        let bubble_bounds = Bounds::new(
            GpuiPoint::new(px(pb.origin.x), px(pb.origin.y)),
            GpuiSize::new(px(pb.size.width), px(pb.size.height)),
        );
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bubble_bounds)),
                display_id: target_display_id,
                titlebar: None,
                focus: false,
                show: true,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Opaque,
                ..Default::default()
            },
            move |window, cx| {
                if let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(window) {
                    configure_floating_window(raw.as_raw(), true);
                    position_floating_window(raw.as_raw(), pb, target_scale);
                }
                let handle = window.window_handle();
                ws_bubble.update(cx, |ws, _| {
                    ws.preview_window = Some(handle);
                });
                cx.new(|cx| PreviewBubbleView::new(ws_bubble.clone(), window, cx))
            },
        )
        .detach_and_log_err(cx);
    }

    cx.activate(true);
}

/// P08 Dual-Window Focus Coordination:
/// Schedules a short grace check when either MainPanel or PreviewBubble deactivates.
/// If focus moved into the sibling window (panel <-> bubble), BOTH stay open!
/// If focus left Snipark entirely (and window is not pinned), BOTH close synchronously!
pub fn schedule_dual_window_blur_check(workspace: Entity<WorkspaceModel>, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(90))
            .await;
        cx.update(|cx| {
            let should_close = {
                let ws = workspace.read(cx);
                let in_open_grace = ws
                    .last_open_instant
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
                !in_open_grace
                    && !ws.settings.pinned_window
                    && !ws.panel_active
                    && !ws.preview_active
                    && ws.panel_window.is_some()
            };
            if should_close {
                workspace.update(cx, |ws, cx| {
                    close_panel_and_preview(ws, cx);
                });
            }
        });
    })
    .detach();
}

pub fn open_settings_window(workspace: Entity<WorkspaceModel>, cx: &mut App) {
    if let Some(existing) = workspace.read(cx).settings_window {
        let ok = existing.update(cx, |_, window, _| {
            window.activate_window();
        });
        if ok.is_ok() {
            cx.activate(true);
            return;
        }
    }

    let bounds = Bounds::centered(None, gpui::size(px(780.0), px(540.0)), cx);
    let ws_clone = workspace.clone();
    let title = t(workspace.read(cx).locale, TextKey::SettingsTitle);

    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            is_resizable: true,
            is_minimizable: true,
            window_background: WindowBackgroundAppearance::Opaque,
            ..Default::default()
        },
        move |window, cx| {
            let handle = window.window_handle();
            ws_clone.update(cx, |ws, _| {
                ws.settings_window = Some(handle);
            });
            cx.new(|cx| SettingsWindowView::new(ws_clone.clone(), window, cx))
        },
    )
    .detach_and_log_err(cx);
    cx.activate(true);
}
