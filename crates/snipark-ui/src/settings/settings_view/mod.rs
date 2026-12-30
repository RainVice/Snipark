mod controls;
mod live_preview;
mod tabs_data;
mod tabs_general;
mod tabs_sync;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, Context, Entity, FocusHandle, Focusable,
    Hsla, KeyDownEvent, ModifiersChangedEvent, MouseButton, MouseMoveEvent, MouseUpEvent,
    Point as GpuiPoint, RenderImage, ScrollHandle, Size as GpuiSize, SpringAnimation, Subscription,
    Task, Window, WindowBounds, WindowKind, WindowOptions, div, ease_out_quint, point, prelude::*,
    px, rgb, rgba,
};
use snipark_application::{
    UpdateCheckOutcome, UpdateError, UpdateReleaseInfo, VerifiedUpdateFile, check_for_update,
    download_verified_update, find_display_for_point,
};
use snipark_domain::{
    BindingScope, CommandId, GlassEngine, GlassSettings, Point, Rect, ResolvedLocale,
    RetentionLimits, ThemeMode,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::hotkey::is_supported_global_key_name;
use snipark_platform::{
    activate_settings_window, configure_settings_window, is_macos, is_windows, native_window_token,
    prefers_reduced_motion, toggle_window_maximize, uses_custom_glass_backdrop,
};
use snipark_storage::{ClearRange, LocalUsageStats, StorageStats};

use crate::shared::config_store::{
    AppConfigStore, DismissPanel, SettingsTab, cleanup_settings_window_closed,
    resolve_adaptive_panel_dark, settings_window_background,
};
use crate::shared::event_wake::keystroke_to_chord;
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    GLASS_SHADOW_PAD, LiveGlassPreviewFrame, PreviewBackdropPreset, RealtimeGlassProfile,
    SPRING_SLIDE_CAPSULE, SPRING_SOLID_SNAP, WindowGlassSpec, build_monitor_glass_backdrop,
    motion_duration_ms, spring_for_motion, synthesize_realtime_window_glass,
};
use crate::shared::text_input::TextInput;
use crate::shared::theme::{RADIUS_BUBBLE, ThemeTokens};
use crate::shared::ui_kit::{
    BannerTone, LiveGlassFrameKey, LiveGlassFrameRequest, LiveGlassFrameResult, attach_window_drag,
    capture_and_synthesize_live_frame, drop_render_image, raw_window_handle_of,
    render_glass_backdrop_layer, replace_render_image, resolve_adaptive_dark,
    resolve_track_drag_position, status_banner,
};

use self::controls::{
    ActiveControlDrag, SegmentRectStore, SettingsDragController, SettingsVisualStyle,
    snap_slider_value, tab_icon_badge,
};

type WindowGlassCacheKey = (i32, i32, i32, i32, GlassSettings, bool, bool);
type PreviewCacheKey = (GlassSettings, bool, PreviewBackdropPreset);

pub(super) struct DropdownOption {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) selected: bool,
    pub(super) on_select: Rc<dyn Fn(&mut App) + 'static>,
}

pub(super) struct OpenSettingsDropdown {
    pub(super) id: &'static str,
    pub(super) options: Vec<DropdownOption>,
}

#[derive(Debug, Clone, Default)]
pub(super) enum UpdateUiState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        latest: String,
    },
    Available(UpdateReleaseInfo),
    Downloading {
        release: UpdateReleaseInfo,
        downloaded: u64,
        total: u64,
    },
    Ready {
        release: UpdateReleaseInfo,
        file: VerifiedUpdateFile,
    },
    Error {
        message: String,
        release: Option<UpdateReleaseInfo>,
    },
}

pub struct SettingsWindowView {
    pub(super) config: Entity<AppConfigStore>,
    pub(super) focus_handle: FocusHandle,
    pub(super) active_tab: SettingsTab,
    pub(super) content_scroll: ScrollHandle,
    pub(super) cap_save_dir_input: Entity<TextInput>,
    pub(super) new_cat_input: Entity<TextInput>,
    pub(super) rename_cat_input: Entity<TextInput>,
    pub(super) new_cat_color: String,
    pub(super) renaming_category_id: Option<String>,
    pub(super) blacklist_input: Entity<TextInput>,
    pub(super) endpoint_input: Entity<TextInput>,
    pub(super) model_input: Entity<TextInput>,
    pub(super) api_key_input: Entity<TextInput>,
    pub(super) sync_device_name_input: Entity<TextInput>,
    pub(super) sync_pair_input: Entity<TextInput>,
    pub(super) sync_pair_code_input: Entity<TextInput>,
    pub(super) sync_rec_import_key_input: Entity<TextInput>,
    pub(super) sync_rec_import_bundle_input: Entity<TextInput>,
    pub(super) sync_ft_save_dir_input: Entity<TextInput>,
    pub(super) sync_peer_rename_input: Entity<TextInput>,
    pub(super) sync_renaming_peer_id: Option<String>,
    pub(super) sync_revealed_recovery_key: Option<String>,
    pub(super) draft_limits: RetentionLimits,
    pub(super) pending_prune_count: Option<usize>,
    pub(super) pending_clear_confirm: Option<(ClearRange, usize)>,
    pub(super) recording_command: Option<CommandId>,
    pub(super) held_modifiers: gpui::Modifiers,
    pub(super) testing_translation: bool,
    pub(super) cached_storage_stats: StorageStats,
    pub(super) cached_usage_stats: LocalUsageStats,
    pub(super) status_banner: Option<(String, BannerTone)>,
    banner_epoch: u64,
    pub(super) preview_preset: PreviewBackdropPreset,
    pub(super) preview_cache: Option<(PreviewCacheKey, LiveGlassPreviewFrame)>,
    window_glass_img: Option<Arc<RenderImage>>,
    resolved_dark: bool,
    last_glass_key: Option<WindowGlassCacheKey>,
    last_live_hash: Option<LiveGlassFrameKey>,
    live_capture_in_flight: bool,
    _live_task: Option<Task<()>>,
    segment_rects: SegmentRectStore,
    nav_rects: Rc<RefCell<Vec<(f32, f32)>>>,
    drag: Rc<RefCell<SettingsDragController>>,
    pub(super) model_download_state:
        HashMap<snipark_domain::OcrEngineChoice, snipark_capture::OcrModelInstallState>,
    pub(super) model_download_cancel:
        HashMap<snipark_domain::OcrEngineChoice, Arc<std::sync::atomic::AtomicBool>>,
    pub(super) model_download_epoch: HashMap<snipark_domain::OcrEngineChoice, u64>,
    pub(super) update_state: UpdateUiState,
    pub(super) update_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub(super) update_epoch: u64,
    pub(super) open_dropdown: Option<OpenSettingsDropdown>,
    pub(super) dropdown_anchors: Rc<RefCell<HashMap<&'static str, Rect>>>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsWindowView {
    pub fn new(
        config: Entity<AppConfigStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (locale, settings, initial_tab, initial_stats, initial_usage) =
            config.update(cx, |cfg, _| {
                let tab = cfg
                    .requested_settings_tab
                    .take()
                    .unwrap_or(SettingsTab::General);
                let stats = cfg.service.storage_stats().unwrap_or_default();
                let usage = if cfg.settings.show_local_stats {
                    cfg.service.local_usage_stats(6).unwrap_or_default()
                } else {
                    LocalUsageStats::default()
                };
                (cfg.locale, cfg.settings.clone(), tab, stats, usage)
            });
        let focus_handle = cx.focus_handle();
        let view_weak = cx.weak_entity();

        let cap_save_dir_input = cx.new(|cx| {
            let mut input = TextInput::new(
                t(locale, TextKey::SettingCaptureSaveDirPlaceholder),
                false,
                settings.theme,
                cx,
            );
            if let Some(dir) = &settings.capture.default_save_dir {
                input.set_text(dir.clone(), cx);
            }
            let vw_sub = view_weak.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = vw_sub.update(cx, |this, cx| this.save_capture_dir_form(window, cx));
            });
            let vw_esc = view_weak.clone();
            input.set_on_escape(move |window, cx| {
                let _ = vw_esc.update(cx, |this, cx| {
                    window.focus(&this.focus_handle, cx);
                });
            });
            let vw_chg = view_weak.clone();
            input.set_on_change(move |_, _, cx| {
                let _ = vw_chg.update(cx, |_, cx| cx.notify());
            });
            input
        });

        let new_cat_input = cx.new(|cx| {
            let mut input = TextInput::new(
                t(locale, TextKey::CatNamePlaceholder),
                false,
                settings.theme,
                cx,
            );
            let vw_sub = view_weak.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = vw_sub.update(cx, |this, cx| this.submit_new_category(window, cx));
            });
            let vw_esc = view_weak.clone();
            input.set_on_escape(move |window, cx| {
                let _ = vw_esc.update(cx, |this, cx| {
                    window.focus(&this.focus_handle, cx);
                });
            });
            input
        });

        let rename_cat_input = cx.new(|cx| {
            let mut input = TextInput::new(
                t(locale, TextKey::CatNamePlaceholder),
                false,
                settings.theme,
                cx,
            );
            let vw_sub = view_weak.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = vw_sub.update(cx, |this, cx| this.submit_rename_category(window, cx));
            });
            let vw_esc = view_weak.clone();
            input.set_on_escape(move |window, cx| {
                let _ = vw_esc.update(cx, |this, cx| {
                    this.renaming_category_id = None;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                });
            });
            input
        });

        let blacklist_input = cx.new(|cx| {
            let mut input = TextInput::new(
                t(locale, TextKey::SettingBlacklistPlaceholder),
                false,
                settings.theme,
                cx,
            );
            let vw_sub = view_weak.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = vw_sub.update(cx, |this, cx| this.submit_add_blacklist(window, cx));
            });
            let vw_esc = view_weak.clone();
            input.set_on_escape(move |window, cx| {
                let _ = vw_esc.update(cx, |this, cx| {
                    window.focus(&this.focus_handle, cx);
                });
            });
            input
        });

        let endpoint_input = cx.new(|cx| {
            let mut input = TextInput::new("https://api.openai.com/v1", false, settings.theme, cx);
            input.set_text(settings.translation.endpoint_url.clone(), cx);
            let vw_sub = view_weak.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = vw_sub.update(cx, |this, cx| this.save_translation_form(window, cx));
            });
            let vw_esc = view_weak.clone();
            input.set_on_escape(move |window, cx| {
                let _ = vw_esc.update(cx, |this, cx| {
                    window.focus(&this.focus_handle, cx);
                });
            });
            let vw_chg = view_weak.clone();
            input.set_on_change(move |_, _, cx| {
                let _ = vw_chg.update(cx, |_, cx| cx.notify());
            });
            input
        });

        let model_input = cx.new(|cx| {
            let mut input = TextInput::new("gpt-4o-mini", false, settings.theme, cx);
            input.set_text(settings.translation.model.clone(), cx);
            let vw_sub = view_weak.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = vw_sub.update(cx, |this, cx| this.save_translation_form(window, cx));
            });
            let vw_esc = view_weak.clone();
            input.set_on_escape(move |window, cx| {
                let _ = vw_esc.update(cx, |this, cx| {
                    window.focus(&this.focus_handle, cx);
                });
            });
            let vw_chg = view_weak.clone();
            input.set_on_change(move |_, _, cx| {
                let _ = vw_chg.update(cx, |_, cx| cx.notify());
            });
            input
        });

        let api_key_input = cx.new(|cx| {
            let mut input = TextInput::new("sk-...", true, settings.theme, cx);
            let vw_sub = view_weak.clone();
            input.set_on_submit(move |_, window, cx| {
                let _ = vw_sub.update(cx, |this, cx| this.save_translation_form(window, cx));
            });
            let vw_esc = view_weak.clone();
            input.set_on_escape(move |window, cx| {
                let _ = vw_esc.update(cx, |this, cx| {
                    window.focus(&this.focus_handle, cx);
                });
            });
            let vw_chg = view_weak.clone();
            input.set_on_change(move |_, _, cx| {
                let _ = vw_chg.update(cx, |_, cx| cx.notify());
            });
            input
        });

        let make_sync_input =
            |placeholder: &str, initial: String, masked: bool, cx: &mut Context<Self>| {
                let ph = placeholder.to_string();
                let vw_esc = view_weak.clone();
                cx.new(|cx| {
                    let mut input = TextInput::new(ph, masked, settings.theme, cx);
                    if !initial.is_empty() {
                        input.set_text(initial, cx);
                    }
                    input.set_on_escape(move |window, cx| {
                        let _ = vw_esc.update(cx, |this, cx| {
                            window.focus(&this.focus_handle, cx);
                        });
                    });
                    input
                })
            };
        let sync_device_name_input = make_sync_input(
            t(locale, TextKey::SyncDeviceNameLabel),
            settings.sync.device_display_name.clone(),
            false,
            cx,
        );
        let sync_pair_input = make_sync_input(
            t(locale, TextKey::SyncLanPairUriPlaceholder),
            String::new(),
            false,
            cx,
        );
        let sync_pair_code_input = make_sync_input("000000", String::new(), false, cx);
        let sync_rec_import_key_input = make_sync_input(
            t(locale, TextKey::SyncRecoveryImportKeyPlaceholder),
            String::new(),
            true,
            cx,
        );
        let sync_rec_import_bundle_input = make_sync_input(
            t(locale, TextKey::SyncRecoveryImportBundlePlaceholder),
            String::new(),
            false,
            cx,
        );
        let sync_ft_save_dir_input = make_sync_input(
            t(locale, TextKey::SyncFileTransferSaveDirPlaceholder),
            settings
                .sync
                .file_transfer_save_dir
                .clone()
                .unwrap_or_default(),
            false,
            cx,
        );
        let sync_peer_rename_input = make_sync_input(
            t(locale, TextKey::SyncPeerRenamePlaceholder),
            String::new(),
            false,
            cx,
        );

        for inp in [
            &cap_save_dir_input,
            &new_cat_input,
            &rename_cat_input,
            &blacklist_input,
            &endpoint_input,
            &model_input,
            &api_key_input,
            &sync_device_name_input,
            &sync_pair_input,
            &sync_pair_code_input,
            &sync_rec_import_key_input,
            &sync_rec_import_bundle_input,
            &sync_ft_save_dir_input,
            &sync_peer_rename_input,
        ] {
            inp.update(cx, |i, cx| i.attach_focus_out(window, cx));
        }

        let cfg_obs = cx.observe(&config, |this, cfg, cx| {
            let (theme_mode, locale, requested_tab) = cfg.update(cx, |c, _| {
                (c.settings.theme, c.locale, c.requested_settings_tab.take())
            });
            if let Some(tab) = requested_tab {
                this.switch_tab(tab, cx);
            }
            this.sync_input_themes(theme_mode, cx);
            this.cap_save_dir_input.update(cx, |i, cx| {
                i.set_placeholder(t(locale, TextKey::SettingCaptureSaveDirPlaceholder), cx);
            });
            this.new_cat_input.update(cx, |i, cx| {
                i.set_placeholder(t(locale, TextKey::CatNamePlaceholder), cx);
            });
            this.rename_cat_input.update(cx, |i, cx| {
                i.set_placeholder(t(locale, TextKey::CatNamePlaceholder), cx);
            });
            this.blacklist_input.update(cx, |i, cx| {
                i.set_placeholder(t(locale, TextKey::SettingBlacklistPlaceholder), cx);
            });
            cx.notify();
        });

        let bounds_sub = cx.observe_window_bounds(window, |this, window, cx| {
            this.refresh_window_glass(window, cx);
            if this.config.read(cx).settings_capture_excluded {
                this.spawn_live_capture_step(window, cx);
            }
            cx.notify();
        });

        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            this.last_glass_key = None;
            this.last_live_hash = None;
            this.refresh_window_glass(window, cx);
            cx.notify();
        });

        let act_sub = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.clear_input_compositions(window, cx);
                this.cancel_hotkey_recording(cx);
                this.finish_pointer_drag(window, cx);
            }
            cx.notify();
        });

        let cfg_close = config.clone();
        let vw_close = view_weak.clone();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = vw_close.update(cx, |this, cx| {
                this.cancel_in_flight_update();
                this.drop_all_gpu_images(Some(window), cx);
            });
            cleanup_settings_window_closed(&cfg_close, true, cx);
            true
        });

        // 20 FPS real-time live backdrop penetration loop for Windows Settings window.
        let live_task = if uses_custom_glass_backdrop() {
            let handle = window.window_handle();
            Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let still_open = cx
                        .update_window(handle, |_, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.spawn_live_capture_step(window, cx);
                            });
                        })
                        .is_ok();
                    if !still_open {
                        break;
                    }
                }
            }))
        } else {
            None
        };

        let initial_os_dark = ThemeTokens::is_dark_mode(settings.theme, window.appearance());
        let mut view = Self {
            config,
            focus_handle,
            active_tab: initial_tab,
            content_scroll: ScrollHandle::new(),
            cap_save_dir_input,
            new_cat_input,
            rename_cat_input,
            new_cat_color: tabs_general::CATEGORY_COLOR_SWATCHES[0].to_string(),
            renaming_category_id: None,
            blacklist_input,
            endpoint_input,
            model_input,
            api_key_input,
            sync_device_name_input,
            sync_pair_input,
            sync_pair_code_input,
            sync_rec_import_key_input,
            sync_rec_import_bundle_input,
            sync_ft_save_dir_input,
            sync_peer_rename_input,
            sync_renaming_peer_id: None,
            sync_revealed_recovery_key: None,
            draft_limits: settings.retention,
            pending_prune_count: None,
            pending_clear_confirm: None,
            recording_command: None,
            held_modifiers: gpui::Modifiers::default(),
            testing_translation: false,
            cached_storage_stats: initial_stats,
            cached_usage_stats: initial_usage,
            status_banner: None,
            banner_epoch: 0,
            preview_preset: PreviewBackdropPreset::Vivid,
            preview_cache: None,
            window_glass_img: None,
            resolved_dark: initial_os_dark,
            last_glass_key: None,
            last_live_hash: None,
            live_capture_in_flight: false,
            _live_task: live_task,
            segment_rects: Rc::new(RefCell::new(HashMap::new())),
            nav_rects: Rc::new(RefCell::new(Vec::new())),
            drag: Rc::new(RefCell::new(SettingsDragController::default())),
            model_download_state: HashMap::new(),
            model_download_cancel: HashMap::new(),
            model_download_epoch: HashMap::new(),
            update_state: UpdateUiState::Idle,
            update_cancel: None,
            update_epoch: 0,
            open_dropdown: None,
            dropdown_anchors: Rc::new(RefCell::new(HashMap::new())),
            _subscriptions: vec![cfg_obs, bounds_sub, appearance_sub, act_sub],
        };
        view.refresh_window_glass(window, cx);
        window.focus(&view.focus_handle, cx);
        view
    }

    pub(super) fn localize_update_error(locale: ResolvedLocale, err: &UpdateError) -> String {
        match err {
            UpdateError::OfflineMode => t(locale, TextKey::SettingUpdateOfflineNotice).to_string(),
            UpdateError::ChecksumMismatch => {
                t(locale, TextKey::SettingUpdateChecksumMismatch).to_string()
            }
            UpdateError::Cancelled => t(locale, TextKey::SettingUpdateCancelled).to_string(),
            UpdateError::NoPlatformAsset => t(locale, TextKey::SettingUpdateNoAsset).to_string(),
            other => t_args(
                locale,
                TextKey::SettingUpdateFailed,
                &[("error", &other.to_string())],
            ),
        }
    }

    pub(super) fn start_update_check(&mut self, cx: &mut Context<Self>) {
        let (offline_only, locale) = {
            let cfg = self.config.read(cx);
            (cfg.settings.translation.offline_only, cfg.locale)
        };
        if offline_only {
            let msg = t(locale, TextKey::SettingUpdateOfflineNotice).to_string();
            self.update_state = UpdateUiState::Error {
                message: msg.clone(),
                release: None,
            };
            self.set_status_banner(msg, BannerTone::Info, cx);
            cx.notify();
            return;
        }
        if let Some(prev) = self.update_cancel.take() {
            prev.store(true, std::sync::atomic::Ordering::Release);
        }
        self.update_epoch = self.update_epoch.wrapping_add(1);
        let epoch = self.update_epoch;
        self.update_state = UpdateUiState::Checking;
        cx.notify();

        let result_slot: Arc<std::sync::Mutex<Option<Result<UpdateCheckOutcome, UpdateError>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let slot_bg = Arc::clone(&result_slot);
        std::thread::spawn(move || {
            let res = check_for_update(false);
            if let Ok(mut g) = slot_bg.lock() {
                *g = Some(res);
            }
        });

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let done = result_slot.lock().ok().and_then(|mut g| g.take());
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.update_epoch != epoch {
                            return false;
                        }
                        if let Some(res) = done {
                            let loc = this.config.read(cx).locale;
                            match res {
                                Ok(UpdateCheckOutcome::UpToDate { latest, .. }) => {
                                    this.update_state = UpdateUiState::UpToDate {
                                        latest: latest.clone(),
                                    };
                                    this.set_status_banner(
                                        t_args(
                                            loc,
                                            TextKey::SettingUpdateUpToDate,
                                            &[("version", &latest)],
                                        ),
                                        BannerTone::Success,
                                        cx,
                                    );
                                }
                                Ok(UpdateCheckOutcome::UpdateAvailable(rel)) => {
                                    let ver = rel.version.clone();
                                    this.update_state = UpdateUiState::Available(rel);
                                    this.set_status_banner(
                                        t_args(
                                            loc,
                                            TextKey::SettingUpdateAvailableTitle,
                                            &[("version", &ver)],
                                        ),
                                        BannerTone::Info,
                                        cx,
                                    );
                                }
                                Err(err) => {
                                    let msg = Self::localize_update_error(loc, &err);
                                    this.update_state = UpdateUiState::Error {
                                        message: msg.clone(),
                                        release: None,
                                    };
                                    this.set_status_banner(msg, BannerTone::Error, cx);
                                }
                            }
                            cx.notify();
                            return false;
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn start_update_download(
        &mut self,
        release: UpdateReleaseInfo,
        cx: &mut Context<Self>,
    ) {
        let (offline_only, data_dir, locale) = {
            let cfg = self.config.read(cx);
            (
                cfg.settings.translation.offline_only,
                cfg.data_dir.clone(),
                cfg.locale,
            )
        };
        if offline_only {
            let msg = t(locale, TextKey::SettingUpdateOfflineNotice).to_string();
            self.update_state = UpdateUiState::Error {
                message: msg.clone(),
                release: Some(release),
            };
            self.set_status_banner(msg, BannerTone::Info, cx);
            cx.notify();
            return;
        }
        if let Some(prev) = self.update_cancel.take() {
            prev.store(true, std::sync::atomic::Ordering::Release);
        }
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.update_cancel = Some(Arc::clone(&cancel));
        self.update_epoch = self.update_epoch.wrapping_add(1);
        let epoch = self.update_epoch;
        let expected_total = release.asset.as_ref().map(|a| a.byte_size).unwrap_or(0);
        self.update_state = UpdateUiState::Downloading {
            release: release.clone(),
            downloaded: 0,
            total: expected_total,
        };
        cx.notify();

        let progress_pair = Arc::new((
            std::sync::atomic::AtomicU64::new(0),
            std::sync::atomic::AtomicU64::new(expected_total),
        ));
        let prog_bg = Arc::clone(&progress_pair);
        let result_slot: Arc<std::sync::Mutex<Option<Result<VerifiedUpdateFile, UpdateError>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let slot_bg = Arc::clone(&result_slot);
        let rel_bg = release.clone();
        std::thread::spawn(move || {
            let res = download_verified_update(&rel_bg, &data_dir, false, &cancel, &|done, tot| {
                prog_bg.0.store(done, std::sync::atomic::Ordering::Relaxed);
                prog_bg.1.store(tot, std::sync::atomic::Ordering::Relaxed);
            });
            if let Ok(mut g) = slot_bg.lock() {
                *g = Some(res);
            }
        });

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let done_res = result_slot.lock().ok().and_then(|mut g| g.take());
                let cur_done = progress_pair.0.load(std::sync::atomic::Ordering::Relaxed);
                let cur_tot = progress_pair.1.load(std::sync::atomic::Ordering::Relaxed);

                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.update_epoch != epoch {
                            return false;
                        }
                        if let Some(res) = done_res {
                            this.update_cancel = None;
                            let loc = this.config.read(cx).locale;
                            match res {
                                Ok(file) => {
                                    let sha_short: String =
                                        file.sha256_hex.chars().take(12).collect();
                                    this.update_state = UpdateUiState::Ready {
                                        release: release.clone(),
                                        file,
                                    };
                                    this.set_status_banner(
                                        t_args(
                                            loc,
                                            TextKey::SettingUpdateReadyTitle,
                                            &[("sha", &sha_short)],
                                        ),
                                        BannerTone::Success,
                                        cx,
                                    );
                                }
                                Err(UpdateError::Cancelled) => {
                                    this.update_state = UpdateUiState::Available(release.clone());
                                    this.set_status_banner(
                                        t(loc, TextKey::SettingUpdateCancelled).to_string(),
                                        BannerTone::Info,
                                        cx,
                                    );
                                }
                                Err(err) => {
                                    let msg = Self::localize_update_error(loc, &err);
                                    this.update_state = UpdateUiState::Error {
                                        message: msg.clone(),
                                        release: Some(release.clone()),
                                    };
                                    this.set_status_banner(msg, BannerTone::Error, cx);
                                }
                            }
                            cx.notify();
                            return false;
                        }

                        if let UpdateUiState::Downloading {
                            downloaded, total, ..
                        } = &mut this.update_state
                            && (*downloaded != cur_done || *total != cur_tot)
                        {
                            *downloaded = cur_done;
                            *total = cur_tot;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn cancel_update_download(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.update_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Release);
        }
        self.update_epoch = self.update_epoch.wrapping_add(1);
        let fallback_rel = match &self.update_state {
            UpdateUiState::Downloading { release, .. } => Some(release.clone()),
            _ => None,
        };
        self.update_state = match fallback_rel {
            Some(rel) => UpdateUiState::Available(rel),
            None => UpdateUiState::Idle,
        };
        let loc = self.config.read(cx).locale;
        self.set_status_banner(
            t(loc, TextKey::SettingUpdateCancelled).to_string(),
            BannerTone::Info,
            cx,
        );
        cx.notify();
    }

    pub(super) fn switch_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.active_tab = tab;
        self.open_dropdown = None;
        self.cancel_hotkey_recording(cx);
        self.renaming_category_id = None;
        self.status_banner = None;
        self.content_scroll.set_offset(point(px(0.0), px(0.0)));
        if tab == SettingsTab::Storage {
            self.refresh_storage_stats(cx);
        }
        cx.notify();
    }

    pub(super) fn refresh_storage_stats(&mut self, cx: &mut Context<Self>) {
        let (svc, show_stats) = {
            let cfg = self.config.read(cx);
            (cfg.service.clone(), cfg.settings.show_local_stats)
        };
        if let Ok(stats) = svc.storage_stats() {
            self.cached_storage_stats = stats;
        }
        self.cached_usage_stats = if show_stats {
            svc.local_usage_stats(6).unwrap_or_default()
        } else {
            LocalUsageStats::default()
        };
    }

    pub(super) fn set_status_banner(
        &mut self,
        message: String,
        tone: BannerTone,
        cx: &mut Context<Self>,
    ) {
        self.banner_epoch = self.banner_epoch.wrapping_add(1);
        let epoch = self.banner_epoch;
        self.status_banner = Some((message, tone));
        cx.notify();

        if matches!(tone, BannerTone::Success | BannerTone::Info) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.banner_epoch == epoch {
                        this.status_banner = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(super) fn drop_all_gpu_images(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        drop_render_image(&mut self.window_glass_img, window.as_deref_mut(), cx);
        self.drop_preview_cache(window.as_deref_mut(), cx);
        let active_drag = self.drag.borrow_mut().active.take();
        if let Some(mut drag) = active_drag {
            drag.drop_lens_image(window, cx);
        }
    }

    pub(super) fn cancel_in_flight_update(&mut self) {
        if let Some(cancel) = self.update_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Release);
        }
        self.update_epoch = self.update_epoch.wrapping_add(1);
    }

    fn close_settings_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_hotkey_recording(cx);
        self.cancel_in_flight_update();
        self.drop_all_gpu_images(Some(window), cx);
        cleanup_settings_window_closed(&self.config, true, cx);
        window.remove_window();
    }

    fn sync_input_themes(&self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.cap_save_dir_input
            .update(cx, |i, cx| i.set_theme_mode(mode, cx));
        self.new_cat_input
            .update(cx, |i, cx| i.set_theme_mode(mode, cx));
        self.rename_cat_input
            .update(cx, |i, cx| i.set_theme_mode(mode, cx));
        self.blacklist_input
            .update(cx, |i, cx| i.set_theme_mode(mode, cx));
        self.endpoint_input
            .update(cx, |i, cx| i.set_theme_mode(mode, cx));
        self.model_input
            .update(cx, |i, cx| i.set_theme_mode(mode, cx));
        self.api_key_input
            .update(cx, |i, cx| i.set_theme_mode(mode, cx));
        for inp in [
            &self.sync_device_name_input,
            &self.sync_pair_input,
            &self.sync_pair_code_input,
            &self.sync_rec_import_key_input,
            &self.sync_rec_import_bundle_input,
            &self.sync_ft_save_dir_input,
            &self.sync_peer_rename_input,
        ] {
            inp.update(cx, |i, cx| i.set_theme_mode(mode, cx));
        }
    }

    /// Unified single-step Windows 20 FPS live backdrop capture reusing
    /// `shared::ui_kit::capture_and_synthesize_live_frame` (used by both timer loop and window moves).
    fn spawn_live_capture_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !uses_custom_glass_backdrop() || self.live_capture_in_flight {
            return;
        }
        let req = {
            let cfg = self.config.read(cx);
            let glass = cfg.settings.glass.clamped();
            if glass.engine == GlassEngine::Solid || !cfg.settings_capture_excluded {
                return;
            }
            let Some(window_token) = cfg.settings_native_token else {
                return;
            };
            let b = window.bounds();
            let is_max = window.is_maximized();
            let pad = if is_max { 0.0 } else { GLASS_SHADOW_PAD };
            let radius = if is_max { 0.0 } else { RADIUS_BUBBLE };
            let os_dark = ThemeTokens::is_dark_mode(cfg.settings.theme, window.appearance());
            LiveGlassFrameRequest {
                window_token,
                width: b.size.width.as_f32(),
                height: b.size.height.as_f32(),
                corner_radius: radius,
                shadow_pad: pad,
                glass,
                profile: RealtimeGlassProfile::SettingsWindow,
                theme_mode: cfg.settings.theme,
                os_dark,
                prev_dark: self.resolved_dark,
                forced_dark: None,
                extra_flag: is_max,
                last_key: self.last_live_hash,
            }
        };

        self.live_capture_in_flight = true;
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let LiveGlassFrameResult {
                next_dark,
                image,
                key,
            } = cx
                .background_executor()
                .spawn(async move { capture_and_synthesize_live_frame(req) })
                .await;

            let _ = cx.update_window(handle, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.live_capture_in_flight = false;
                    let mut changed = false;
                    if this.resolved_dark != next_dark {
                        this.resolved_dark = next_dark;
                        changed = true;
                    }
                    if let Some(new_img) = image {
                        replace_render_image(
                            &mut this.window_glass_img,
                            Some(new_img),
                            Some(window),
                            cx,
                        );
                        this.last_live_hash = key;
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    fn refresh_window_glass(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !uses_custom_glass_backdrop() {
            return;
        }
        let (glass, theme_mode, capture_excluded, monitor_backdrop_present) = {
            let cfg = self.config.read(cx);
            (
                cfg.settings.glass.clamped(),
                cfg.settings.theme,
                cfg.settings_capture_excluded,
                cfg.settings_monitor_backdrop.is_some(),
            )
        };
        let is_glass = glass.engine != GlassEngine::Solid;
        let is_max = window.is_maximized();
        let b = window.bounds();
        let win_rect = Rect::new(
            b.origin.x.as_f32(),
            b.origin.y.as_f32(),
            b.size.width.as_f32(),
            b.size.height.as_f32(),
        );
        let os_dark = ThemeTokens::is_dark_mode(theme_mode, window.appearance());

        let desired_dark = if is_glass && capture_excluded {
            if theme_mode == ThemeMode::System {
                self.resolved_dark
            } else {
                os_dark
            }
        } else if is_glass && monitor_backdrop_present {
            let luma = self
                .config
                .read(cx)
                .settings_monitor_backdrop
                .as_ref()
                .map(|m| m.measure_region_luminance(win_rect));
            let prev = self
                .window_glass_img
                .is_some()
                .then_some(self.resolved_dark);
            resolve_adaptive_dark(theme_mode, luma, os_dark, prev)
        } else {
            os_dark
        };

        let key: WindowGlassCacheKey = (
            win_rect.origin.x.round() as i32,
            win_rect.origin.y.round() as i32,
            win_rect.size.width.round() as i32,
            win_rect.size.height.round() as i32,
            glass,
            desired_dark,
            is_max,
        );
        if self.last_glass_key == Some(key) {
            return;
        }
        let prev_engine = self.last_glass_key.map(|k| k.4.engine);
        let prev_allow_cap = self.last_glass_key.map(|k| k.4.allow_screen_capture);
        let prev_dark = self.last_glass_key.map(|k| k.5);
        self.last_glass_key = Some(key);
        self.resolved_dark = desired_dark;

        if prev_engine != Some(glass.engine)
            || prev_allow_cap != Some(glass.allow_screen_capture)
            || prev_dark != Some(desired_dark)
        {
            window.set_background_appearance(settings_window_background(is_glass));
            if let Some(raw) = raw_window_handle_of(window) {
                let excluded = configure_settings_window(
                    raw,
                    is_glass,
                    desired_dark,
                    glass.allow_screen_capture,
                );
                let cfg_ent = self.config.clone();
                cx.defer(move |cx| {
                    cfg_ent.update(cx, |cfg, _| {
                        cfg.settings_capture_excluded = excluded;
                    });
                });
            }
        }

        if !is_glass {
            drop_render_image(&mut self.window_glass_img, Some(window), cx);
            self.last_live_hash = None;
            return;
        }

        if capture_excluded {
            self.last_live_hash = None;
            self.spawn_live_capture_step(window, cx);
            return;
        }

        let pad = if is_max { 0.0 } else { GLASS_SHADOW_PAD };
        let radius = if is_max { 0.0 } else { RADIUS_BUBBLE };
        let next_img = self
            .config
            .read(cx)
            .settings_monitor_backdrop
            .as_ref()
            .and_then(|snap| {
                synthesize_realtime_window_glass(
                    snap,
                    win_rect,
                    WindowGlassSpec {
                        width: win_rect.size.width,
                        height: win_rect.size.height,
                        corner_radius: radius,
                        shadow_pad: pad,
                        is_dark: desired_dark,
                        settings: glass,
                        profile: RealtimeGlassProfile::SettingsWindow,
                    },
                )
            });
        replace_render_image(&mut self.window_glass_img, next_img, Some(window), cx);
    }

    fn visual_style(
        &self,
        theme: ThemeTokens,
        glass: GlassSettings,
        capture_excluded: bool,
        cx: &Context<Self>,
    ) -> SettingsVisualStyle {
        let clamped = glass.clamped();
        SettingsVisualStyle {
            view: cx.entity(),
            theme,
            glass: clamped,
            is_glass: clamped.engine != GlassEngine::Solid,
            capture_excluded,
            reduce_motion: prefers_reduced_motion(),
            segment_rects: self.segment_rects.clone(),
            drag: self.drag.clone(),
        }
    }

    fn handle_pointer_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let px_x = ev.position.x.as_f32();
        let mut emit_slider: Option<(controls::SliderChangeHandler, u8)> = None;
        let mut changed = false;
        {
            let mut ctrl = self.drag.borrow_mut();
            match ctrl.active.as_mut() {
                Some(ActiveControlDrag::Toggle(t)) => {
                    if t.allow_drag {
                        if !t.moved && (px_x - t.start_x).abs() >= 3.0 {
                            t.moved = true;
                        }
                        if t.moved {
                            let next_t = ((px_x - t.track_left - t.thumb_center_offset)
                                / t.travel.max(1.0))
                            .clamp(0.0, 1.0);
                            if (next_t - t.current_t).abs() > 0.005 {
                                t.current_t = next_t;
                                changed = true;
                            }
                        }
                    }
                }
                Some(ActiveControlDrag::Slider(s)) => {
                    let next_ratio =
                        ((px_x - s.track_left) / s.track_width.max(1.0)).clamp(0.0, 1.0);
                    if (next_ratio - s.current_ratio).abs() > 0.002 {
                        s.current_ratio = next_ratio;
                        changed = true;
                    }
                    let snapped = snap_slider_value(s.min, s.max, s.step, next_ratio);
                    if snapped != s.last_emitted {
                        s.last_emitted = snapped;
                        emit_slider = Some((s.on_change.clone(), snapped));
                    }
                }
                Some(ActiveControlDrag::Segment(seg)) => {
                    if !seg.moved && (px_x - seg.start_x).abs() >= 4.0 {
                        seg.moved = true;
                    }
                    let rel_x = px_x - seg.items_origin_x;
                    let total_w = seg
                        .rects
                        .last()
                        .map(|m| m.left + m.width)
                        .unwrap_or(seg.pill_w);
                    let snap = resolve_track_drag_position(
                        rel_x,
                        total_w,
                        &seg.rects,
                        seg.initial_idx,
                        seg.pill_w,
                        seg.moved,
                    );
                    let next_cx = snap.center_x();
                    if snap.hover_idx != seg.hover_idx
                        || (next_cx - seg.center_x).abs() > 0.4
                        || (snap.pill_width - seg.pill_w).abs() > 0.4
                    {
                        seg.hover_idx = snap.hover_idx;
                        seg.center_x = next_cx;
                        seg.pill_w = snap.pill_width;
                        changed = true;
                    }
                }
                None => {}
            }
        }
        if let Some((cb, val)) = emit_slider {
            cx.defer(move |cx| cb(val, cx));
        }
        if changed {
            window.refresh();
        }
    }

    fn finish_pointer_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (finished, had_pressed) = {
            let mut ctrl = self.drag.borrow_mut();
            (ctrl.active.take(), ctrl.pressed_btn.take().is_some())
        };
        if let Some(mut drag) = finished {
            drag.drop_lens_image(Some(window), cx);
            match drag {
                ActiveControlDrag::Toggle(t) => {
                    let should_toggle = if t.moved {
                        (t.current_t >= 0.5) != t.initial_checked
                    } else {
                        true
                    };
                    if should_toggle {
                        let cb = t.on_toggle;
                        cx.defer(move |cx| cb(cx));
                    }
                }
                ActiveControlDrag::Slider(s) => {
                    let snapped = snap_slider_value(s.min, s.max, s.step, s.current_ratio);
                    if snapped != s.last_emitted {
                        let cb = s.on_change;
                        cx.defer(move |cx| cb(snapped, cx));
                    }
                }
                ActiveControlDrag::Segment(seg) => {
                    let target_idx = if seg.moved {
                        seg.hover_idx
                    } else {
                        seg.initial_idx
                    };
                    if let Some(cb) = seg.commits.get(target_idx).cloned() {
                        cx.defer(move |cx| cb(cx));
                    }
                }
            }
            window.refresh();
        } else if had_pressed {
            window.refresh();
        }
    }

    fn clear_input_compositions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for inp in [
            &self.cap_save_dir_input,
            &self.new_cat_input,
            &self.rename_cat_input,
            &self.blacklist_input,
            &self.endpoint_input,
            &self.model_input,
            &self.api_key_input,
            &self.sync_device_name_input,
            &self.sync_pair_input,
            &self.sync_pair_code_input,
            &self.sync_rec_import_key_input,
            &self.sync_rec_import_bundle_input,
            &self.sync_ft_save_dir_input,
            &self.sync_peer_rename_input,
        ] {
            inp.update(cx, |i, cx| i.clear_composition(window, cx));
        }
    }

    fn active_tab_inputs(&self) -> Vec<&Entity<TextInput>> {
        match self.active_tab {
            SettingsTab::Capture => vec![&self.cap_save_dir_input],
            SettingsTab::Categories => {
                if self.renaming_category_id.is_some() {
                    vec![&self.new_cat_input, &self.rename_cat_input]
                } else {
                    vec![&self.new_cat_input]
                }
            }
            SettingsTab::Privacy => vec![&self.blacklist_input],
            SettingsTab::Translation => {
                vec![&self.endpoint_input, &self.model_input, &self.api_key_input]
            }
            SettingsTab::Sync => vec![
                &self.sync_device_name_input,
                &self.sync_pair_input,
                &self.sync_pair_code_input,
                &self.sync_rec_import_key_input,
                &self.sync_rec_import_bundle_input,
                &self.sync_ft_save_dir_input,
                &self.sync_peer_rename_input,
            ],
            _ => Vec::new(),
        }
    }

    fn is_active_input_composing_ime(&self, window: &Window, cx: &App) -> bool {
        self.active_tab_inputs().into_iter().any(|inp| {
            let r = inp.read(cx);
            r.focus_handle(cx).is_focused(window) && r.is_composing_ime()
        })
    }

    fn blur_focused_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let focused = self
            .active_tab_inputs()
            .into_iter()
            .any(|inp| inp.read(cx).focus_handle(cx).is_focused(window));
        if focused {
            self.renaming_category_id = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
            true
        } else {
            false
        }
    }

    fn on_dismiss_action(&mut self, _: &DismissPanel, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_active_input_composing_ime(window, cx) {
            return;
        }
        if self.recording_command.is_some() {
            self.cancel_hotkey_recording(cx);
            return;
        }
        if self.open_dropdown.take().is_some() {
            cx.notify();
            return;
        }
        if self.blur_focused_input(window, cx) {
            return;
        }
        self.close_settings_window(window, cx);
    }

    fn on_modifiers_changed(
        &mut self,
        ev: &ModifiersChangedEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_command.is_some() && self.held_modifiers != ev.modifiers {
            self.held_modifiers = ev.modifiers;
            cx.notify();
        }
    }

    /// Capture-phase key interceptor active ONLY while recording a hotkey chord so neither
    /// child `TextInput`s nor bubble handlers can swallow shortcuts on macOS or Windows.
    fn on_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = self.recording_command.clone() else {
            return;
        };

        cx.stop_propagation();
        let ks = &ev.keystroke;
        let key_lower = ks.key.trim().to_ascii_lowercase();
        if key_lower.is_empty() {
            return;
        }
        if key_lower == "escape" {
            self.cancel_hotkey_recording(cx);
            return;
        }
        if matches!(
            key_lower.as_str(),
            "control"
                | "shift"
                | "alt"
                | "platform"
                | "meta"
                | "super"
                | "command"
                | "option"
                | "function"
                | "fn"
        ) {
            return;
        }

        let chord = keystroke_to_chord(ks);
        let scope = if matches!(
            cmd,
            CommandId::TogglePanel | CommandId::StartScreenshot | CommandId::PinClipboard
        ) {
            BindingScope::Global
        } else {
            BindingScope::Panel
        };
        let locale = self.config.read(cx).locale;
        if scope == BindingScope::Global && !is_supported_global_key_name(&chord.key) {
            let label = chord.display_label(is_macos());
            self.cancel_hotkey_recording(cx);
            self.set_status_banner(
                t_args(
                    locale,
                    TextKey::ToastHotkeyUnsupported,
                    &[("hotkey", &label)],
                ),
                BannerTone::Error,
                cx,
            );
            return;
        }

        let res = self.config.update(cx, |cfg, cx| {
            let mut next = cfg.keybindings.clone();
            next.replace_command_chord(cmd, scope, chord);
            cfg.apply_keybindings_atomic(next, cx)
        });

        self.recording_command = None;
        self.held_modifiers = gpui::Modifiers::default();
        match res {
            Ok(()) => {
                self.set_status_banner(
                    t(locale, TextKey::ToastSaved).to_string(),
                    BannerTone::Success,
                    cx,
                );
            }
            Err(err) => {
                self.config.read(cx).resume_global_hotkeys();
                self.set_status_banner(err, BannerTone::Error, cx);
            }
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording_command.is_some() {
            return;
        }
        if self.is_active_input_composing_ime(window, cx) {
            return;
        }

        let ks = &ev.keystroke;
        let primary_only = if is_macos() {
            ks.modifiers.platform
                && !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.shift
        } else {
            ks.modifiers.control
                && !ks.modifiers.platform
                && !ks.modifiers.alt
                && !ks.modifiers.shift
        };

        if primary_only {
            match ks.key.as_str() {
                "w" | "W" => {
                    cx.stop_propagation();
                    self.close_settings_window(window, cx);
                    return;
                }
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
                    if let Some(digit) = ks.key.chars().next().and_then(|c| c.to_digit(10))
                        && let Some(&tab) = SettingsTab::ALL.get((digit as usize).saturating_sub(1))
                    {
                        cx.stop_propagation();
                        self.switch_tab(tab, cx);
                        return;
                    }
                }
                "0" => {
                    if let Some(&tab) = SettingsTab::ALL.get(9) {
                        cx.stop_propagation();
                        self.switch_tab(tab, cx);
                        return;
                    }
                }
                _ => {}
            }
        }

        if ks.key == "escape" {
            cx.stop_propagation();
            if self.blur_focused_input(window, cx) {
                return;
            }
            self.close_settings_window(window, cx);
        }
    }

    pub(super) fn recompute_prune_preview(&mut self, cx: &mut Context<Self>) {
        let count = self
            .config
            .read(cx)
            .service
            .preview_retention_prune(&self.draft_limits)
            .unwrap_or(0);
        self.pending_prune_count = Some(count);
    }

    fn render_tab_content(
        &mut self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.active_tab {
            SettingsTab::General => self.render_general(style, locale, cx),
            SettingsTab::Window => self.render_window(style, locale, cx),
            SettingsTab::Preview => self.render_preview(style, locale, cx),
            SettingsTab::Capture => self.render_capture(style, locale, cx),
            SettingsTab::Categories => self.render_categories(style, locale, cx),
            SettingsTab::History => self.render_history(style, locale, cx),
            SettingsTab::Privacy => self.render_privacy(style, locale, cx),
            SettingsTab::Hotkeys => self.render_hotkeys(style, locale, cx),
            SettingsTab::Translation => self.render_translation(style, locale, cx),
            SettingsTab::Sync => self.render_sync(style, locale, cx),
            SettingsTab::Storage => self.render_storage(style, locale, cx),
        }
    }
}

impl Focusable for SettingsWindowView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_window_glass(window, cx);
        let (theme_mode, locale, glass, capture_excluded, has_mon_bg) = {
            let cfg = self.config.read(cx);
            (
                cfg.settings.theme,
                cfg.locale,
                cfg.settings.glass,
                cfg.settings_capture_excluded,
                cfg.settings_monitor_backdrop.is_some(),
            )
        };
        let theme = if glass.engine != GlassEngine::Solid
            && (self.window_glass_img.is_some() || capture_excluded || has_mon_bg)
        {
            if self.resolved_dark {
                ThemeTokens::dark()
            } else {
                ThemeTokens::light()
            }
        } else {
            ThemeTokens::resolve(theme_mode, window.appearance())
        };
        let style = self.visual_style(theme, glass, capture_excluded, cx);
        let content = self.render_tab_content(&style, locale, cx);
        let banner = self.status_banner.clone();
        let window_glass_img = self.window_glass_img.clone();
        let is_window_active = window.is_window_active();
        let reduce_motion = style.reduce_motion;

        let active_nav_idx = SettingsTab::ALL
            .iter()
            .position(|&tab| tab == self.active_tab)
            .unwrap_or(0);
        let measured_nav = {
            let rects = self.nav_rects.borrow();
            if rects.len() == SettingsTab::ALL.len() {
                rects.get(active_nav_idx).copied()
            } else {
                None
            }
        };
        let has_nav_slider = measured_nav.is_some();
        let nav_spring = spring_for_motion(
            if style.is_glass {
                SPRING_SLIDE_CAPSULE
            } else {
                SPRING_SOLID_SNAP
            },
            reduce_motion,
        );
        let nav_rects_store = self.nav_rects.clone();
        let is_glass = style.is_glass;
        let has_window_glass = is_glass && window_glass_img.is_some();

        let nav_items_col = div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .on_children_prepainted(move |bounds, window, _cx| {
                if bounds.is_empty() {
                    return;
                }
                let origin_y = bounds[0].origin.y.as_f32();
                let next: Vec<(f32, f32)> = bounds
                    .iter()
                    .map(|b| (b.origin.y.as_f32() - origin_y, b.size.height.as_f32()))
                    .collect();
                let changed = {
                    let prev = nav_rects_store.borrow();
                    prev.len() != next.len()
                        || prev
                            .iter()
                            .zip(next.iter())
                            .any(|(a, b)| (a.0 - b.0).abs() > 0.5 || (a.1 - b.1).abs() > 0.5)
                };
                if changed {
                    *nav_rects_store.borrow_mut() = next;
                    window.refresh();
                }
            })
            .children(SettingsTab::ALL.into_iter().map(|tab| {
                let active = self.active_tab == tab;
                div()
                    .id(gpui::SharedString::from(format!("stab-{tab:?}")))
                    .relative()
                    .cursor_pointer()
                    .h(px(34.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(9.0))
                    .rounded(px(9.0))
                    .bg(if active && !has_nav_slider {
                        theme.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| if active { s } else { s.bg(theme.row_hover_bg) })
                    .text_size(px(13.0))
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
                        cx.listener(move |this, _, _, cx| {
                            this.switch_tab(tab, cx);
                        }),
                    )
                    .child(tab_icon_badge(tab, 22.0, 13.0))
                    .child(div().truncate().child(t(locale, tab.title_key())))
            }));

        let nav_section = div()
            .relative()
            .mt(px(4.0))
            .flex()
            .flex_col()
            .when_some(measured_nav, |el, (target_y, target_h)| {
                let indicator = div()
                    .relative()
                    .size_full()
                    .rounded(px(9.0))
                    .bg(if is_glass {
                        theme.accent_soft
                    } else {
                        theme.row_selected_bg
                    })
                    .border_1()
                    .border_color(if is_glass {
                        theme.accent.opacity(0.24)
                    } else {
                        theme.divider
                    });
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .child(div().w_full().child(indicator).with_spring(
                            "settings-nav-h",
                            SpringAnimation::new(nav_spring).to(target_h.max(34.0)),
                            |el, h| el.h(px(h.max(28.0))),
                        ))
                        .with_spring(
                            "settings-nav-y",
                            SpringAnimation::new(nav_spring).to(target_y),
                            |el, y| el.top(px(y.max(0.0))),
                        ),
                )
            })
            .child(nav_items_col);

        let view_close = cx.entity();
        let sidebar_top_bar = {
            let mut row = div()
                .w_full()
                .h(px(28.0))
                .flex_shrink_0()
                .flex()
                .items_center();

            if is_macos() {
                row = row.child(div().flex_shrink_0().w(px(68.0)).h(px(18.0)));
            } else {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .pl(px(if is_glass { 2.0 } else { 4.0 }))
                        .pr(px(4.0))
                        .child(render_mac_traffic_lights(
                            view_close,
                            theme,
                            is_window_active,
                        )),
                );
            }

            row.child(attach_window_drag(div().flex_1().h_full()))
        };

        let version_subtitle = format!(
            "v{} · {}",
            env!("CARGO_PKG_VERSION"),
            t(locale, TextKey::SettingsTitle)
        );

        let brand_header = attach_window_drag(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .px(px(6.0))
                .pt(px(4.0))
                .pb(px(10.0))
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(28.0))
                        .rounded(px(8.0))
                        .bg(rgb(0x2563EB))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(Icon::Clipboard, 15.0, gpui::white())),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme.text_primary)
                                .truncate()
                                .child(t(locale, TextKey::AppName)),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(14.0))
                                .text_color(theme.text_tertiary)
                                .truncate()
                                .child(version_subtitle),
                        ),
                ),
        );

        let sidebar_inner = div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(px(10.0))
            .pt(px(if is_glass { 8.0 } else { 10.0 }))
            .pb(px(12.0))
            .when(is_glass, |el| {
                el.rounded(px(14.0))
                    .bg(theme.settings_glass_sidebar_bg)
                    .border_1()
                    .border_color(theme.settings_glass_rim)
                    .shadow(theme.control_lift_shadow())
            })
            .when(!is_glass, |el| {
                el.bg(theme.solid_sidebar_bg)
                    .border_r_1()
                    .border_color(theme.divider)
            })
            .child(sidebar_top_bar)
            .child(brand_header)
            .child(nav_section);

        let sidebar_slot = if is_glass {
            div()
                .relative()
                .flex_shrink_0()
                .w(px(220.0))
                .h_full()
                .pl(px(10.0))
                .py(px(10.0))
                .child(sidebar_inner)
        } else {
            div()
                .relative()
                .flex_shrink_0()
                .w(px(220.0))
                .h_full()
                .child(sidebar_inner)
        };

        let content_header = attach_window_drag(
            div()
                .w_full()
                .h(px(52.0))
                .flex_shrink_0()
                .px(px(24.0))
                .border_b_1()
                .border_color(theme.divider)
                .flex()
                .items_center()
                .gap(px(10.0))
                .when(is_macos(), |el| {
                    el.on_mouse_down(MouseButton::Left, |ev, window, _| {
                        if ev.click_count >= 2 {
                            window.titlebar_double_click();
                        }
                    })
                })
                .child(tab_icon_badge(self.active_tab, 24.0, 13.5))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme.text_primary)
                        .child(t(locale, self.active_tab.title_key())),
                ),
        );

        let pinned_banner = banner.map(|(msg, tone)| {
            let view_dismiss = cx.entity();
            div()
                .w_full()
                .flex_shrink_0()
                .px(px(24.0))
                .pt(px(12.0))
                .child(status_banner(
                    tone,
                    msg,
                    theme,
                    Some(Box::new(move |_, cx| {
                        view_dismiss.update(cx, |this, cx| {
                            this.status_banner = None;
                            cx.notify();
                        });
                    })),
                ))
        });

        let rounded_apron = is_windows() && !window.is_maximized();
        let card_bg = if !is_glass {
            theme.solid_panel_bg
        } else if has_window_glass {
            gpui::transparent_black()
        } else {
            theme.settings_glass_bg
        };

        let tab_anim_ms = motion_duration_ms(120, reduce_motion);
        let tab_slide_px = if reduce_motion { 0.0 } else { 4.0 };

        let window_card = div()
            .relative()
            .size_full()
            .flex()
            .bg(card_bg)
            .text_color(theme.text_primary)
            .when(rounded_apron, |el| {
                el.rounded(px(RADIUS_BUBBLE)).overflow_hidden()
            })
            .when(rounded_apron && (!is_glass || !has_window_glass), |el| {
                el.border_1()
                    .border_color(if is_glass {
                        theme.settings_glass_rim
                    } else {
                        theme.border
                    })
                    .shadow(theme.popover_shadow())
            })
            .when(rounded_apron && is_glass && has_window_glass, |el| {
                el.border_1().border_color(theme.settings_glass_rim)
            })
            .child(sidebar_slot)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(content_header)
                    .when_some(pinned_banner, |el, b| el.child(b))
                    .child(
                        div()
                            .id("settings-content-scroll")
                            .track_scroll(&self.content_scroll)
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .on_scroll(cx.listener(|this, _, _, cx| {
                                if this.open_dropdown.take().is_some() {
                                    cx.notify();
                                }
                            }))
                            .flex()
                            .flex_col()
                            .gap(px(16.0))
                            .px(px(24.0))
                            .pt(px(16.0))
                            .pb(px(24.0))
                            .child(
                                div().w_full().min_w_0().child(content).with_animation(
                                    gpui::SharedString::from(format!(
                                        "settings-tab-{:?}",
                                        self.active_tab
                                    )),
                                    Animation::new(Duration::from_millis(tab_anim_ms))
                                        .with_easing(ease_out_quint()),
                                    move |el, delta| {
                                        el.opacity(0.35 + 0.65 * delta)
                                            .mt(px((1.0 - delta) * tab_slide_px))
                                    },
                                ),
                            ),
                    ),
            );

        let dropdown_overlay = self.open_dropdown.as_ref().and_then(|dd| {
            let anchor = self.dropdown_anchors.borrow().get(dd.id).copied()?;
            let vp = window.viewport_size();
            let vp_w = f32::from(vp.width);
            let vp_h = f32::from(vp.height);
            let row_h = 30.0f32;
            let pad_y = 5.0f32;
            let row_gap = 2.0f32;
            let count = dd.options.len().max(1) as f32;
            let menu_h = pad_y * 2.0 + count * row_h + (count - 1.0) * row_gap;
            let menu_w = anchor.size.width.max(132.0).min((vp_w - 24.0).max(132.0));
            let left = (anchor.origin.x + anchor.size.width - menu_w)
                .clamp(12.0, (vp_w - menu_w - 12.0).max(12.0));
            let open_up =
                anchor.bottom() + 4.0 + menu_h > vp_h - 12.0 && anchor.top() - 4.0 - menu_h >= 12.0;
            let top = if open_up {
                anchor.top() - 4.0 - menu_h
            } else {
                anchor.bottom() + 4.0
            };

            let items: Vec<AnyElement> = dd
                .options
                .iter()
                .map(|opt| {
                    let on_select = opt.on_select.clone();
                    let selected = opt.selected;
                    let lbl = opt.label.clone();
                    let id = gpui::SharedString::from(opt.id.clone());
                    let view_pick = cx.entity();
                    div()
                        .id(id)
                        .h(px(row_h))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(if selected {
                            theme.accent_soft
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(|s| s.bg(theme.row_hover_bg))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            on_select(cx);
                            view_pick.update(cx, |this, cx| {
                                this.open_dropdown = None;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(if selected {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .text_color(if selected {
                                    theme.accent
                                } else {
                                    theme.text_primary
                                })
                                .whitespace_nowrap()
                                .child(lbl),
                        )
                        .when(selected, |el| {
                            el.child(icon(Icon::Check, 12.5, theme.accent))
                        })
                        .into_any_element()
                })
                .collect();

            let view_scrim = cx.entity();
            Some(
                div()
                    .id("settings-dropdown-scrim")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        view_scrim.update(cx, |this, cx| {
                            this.open_dropdown = None;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .id("settings-dropdown-menu")
                            .absolute()
                            .left(px(left))
                            .top(px(top))
                            .w(px(menu_w))
                            .p(px(pad_y))
                            .rounded(px(12.0))
                            .bg(theme.solid_card_bg)
                            .border_1()
                            .border_color(theme.border)
                            .shadow(theme.popover_shadow())
                            .occlude()
                            .flex()
                            .flex_col()
                            .gap(px(row_gap))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .children(items),
                    )
                    .into_any_element(),
            )
        });

        div()
            .id("snipark-settings-window")
            .relative()
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(gpui::transparent_black())
            .when(rounded_apron, |el| el.p(px(GLASS_SHADOW_PAD)))
            .on_action(cx.listener(Self::on_dismiss_action))
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_mouse_move(cx.listener(Self::handle_pointer_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.finish_pointer_drag(window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.finish_pointer_drag(window, cx);
                }),
            )
            .when_some(
                render_glass_backdrop_layer(window_glass_img.filter(|_| is_glass), 0.0),
                |el, bg| el.child(bg),
            )
            .child(window_card)
            .when_some(dropdown_overlay, |el, ov| el.child(ov))
    }
}

struct TrafficLightSpec {
    id: &'static str,
    active_bg: Hsla,
    active_border: Hsla,
    hover_border: Hsla,
    inactive_bg: Hsla,
    inactive_border: Hsla,
    window_active: bool,
}

/// Shared traffic light dot with generous `20×24px` hit target wrapping the `12×12px` visual dot.
fn traffic_light_dot(
    spec: TrafficLightSpec,
    glyph: AnyElement,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(spec.id)
        .cursor_pointer()
        .w(px(20.0))
        .h(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_click(window, cx);
        })
        .child(
            div()
                .size(px(12.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if spec.window_active {
                    spec.active_bg
                } else {
                    spec.inactive_bg
                })
                .border_1()
                .border_color(if spec.window_active {
                    spec.active_border
                } else {
                    spec.inactive_border
                })
                .group_hover("mac-traffic-lights", move |s| {
                    s.bg(spec.active_bg).border_color(spec.hover_border)
                })
                .child(
                    div()
                        .opacity(0.0)
                        .group_hover("mac-traffic-lights", |s| s.opacity(1.0))
                        .child(glyph),
                ),
        )
        .into_any_element()
}

fn render_mac_traffic_lights(
    view: Entity<SettingsWindowView>,
    theme: ThemeTokens,
    window_active: bool,
) -> AnyElement {
    let inactive_bg: Hsla = if theme.is_dark {
        rgba(0xFFFFFF2E).into()
    } else {
        rgba(0x0F172A24).into()
    };
    let inactive_border: Hsla = if theme.is_dark {
        rgba(0xFFFFFF20).into()
    } else {
        rgba(0x0F172A18).into()
    };

    div()
        .group("mac-traffic-lights")
        .flex()
        .items_center()
        .child(traffic_light_dot(
            TrafficLightSpec {
                id: "mac-dot-close",
                active_bg: rgb(0xFF5F57).into(),
                active_border: rgba(0xE0443E88).into(),
                hover_border: rgba(0xE0443E99).into(),
                inactive_bg,
                inactive_border,
                window_active,
            },
            icon(Icon::Close, 7.5, rgba(0x520000D8).into()).into_any_element(),
            move |window, cx| {
                view.update(cx, |this, cx| {
                    this.close_settings_window(window, cx);
                });
            },
        ))
        .child(traffic_light_dot(
            TrafficLightSpec {
                id: "mac-dot-min",
                active_bg: rgb(0xFEBC2E).into(),
                active_border: rgba(0xD89E2488).into(),
                hover_border: rgba(0xD89E2499).into(),
                inactive_bg,
                inactive_border,
                window_active,
            },
            div()
                .w(px(6.5))
                .h(px(1.5))
                .rounded_full()
                .bg(rgba(0x6B4200D8))
                .into_any_element(),
            |window, _| {
                window.minimize_window();
            },
        ))
        .child(traffic_light_dot(
            TrafficLightSpec {
                id: "mac-dot-max",
                active_bg: rgb(0x28C840).into(),
                active_border: rgba(0x1AAB2988).into(),
                hover_border: rgba(0x1AAB2999).into(),
                inactive_bg,
                inactive_border,
                window_active,
            },
            icon(Icon::Plus, 7.5, rgba(0x004D0AD8).into()).into_any_element(),
            |window, _| {
                let toggled = raw_window_handle_of(window).is_some_and(toggle_window_maximize);
                if !toggled {
                    window.zoom_window();
                }
            },
        ))
        .into_any_element()
}

/// Opens (or raises and deep-links) the Snipark Preferences window.
pub fn open_settings_window(
    config: Entity<AppConfigStore>,
    initial_tab: Option<SettingsTab>,
    cx: &mut App,
) {
    if let Some(tab) = initial_tab {
        config.update(cx, |cfg, cx| cfg.request_settings_tab(tab, cx));
    }

    if let Some(existing) = config.read(cx).settings_window {
        let ok = existing.update(cx, |_, window, _| {
            if let Some(raw) = raw_window_handle_of(window) {
                activate_settings_window(raw);
            }
            window.activate_window();
        });
        if ok.is_ok() {
            cx.activate(true);
            return;
        }
    }

    let shadow_pad = if uses_custom_glass_backdrop() {
        GLASS_SHADOW_PAD * 2.0
    } else {
        0.0
    };
    let bounds = Bounds::centered(
        None,
        gpui::size(px(840.0 + shadow_pad), px(620.0 + shadow_pad)),
        cx,
    );
    let center_pt = Point {
        x: bounds.center().x.as_f32(),
        y: bounds.center().y.as_f32(),
    };
    let cfg_clone = config.clone();
    let (title, is_glass, theme_mode, allow_screen_capture, initial_luma) =
        config.update(cx, |cfg, _| {
            let win_rect = Rect::new(
                bounds.origin.x.as_f32(),
                bounds.origin.y.as_f32(),
                bounds.size.width.as_f32(),
                bounds.size.height.as_f32(),
            );
            if uses_custom_glass_backdrop() {
                let displays = cfg.service.platform().current_displays();
                let target_disp = find_display_for_point(&displays, Some(center_pt));
                cfg.settings_monitor_backdrop =
                    build_monitor_glass_backdrop(target_disp.work_area, target_disp.scale_factor);
            } else {
                cfg.settings_monitor_backdrop = None;
            }
            let luma = cfg
                .settings_monitor_backdrop
                .as_ref()
                .map(|m| m.measure_region_luminance(win_rect));
            cfg.custom_categories = cfg.service.list_custom_categories().unwrap_or_default();
            (
                t(cfg.locale, TextKey::SettingsTitle),
                cfg.settings.glass.engine != GlassEngine::Solid,
                cfg.settings.theme,
                cfg.settings.glass.allow_screen_capture,
                luma,
            )
        });
    let window_background = settings_window_background(is_glass);

    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: (!is_windows()).then(|| GpuiSize::new(px(760.0), px(520.0))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                traffic_light_position: Some(GpuiPoint::new(px(16.0), px(15.0))),
            }),
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            is_resizable: !is_windows(),
            is_minimizable: true,
            app_owns_titlebar_drag: is_macos(),
            window_background,
            ..Default::default()
        },
        move |window, cx| {
            let os_dark = ThemeTokens::is_dark_mode(theme_mode, window.appearance());
            let is_dark = if is_glass {
                resolve_adaptive_panel_dark(theme_mode, initial_luma, os_dark, None)
            } else {
                os_dark
            };
            window.set_background_appearance(settings_window_background(is_glass));
            let mut settings_token = None;
            let mut settings_excluded = false;
            if let Some(raw_handle) = raw_window_handle_of(window) {
                settings_excluded =
                    configure_settings_window(raw_handle, is_glass, is_dark, allow_screen_capture);
                settings_token = native_window_token(raw_handle);
                activate_settings_window(raw_handle);
            }
            if is_windows() {
                window.bounds_changed(cx);
            }
            window.activate_window();
            cx.activate(true);

            let handle = window.window_handle();
            cfg_clone.update(cx, |cfg, _| {
                cfg.settings_window = Some(handle);
                cfg.settings_native_token = settings_token;
                cfg.settings_capture_excluded = settings_excluded;
            });
            cfg_clone.read(cx).sync_window_open_flag(cx);
            cx.new(|cx| SettingsWindowView::new(cfg_clone.clone(), window, cx))
        },
    )
    .detach_and_log_err(cx);
}
