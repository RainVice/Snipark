use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use gpui::{App, Context, Entity, KeyBinding, QuitMode, Task, Window, prelude::*};
use snipark_application::ClipboardService;
use snipark_capture::{OcrModelInstallState, PixelBuffer};
use snipark_domain::{CategoryFilter, CommandId, EntryId, IngestOutcome};
use snipark_i18n::{TextKey, resolve_locale, t};
use snipark_platform::hotkey::GlobalHotkeyAction;
use snipark_platform::{
    ListenerEvent, NativeHotkeyController, NativeTrayController, TrayAction, TrayStatus,
    create_ocr_engine_and_manager, create_save_file_dialog_port, create_screen_capture_port,
    create_screen_recording_port, is_any_floating_window_foreground, sample_floating_pointer_click,
};

use crate::capture::{CaptureCoordinator, CaptureHostCallbacks};
use crate::clipboard::workspace::{
    ClipboardHostCallbacks, WorkspaceModel, close_panel_and_preview, close_panel_and_preview_from,
    open_or_toggle_panel, schedule_idle_memory_trim, schedule_preview_bubble_sync,
    spawn_idle_memory_trim,
};
use crate::settings::open_settings_window;
use crate::shared::config_store::{
    AppConfigStore, ConfigHostCallbacks, DismissPanel, SettingsTab, format_hotkey_apply_error,
};
use crate::shared::event_wake::EventWake;
use crate::shared::liquid_glass::GLASS_SHADOW_PAD;
use crate::shared::sync_store::SharedSyncStore;
use crate::shared::translation::SharedTranslator;

/// Top-level composition coordinator.
///
/// This is the ONLY module in `snipark-ui` that connects `clipboard/`, `capture/`, and `settings/`.
/// None of those three feature modules imports or calls another directly.
pub struct SniparkAppController;

impl SniparkAppController {
    pub fn bootstrap(
        service: Arc<ClipboardService>,
        data_dir: PathBuf,
        listener_rx: Receiver<ListenerEvent>,
        stop_flag: Arc<AtomicBool>,
        event_wake: EventWake,
        open_panel_on_start: bool,
        cx: &mut App,
    ) {
        cx.set_quit_mode(QuitMode::Explicit);
        cx.bind_keys([KeyBinding::new("escape", DismissPanel, None)]);

        let any_window_open = Arc::new(AtomicBool::new(false));
        let settings_window_open = Arc::new(AtomicBool::new(false));
        let capture_windows_open = Arc::new(AtomicBool::new(false));
        let tray_dirty = Arc::new(AtomicBool::new(false));

        let config_store = cx.new(|_| {
            AppConfigStore::new(
                service.clone(),
                data_dir.clone(),
                any_window_open.clone(),
                settings_window_open.clone(),
                tray_dirty.clone(),
                Some(event_wake.clone()),
            )
        });

        let workspace = cx.new(|_| {
            let mut ws = WorkspaceModel::new(service.clone(), data_dir);
            ws.any_window_open = any_window_open.clone();
            ws.settings_window_open = settings_window_open.clone();
            ws.capture_windows_open = capture_windows_open.clone();
            ws.tray_dirty = tray_dirty.clone();
            ws.event_wake = Some(event_wake.clone());
            ws
        });

        let (
            initial_locale,
            initial_paused,
            initial_bindings,
            initial_capture_cfg,
            initial_translation_cfg,
            initial_theme,
            initial_glass,
            initial_full_settings,
        ) = {
            let cfg = config_store.read(cx);
            (
                cfg.locale,
                cfg.is_paused(),
                cfg.keybindings.clone(),
                cfg.settings.capture.clone(),
                cfg.settings.translation.clone(),
                cfg.settings.theme,
                cfg.settings.glass,
                cfg.settings.clone(),
            )
        };
        let initial_status = if initial_paused {
            TrayStatus::Paused
        } else {
            TrayStatus::Recording
        };

        // Shared decoupled translator reused by Capture/Pin OCR without ever touching the clipboard.
        let shared_translator = Arc::new(SharedTranslator::new(
            service.translator(),
            initial_translation_cfg,
        ));

        // Shared neutral sync store (zero sockets, mDNS, or polling when channels are off).
        let wake_for_sync = event_wake.notifier();
        let sync_store = SharedSyncStore::new(
            service.clone(),
            &initial_full_settings,
            Arc::new(move || wake_for_sync()),
        )
        .ok()
        .map(Arc::new);
        if let Some(ref ss) = sync_store {
            ss.apply_settings(&initial_full_settings);
        }

        // Wire CaptureCoordinator upward callbacks -> ClipboardService / AppConfigStore / WorkspaceModel
        let capture_callbacks = {
            let ws_img = workspace.clone();
            let svc_img = service.clone();
            let svc_txt = service.clone();
            let ws_ocr = workspace.clone();
            let svc_ocr = service.clone();
            let cfg_consent = config_store.clone();
            let tr_consent = shared_translator.clone();
            let cfg_switch = config_store.clone();
            let tr_switch = shared_translator.clone();
            let cfg_target = config_store.clone();
            let tr_target = shared_translator.clone();
            let cfg_settings = config_store.clone();
            let ws_toast = workspace.clone();
            let ws_excl = workspace.clone();
            let ws_cap_trim = workspace.clone();
            let cap_open_flag = capture_windows_open.clone();

            CaptureHostCallbacks {
                on_store_and_optionally_copy_image: Rc::new(move |buf, copy_os, cx| {
                    let svc_bg = svc_img.clone();
                    let ws_after = ws_img.downgrade();
                    cx.spawn(async move |cx| {
                        let ok = cx
                            .background_executor()
                            .spawn(async move {
                                let png = match buf.to_png() {
                                    Ok(b) => b,
                                    Err(err) => {
                                        tracing::warn!("capture png encode failed: {err}");
                                        return false;
                                    }
                                };
                                svc_bg
                                    .ingest_internal_image(
                                        png,
                                        buf.width,
                                        buf.height,
                                        "io.github.rainvice.snipark.capture",
                                        "Snipark Capture",
                                        copy_os,
                                    )
                                    .is_ok()
                            })
                            .await;
                        cx.update(|cx| {
                            let trim_req = ws_after
                                .update(cx, |ws, cx| {
                                    if ok && ws.panel_window.is_some() {
                                        ws.reload_data(true);
                                        cx.notify();
                                        schedule_preview_bubble_sync(cx.entity(), cx);
                                        None
                                    } else if !ws.has_any_window_open()
                                        && !ws.capture_windows_open.load(Ordering::Acquire)
                                    {
                                        Some((cx.entity(), ws.bump_idle_trim_generation()))
                                    } else {
                                        None
                                    }
                                })
                                .ok()
                                .flatten();
                            if let Some((ws_entity, trim_gen)) = trim_req {
                                spawn_idle_memory_trim(ws_entity, trim_gen, cx);
                            }
                        });
                    })
                    .detach();
                }),
                on_copy_text: Rc::new(move |text, _cx| {
                    let _ = svc_txt.copy_or_paste_text(&text, false, None);
                }),
                on_attach_ocr: Rc::new(move |entry_id, version, text, engine_id, cx| {
                    if let Ok(true) = svc_ocr.attach_ocr_text(&entry_id, version, &text, &engine_id)
                    {
                        ws_ocr.update(cx, |ws, cx| {
                            let msg = t(ws.locale, TextKey::ToastOcrAttached).to_string();
                            ws.show_toast(msg, false, false, cx);
                            if ws.panel_window.is_some() {
                                ws.reload_data(true);
                                cx.notify();
                                schedule_preview_bubble_sync(cx.entity(), cx);
                            }
                        });
                    }
                }),
                on_accept_translation_consent: Rc::new(move |cx| {
                    let next_ts = cfg_consent.update(cx, |cfg, cx| {
                        let mut next = cfg.settings.clone();
                        next.translation.consent_accepted = true;
                        let ts = next.translation.clone();
                        cfg.apply_settings(next, false, cx);
                        ts
                    });
                    tr_consent.sync_settings(next_ts);
                }),
                on_switch_translation_provider: Rc::new(move |provider, cx| {
                    let next_ts = cfg_switch.update(cx, |cfg, cx| {
                        let mut next = cfg.settings.clone();
                        next.translation.provider = provider;
                        let ts = next.translation.clone();
                        cfg.apply_settings(next, false, cx);
                        ts
                    });
                    tr_switch.sync_settings(next_ts);
                }),
                on_switch_translation_target_lang: Rc::new(move |target, cx| {
                    let next_ts = cfg_target.update(cx, |cfg, cx| {
                        let mut next = cfg.settings.clone();
                        next.translation.target_language = target;
                        let ts = next.translation.clone();
                        cfg.apply_settings(next, false, cx);
                        ts
                    });
                    tr_target.sync_settings(next_ts);
                }),
                on_open_settings: Rc::new(move |cx| {
                    let tab = cfg_settings
                        .update(cx, |cfg, _| cfg.requested_settings_tab.take())
                        .or(Some(SettingsTab::Translation));
                    open_settings_window(cfg_settings.clone(), tab, cx);
                }),
                on_toast: Rc::new(move |msg, is_error, cx| {
                    ws_toast.update(cx, |ws, cx| {
                        ws.show_toast(msg, is_error, false, cx);
                    });
                }),
                exclude_tokens_provider: Rc::new(move |cx| {
                    ws_excl.read(cx).floating_window_tokens()
                }),
                on_capture_ui_active_changed: Rc::new(move |active, cx| {
                    cap_open_flag.store(active, Ordering::Release);
                    if !active {
                        schedule_idle_memory_trim(ws_cap_trim.clone(), cx);
                    }
                }),
            }
        };

        let capture_port = create_screen_capture_port();
        let models_base_dir = config_store.read(cx).data_dir.clone();
        let (ocr_engine, ocr_model_manager) =
            create_ocr_engine_and_manager(&models_base_dir, initial_capture_cfg.ocr_engine);
        let recording_port = create_screen_recording_port();
        let save_dialog = create_save_file_dialog_port();

        config_store.update(cx, |cfg, _| {
            cfg.ocr_model_manager = Some(ocr_model_manager.clone());
        });

        let initial_pin_sc = config_store
            .read(cx)
            .keybindings
            .primary_label(&CommandId::PinClipboard);
        let capture = cx.new(|_| {
            let mut coord = CaptureCoordinator::new(
                crate::capture::controller::CapturePorts {
                    capture: capture_port,
                    ocr: ocr_engine.clone(),
                    ocr_model_manager: ocr_model_manager.clone(),
                    recording: recording_port,
                    save_dialog,
                    translator: shared_translator.clone(),
                },
                initial_capture_cfg,
                initial_locale,
                initial_theme,
                initial_glass,
                capture_callbacks,
            );
            coord.pin_shortcut_label = initial_pin_sc;
            coord
        });

        // Wire AppConfigStore upward callbacks -> WorkspaceModel, CaptureCoordinator, SharedTranslator
        let config_callbacks = {
            let ws_settings = workspace.clone();
            let cap_settings = capture.clone();
            let cap_keys = capture.clone();
            let tr_settings = shared_translator.clone();
            let ocr_settings = ocr_engine.clone();
            let ws_keys = workspace.clone();
            let ws_data = workspace.clone();
            let ws_closed = workspace.clone();
            let ws_open_check = workspace.clone();

            let sync_settings_cb = sync_store.clone();
            ConfigHostCallbacks {
                on_settings_applied: Some(Rc::new(move |next, visual_changed, cx| {
                    let loc = resolve_locale(next.language);
                    tr_settings.sync_settings(next.translation.clone());
                    if let Some(ref ss) = sync_settings_cb {
                        ss.apply_settings(&next);
                    }
                    ocr_settings.set_engine(next.capture.ocr_engine);
                    cap_settings.update(cx, |c, cx| {
                        if c.settings != next.capture
                            || c.locale != loc
                            || c.theme_mode != next.theme
                            || c.glass != next.glass
                        {
                            c.sync_preferences(
                                next.capture.clone(),
                                loc,
                                next.theme,
                                next.glass,
                                cx,
                            );
                        }
                    });
                    ws_settings.update(cx, |ws, cx| {
                        ws.sync_from_config(next, visual_changed, cx);
                    });
                })),
                on_keybindings_changed: Some(Rc::new(move |next, cx| {
                    let pin_sc = next.primary_label(&CommandId::PinClipboard);
                    cap_keys.update(cx, |c, cx| {
                        c.set_pin_shortcut_label(pin_sc, cx);
                    });
                    ws_keys.update(cx, |ws, cx| {
                        ws.sync_keybindings(next, cx);
                    });
                })),
                on_data_mutated: Some(Rc::new(move |preserve_selected_id, cx| {
                    ws_data.update(cx, |ws, cx| {
                        if ws.panel_window.is_some() {
                            ws.reload_data(preserve_selected_id);
                            cx.notify();
                            schedule_preview_bubble_sync(cx.entity(), cx);
                        }
                    });
                })),
                on_settings_window_closed: Some(Rc::new(move |cx| {
                    let trim_gen = ws_closed.update(cx, |ws, _| {
                        if !ws.has_any_window_open() {
                            ws.custom_categories.clear();
                            ws.custom_categories.shrink_to_fit();
                        }
                        ws.bump_idle_trim_generation()
                    });
                    spawn_idle_memory_trim(ws_closed.clone(), trim_gen, cx);
                })),
                is_other_window_open: Some(Rc::new(move |cx| {
                    ws_open_check.read(cx).has_clipboard_window_open()
                })),
            }
        };

        // Wire Clipboard UI upward callbacks -> AppConfigStore & CaptureCoordinator
        let clipboard_callbacks = {
            let cfg_open = config_store.clone();
            let cfg_persist = config_store.clone();
            let cfg_refresh = config_store.clone();
            let cap_pin = capture.clone();
            let svc_pin = service.clone();
            let cap_edit = capture.clone();
            let svc_edit = service.clone();
            let cap_ocr = capture.clone();
            let svc_ocr_run = service.clone();
            let cap_ocr_win = capture.clone();
            let svc_ocr_win = service.clone();
            let ws_close_for_ocr_win = workspace.clone();
            let cap_shot = capture.clone();
            let ws_close_for_shot = workspace.clone();
            let sync_flag = sync_store.clone();
            let svc_flag = service.clone();
            let sync_cat = sync_store.clone();
            let svc_cat = service.clone();
            let sync_ecat = sync_store.clone();
            let svc_ecat = service.clone();
            let sync_del = sync_store.clone();
            let svc_del = service.clone();
            let sync_send = sync_store.clone();
            let svc_send = service.clone();
            let ws_send = workspace.clone();
            let sync_dl = sync_store.clone();
            let svc_dl = service.clone();
            let ws_dl = workspace.clone();

            ClipboardHostCallbacks {
                on_open_settings: Some(Rc::new(move |tab, cx| {
                    let target = tab.or_else(|| {
                        cfg_open.update(cx, |cfg, _| cfg.requested_settings_tab.take())
                    });
                    open_settings_window(cfg_open.clone(), target, cx);
                })),
                on_persist_settings: Some(Rc::new(move |next, apply_prune, cx| {
                    cfg_persist.update(cx, |cfg, cx| {
                        cfg.apply_settings(next, apply_prune, cx);
                    });
                })),
                on_refresh_config: Some(Rc::new(move |cx| {
                    cfg_refresh.update(cx, |cfg, cx| {
                        cfg.refresh_settings_from_service(cx);
                    });
                })),
                on_pin_image_entry: Some(Rc::new(move |entry_id: EntryId, cx| {
                    if let Ok(Some(img)) = svc_pin.read_entry_image_bytes(&entry_id)
                        && let Ok(buf) = PixelBuffer::from_encoded_bytes(&img.bytes)
                    {
                        cap_pin.update(cx, |c, cx| {
                            c.pin_image(buf, None, Some((entry_id, img.content_version)), cx);
                        });
                    }
                })),
                on_reannotate_image_entry: Some(Rc::new(move |entry_id: EntryId, cx| {
                    if let Ok(Some(img)) = svc_edit.read_entry_image_bytes(&entry_id)
                        && let Ok(buf) = PixelBuffer::from_encoded_bytes(&img.bytes)
                    {
                        cap_edit.update(cx, |c, cx| {
                            c.open_editor_for_image(buf, Some((entry_id, img.content_version)), cx);
                        });
                    }
                })),
                on_run_ocr_entry: Some(Rc::new(move |entry_id: EntryId, cx| {
                    if let Ok(Some(img)) = svc_ocr_run.read_entry_image_bytes(&entry_id)
                        && let Ok(buf) = PixelBuffer::from_encoded_bytes(&img.bytes)
                    {
                        cap_ocr.update(cx, |c, cx| {
                            c.run_ocr_async(
                                buf,
                                Some((entry_id, img.content_version)),
                                false,
                                |_, _| {},
                                cx,
                            );
                        });
                    }
                })),
                on_open_ocr_window_entry: Some(Rc::new(
                    move |entry_id: EntryId, cached_text: String, current_window, cx| {
                        let Ok(Some(img)) = svc_ocr_win.read_entry_image_bytes(&entry_id) else {
                            return;
                        };
                        let Ok(buf) = PixelBuffer::from_encoded_bytes(&img.bytes) else {
                            return;
                        };
                        let source_ref = Some((entry_id, img.content_version));
                        let was_open = ws_close_for_ocr_win.update(cx, |ws, cx| {
                            let open = ws.panel_window.is_some() || ws.preview_window.is_some();
                            if open || current_window.is_some() {
                                close_panel_and_preview_from(ws, current_window, false, cx);
                            }
                            open
                        });
                        if was_open {
                            let cap_weak = cap_ocr_win.downgrade();
                            cx.spawn(async move |cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(40))
                                    .await;
                                let _ = cap_weak.update(cx, |c, cx| {
                                    c.open_ocr_window_with_cached_text(
                                        buf,
                                        source_ref,
                                        cached_text,
                                        cx,
                                    );
                                });
                            })
                            .detach();
                        } else {
                            cap_ocr_win.update(cx, |c, cx| {
                                c.open_ocr_window_with_cached_text(
                                    buf,
                                    source_ref,
                                    cached_text,
                                    cx,
                                );
                            });
                        }
                    },
                )),
                on_start_screenshot: Some(Rc::new(move |current_window, cx| {
                    launch_capture_after_closing_panel(
                        &ws_close_for_shot,
                        &cap_shot,
                        current_window,
                        CaptureCoordinator::start_screenshot,
                        cx,
                    );
                })),
                on_entry_flag_changed: sync_flag.map(|ss| {
                    let svc = svc_flag.clone();
                    Rc::new(
                        move |entry_id: EntryId, field, value: bool, _cx: &mut App| {
                            let settings = svc.settings();
                            if settings.sync.lan_enabled && !settings.translation.offline_only {
                                let ss_t = ss.clone();
                                std::thread::spawn(move || {
                                    ss_t.on_local_flag_changed(&entry_id, field, value, &settings);
                                });
                            }
                        },
                    ) as crate::clipboard::workspace::EntryFlagHostCallback
                }),
                on_category_upserted: sync_cat.map(|ss| {
                    let svc = svc_cat.clone();
                    Rc::new(move |cat, _cx: &mut App| {
                        let settings = svc.settings();
                        if settings.sync.lan_enabled && !settings.translation.offline_only {
                            let ss_t = ss.clone();
                            std::thread::spawn(move || {
                                ss_t.on_local_category_upserted(&cat, &settings);
                            });
                        }
                    }) as crate::clipboard::workspace::CategoryHostCallback
                }),
                on_entry_category_changed: sync_ecat.map(|ss| {
                    let svc = svc_ecat.clone();
                    Rc::new(
                        move |entry_id: EntryId, cat_id: String, present: bool, _cx: &mut App| {
                            let settings = svc.settings();
                            if settings.sync.lan_enabled && !settings.translation.offline_only {
                                let ss_t = ss.clone();
                                std::thread::spawn(move || {
                                    ss_t.on_local_entry_category_changed(
                                        &entry_id, &cat_id, present, &settings,
                                    );
                                });
                            }
                        },
                    ) as crate::clipboard::workspace::EntryCategoryHostCallback
                }),
                on_delete_entry_global: sync_del.map(|ss| {
                    let svc = svc_del.clone();
                    Rc::new(move |entry_id: EntryId, _cx: &mut App| {
                        let settings = svc.settings();
                        let ss_t = ss.clone();
                        std::thread::spawn(move || {
                            ss_t.on_local_global_delete(&entry_id, &settings);
                        });
                    }) as crate::clipboard::workspace::EntryHostCallback
                }),
                on_send_file_to_peer: sync_send.map(|ss| {
                    let svc = svc_send.clone();
                    let ws_weak = ws_send.downgrade();
                    Rc::new(move |entry_id: EntryId, cx: &mut App| {
                        let settings = svc.settings();
                        let locale = resolve_locale(settings.language);
                        if settings.translation.offline_only {
                            let _ = ws_weak.update(cx, |ws, cx| {
                                ws.show_toast(
                                    t(locale, TextKey::SyncOfflineBanner),
                                    true,
                                    false,
                                    cx,
                                );
                            });
                            return;
                        }
                        if !settings.sync.file_transfer_enabled {
                            let _ = ws_weak.update(cx, |ws, cx| {
                                ws.show_toast(
                                    t(locale, TextKey::SyncToastFileTransferDisabled),
                                    true,
                                    false,
                                    cx,
                                );
                            });
                            return;
                        }
                        let file_path = svc
                            .with_storage(|st| st.get_entry(&entry_id))
                            .ok()
                            .and_then(|r| r.ok())
                            .flatten()
                            .and_then(|e| {
                                e.file_refs()
                                    .and_then(|fs| fs.first().map(|f| PathBuf::from(&f.path)))
                            });
                        let Some(path) = file_path else {
                            return;
                        };
                        let ss_t = ss.clone();
                        let ws_cb = ws_weak.clone();
                        cx.spawn(async move |cx| {
                            let res = cx
                                .background_executor()
                                .spawn(
                                    async move { ss_t.offer_file_to_peer(&path, &settings.sync) },
                                )
                                .await;
                            cx.update(|cx| {
                                let _ = ws_cb.update(cx, |ws, cx| match res {
                                    Ok(_) => ws.show_toast(
                                        t(ws.locale, TextKey::SyncToastFileOffered),
                                        false,
                                        false,
                                        cx,
                                    ),
                                    Err(err) => ws.show_toast(
                                        snipark_i18n::t_args(
                                            ws.locale,
                                            TextKey::SyncToastFailed,
                                            &[("error", &err.to_string())],
                                        ),
                                        true,
                                        false,
                                        cx,
                                    ),
                                });
                            });
                        })
                        .detach();
                    }) as crate::clipboard::workspace::EntryHostCallback
                }),
                on_download_pending_attachment: sync_dl.map(|ss| {
                    let svc = svc_dl.clone();
                    let ws_weak = ws_dl.downgrade();
                    Rc::new(move |att_id: String, cx: &mut App| {
                        let settings = svc.settings();
                        let ss_t = ss.clone();
                        let ws_cb = ws_weak.clone();
                        cx.spawn(async move |cx| {
                            let res = cx
                                .background_executor()
                                .spawn(async move {
                                    ss_t.download_pending_attachment(&att_id, &settings.sync)
                                })
                                .await;
                            cx.update(|cx| {
                                let _ = ws_cb.update(cx, |ws, cx| match res {
                                    Ok(()) => {
                                        ws.reload_data(true);
                                        ws.show_toast(
                                            t(ws.locale, TextKey::SyncToastImageDownloaded),
                                            false,
                                            false,
                                            cx,
                                        );
                                        schedule_preview_bubble_sync(cx.entity(), cx);
                                    }
                                    Err(err) => ws.show_toast(
                                        snipark_i18n::t_args(
                                            ws.locale,
                                            TextKey::SyncToastFailed,
                                            &[("error", &err.to_string())],
                                        ),
                                        true,
                                        false,
                                        cx,
                                    ),
                                });
                            });
                        })
                        .detach();
                    }) as crate::clipboard::workspace::StringHostCallback
                }),
            }
        };

        let tray = NativeTrayController::new_with_wake(
            initial_locale,
            initial_status,
            event_wake.notifier(),
        );
        let hotkeys = Rc::new(RefCell::new(NativeHotkeyController::new_with_wake(
            event_wake.notifier(),
        )));

        // Best-effort startup registration: a single OS-occupied chord NEVER rolls back or wipes
        // out all other global hotkeys (e.g. TogglePanel / StartScreenshot / PinClipboard).
        let startup_hotkey_err = {
            let mut hk = hotkeys.borrow_mut();
            let mut msgs: Vec<String> = Vec::new();
            if let Some(init_err) = hk.init_error() {
                tracing::warn!("global hotkey manager init failed: {init_err}");
                msgs.push(init_err.to_string());
            } else {
                for err in hk.apply_profile_startup(&initial_bindings) {
                    msgs.push(format_hotkey_apply_error(
                        initial_locale,
                        &initial_bindings,
                        &err,
                    ));
                }
            }
            (!msgs.is_empty()).then(|| msgs.join(" · "))
        };

        let local_device_id = sync_store.as_ref().map(|ss| ss.snapshot().device_id);

        config_store.update(cx, |cfg, _| {
            cfg.hotkeys = Some(hotkeys.clone());
            cfg.last_hotkey_error = startup_hotkey_err.clone();
            cfg.sync_store = sync_store.clone();
            cfg.callbacks = config_callbacks;
        });

        workspace.update(cx, |ws, cx| {
            ws.local_device_id = local_device_id;
            ws.host_callbacks = clipboard_callbacks;
            if let Some(msg) = startup_hotkey_err {
                ws.show_toast(msg, true, false, cx);
            }
        });

        if open_panel_on_start {
            open_or_toggle_panel(workspace.clone(), None, cx);
        } else {
            schedule_idle_memory_trim(workspace.clone(), cx);
        }

        // Idle-zero event pump (0 Hz when asleep, 16ms when any window is open)
        let cfg_poll = config_store.clone();
        let ws_poll = workspace.clone();
        let cap_poll = capture.clone();
        let ocr_mgr_poll = ocr_model_manager.clone();
        let sync_poll = sync_store.clone();
        let stop_poll = stop_flag.clone();
        let mut pause_timer = PauseExpiryTimer::new();
        pause_timer.sync(
            initial_full_settings.privacy.paused_until,
            &tray_dirty,
            &event_wake,
            &stop_flag,
            cx,
        );
        cx.spawn(async move |cx| {
            let mut tray = tray;
            let mut last_tray_locale = initial_locale;
            let mut last_tray_status = initial_status;
            let mut outside_fg_ticks: u8 = 0;
            let mut was_mouse_down = false;

            while !stop_poll.load(Ordering::Relaxed) {
                let win_open = any_window_open.load(Ordering::Acquire);
                if win_open {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                } else {
                    event_wake.notified().await;
                }

                if stop_poll.load(Ordering::Relaxed) {
                    break;
                }

                let mut snapshots = Vec::new();
                let mut had_read_err = false;
                while let Ok(evt) = listener_rx.try_recv() {
                    match evt {
                        ListenerEvent::Snapshot(snap) => snapshots.push(snap),
                        ListenerEvent::ReadFailed => had_read_err = true,
                    }
                }

                let hotkey_actions = hotkeys.borrow().poll_pressed();
                let tray_actions = tray.poll_actions();
                let refresh_tray_flag = tray_dirty.swap(false, Ordering::AcqRel);
                let active_window_now = any_window_open.load(Ordering::Acquire);

                let remote_sync_dirty = sync_poll.as_ref().is_some_and(|ss| ss.take_remote_dirty());

                let has_events = !snapshots.is_empty()
                    || had_read_err
                    || remote_sync_dirty
                    || !hotkey_actions.is_empty()
                    || !tray_actions.is_empty()
                    || refresh_tray_flag;

                if !has_events && !active_window_now {
                    continue;
                }

                cx.update(|cx| {
                    let mut ingested_while_hidden = false;
                    if has_events {
                        if remote_sync_dirty {
                            refresh_panel_if_open(&ws_poll, cx);
                        }
                        let mut had_successful_ingest = false;
                        for snap in snapshots {
                            match service.ingest(snap) {
                                Ok(IngestOutcome::Created(entry_id)) => {
                                    had_successful_ingest = true;
                                    if let Some(ss) = sync_poll.clone() {
                                        let eid_sync = entry_id.clone();
                                        let s_sync = service.settings();
                                        if s_sync.sync.is_any_channel_enabled()
                                            && !s_sync.translation.offline_only
                                        {
                                            std::thread::spawn(move || {
                                                ss.on_local_entry_captured(&eid_sync, &s_sync);
                                            });
                                        }
                                    }
                                    let img_opt = {
                                        let s = service.settings();
                                        let engine = s.capture.ocr_engine;
                                        let engine_ready = !engine.is_downloadable()
                                            || matches!(
                                                ocr_mgr_poll.status(engine),
                                                OcrModelInstallState::Installed { .. }
                                            );
                                        if s.capture.auto_ocr_background && engine_ready {
                                            service
                                                .read_entry_image_bytes(&entry_id)
                                                .ok()
                                                .flatten()
                                                .and_then(|img| {
                                                    PixelBuffer::from_encoded_bytes(&img.bytes)
                                                        .ok()
                                                        .map(|pb| (pb, img.content_version))
                                                })
                                        } else {
                                            None
                                        }
                                    };
                                    if let Some((pb, ver)) = img_opt {
                                        cap_poll.update(cx, |c, cx| {
                                            c.run_ocr_async(
                                                pb,
                                                Some((entry_id, ver)),
                                                true,
                                                |_, _| {},
                                                cx,
                                            );
                                        });
                                    }
                                    if ws_poll.read(cx).has_any_window_open() {
                                        refresh_panel_if_open(&ws_poll, cx);
                                    } else {
                                        ingested_while_hidden = true;
                                    }
                                }
                                Ok(IngestOutcome::Deduplicated(_)) => {
                                    had_successful_ingest = true;
                                    if ws_poll.read(cx).has_any_window_open() {
                                        refresh_panel_if_open(&ws_poll, cx);
                                    } else {
                                        ingested_while_hidden = true;
                                    }
                                }
                                Ok(IngestOutcome::SkippedSizeExceeded { .. }) => {
                                    had_successful_ingest = true;
                                    ws_poll.update(cx, |ws, cx| {
                                        let msg = t(ws.locale, TextKey::ToastSizeFuseSkipped);
                                        ws.show_toast(msg, false, false, cx);
                                        if !ws.has_any_window_open() {
                                            ingested_while_hidden = true;
                                        }
                                    });
                                }
                                Ok(_) => {
                                    had_successful_ingest = true;
                                }
                                Err(err) => {
                                    tracing::warn!("clipboard ingest error: {err}");
                                }
                            }
                        }

                        if had_successful_ingest && !had_read_err {
                            ws_poll.update(cx, |ws, _| {
                                if ws.last_read_error {
                                    ws.last_read_error = false;
                                }
                            });
                        }

                        if ingested_while_hidden && !any_window_open.load(Ordering::Acquire) {
                            ws_poll.read(cx).service.release_idle_memory();
                            schedule_idle_memory_trim(ws_poll.clone(), cx);
                        }

                        if had_read_err {
                            service.record_read_failure();
                            ws_poll.update(cx, |ws, _| {
                                ws.last_read_error = true;
                            });
                        }

                        for action in hotkey_actions {
                            match action {
                                GlobalHotkeyAction::TogglePanel => {
                                    open_or_toggle_panel(ws_poll.clone(), None, cx);
                                }
                                GlobalHotkeyAction::StartScreenshot => {
                                    launch_capture_after_closing_panel(
                                        &ws_poll,
                                        &cap_poll,
                                        None,
                                        CaptureCoordinator::start_screenshot,
                                        cx,
                                    );
                                }
                                GlobalHotkeyAction::StartRecording => {
                                    launch_capture_after_closing_panel(
                                        &ws_poll,
                                        &cap_poll,
                                        None,
                                        CaptureCoordinator::start_recording,
                                        cx,
                                    );
                                }
                                GlobalHotkeyAction::PinClipboard => {
                                    cap_poll.update(cx, |c, cx| {
                                        c.handle_pin_hotkey(cx);
                                    });
                                }
                                GlobalHotkeyAction::OpenCategory(cid) => {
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
                                TrayAction::StartScreenshot => {
                                    launch_capture_after_closing_panel(
                                        &ws_poll,
                                        &cap_poll,
                                        None,
                                        CaptureCoordinator::start_screenshot,
                                        cx,
                                    );
                                }
                                TrayAction::StartRecording => {
                                    launch_capture_after_closing_panel(
                                        &ws_poll,
                                        &cap_poll,
                                        None,
                                        CaptureCoordinator::start_recording,
                                        cx,
                                    );
                                }
                                TrayAction::PinClipboard => {
                                    cap_poll.update(cx, |c, cx| {
                                        c.pin_from_os_clipboard(cx);
                                    });
                                }
                                TrayAction::RestoreClickThroughPins => {
                                    cap_poll.update(cx, |c, cx| {
                                        c.restore_click_through_all(cx);
                                    });
                                }
                                TrayAction::CloseAllPins => {
                                    cap_poll.update(cx, |c, cx| {
                                        c.close_all_pins(cx);
                                    });
                                }
                                TrayAction::Pause5m => {
                                    let _ = service.pause_capture(Some(5));
                                    sync_after_pause_change(&cfg_poll, cx);
                                }
                                TrayAction::Pause15m => {
                                    let _ = service.pause_capture(Some(15));
                                    sync_after_pause_change(&cfg_poll, cx);
                                }
                                TrayAction::Pause60m => {
                                    let _ = service.pause_capture(Some(60));
                                    sync_after_pause_change(&cfg_poll, cx);
                                }
                                TrayAction::PauseManual => {
                                    let _ = service.pause_capture(None);
                                    sync_after_pause_change(&cfg_poll, cx);
                                }
                                TrayAction::Resume => {
                                    let _ = service.resume_capture();
                                    sync_after_pause_change(&cfg_poll, cx);
                                }
                                TrayAction::OpenSettings => {
                                    open_settings_window(cfg_poll.clone(), None, cx);
                                }
                                TrayAction::Quit => {
                                    pause_timer.cancel();
                                    cap_poll.update(cx, |c, cx| {
                                        c.cancel_recording(cx);
                                        c.close_all_overlays(cx);
                                        c.close_all_pins(cx);
                                        c.close_ocr_window(cx);
                                        c.close_record_result_window(cx);
                                    });
                                    if let Some(ref ss) = sync_poll {
                                        ss.shutdown();
                                    }
                                    stop_poll.store(true, Ordering::Relaxed);
                                    event_wake.notify();
                                    service.shutdown_checkpoint();
                                    cx.quit();
                                    return;
                                }
                            }
                        }
                    }

                    let tray_flag = refresh_tray_flag || tray_dirty.swap(false, Ordering::AcqRel);
                    let (locale, paused, paused_until) = {
                        let cfg = cfg_poll.read(cx);
                        (
                            cfg.locale,
                            cfg.is_paused(),
                            cfg.settings.privacy.paused_until,
                        )
                    };
                    pause_timer.sync(paused_until, &tray_dirty, &event_wake, &stop_poll, cx);
                    let read_err = ws_poll.read(cx).last_read_error;
                    let status = if paused {
                        TrayStatus::Paused
                    } else if read_err {
                        TrayStatus::Error
                    } else {
                        TrayStatus::Recording
                    };
                    if tray_flag || status != last_tray_status || locale != last_tray_locale {
                        tray.update(locale, status);
                        last_tray_status = status;
                        last_tray_locale = locale;
                    }

                    if !any_window_open.load(Ordering::Acquire) {
                        outside_fg_ticks = 0;
                        was_mouse_down = false;
                        return;
                    }

                    ws_poll.update(cx, |ws, cx| {
                        if ws.expire_toast_if_needed() {
                            cx.notify();
                        }
                    });

                    let (watch_tokens, can_auto_dismiss) = {
                        let ws = ws_poll.read(cx);
                        let past_settle = ws
                            .last_open_instant
                            .is_some_and(|t| t.elapsed() >= Duration::from_millis(160));
                        let eligible = ws.panel_window.is_some()
                            && !ws.opening_panel
                            && !ws.panel_dragging
                            && !ws.settings.pinned_window
                            && past_settle;
                        if eligible {
                            (ws.floating_window_tokens(), true)
                        } else {
                            (Vec::new(), false)
                        }
                    };

                    if can_auto_dismiss && !watch_tokens.is_empty() {
                        let (btn_down, cursor_outside) =
                            sample_floating_pointer_click(&watch_tokens, GLASS_SHADOW_PAD);
                        let fresh_outside_click = btn_down && !was_mouse_down && cursor_outside;
                        was_mouse_down = btn_down;

                        if fresh_outside_click {
                            outside_fg_ticks = 0;
                            let trim_gen = ws_poll.update(cx, |ws, cx| {
                                close_panel_and_preview(ws, false, cx);
                                ws.bump_idle_trim_generation()
                            });
                            spawn_idle_memory_trim(ws_poll.clone(), trim_gen, cx);
                        } else if !is_any_floating_window_foreground(&watch_tokens) {
                            outside_fg_ticks = outside_fg_ticks.saturating_add(1);
                            if outside_fg_ticks >= 2 {
                                outside_fg_ticks = 0;
                                let trim_gen = ws_poll.update(cx, |ws, cx| {
                                    close_panel_and_preview(ws, false, cx);
                                    ws.bump_idle_trim_generation()
                                });
                                spawn_idle_memory_trim(ws_poll.clone(), trim_gen, cx);
                            }
                        } else {
                            outside_fg_ticks = 0;
                        }
                    } else {
                        outside_fg_ticks = 0;
                        was_mouse_down = false;
                    }
                });
            }
        })
        .detach();
    }
}

struct PauseExpiryTimer {
    scheduled_until: Option<chrono::DateTime<chrono::Utc>>,
    _task: Option<Task<()>>,
}

impl PauseExpiryTimer {
    fn new() -> Self {
        Self {
            scheduled_until: None,
            _task: None,
        }
    }

    fn cancel(&mut self) {
        self.scheduled_until = None;
        self._task = None;
    }

    fn sync(
        &mut self,
        paused_until: Option<chrono::DateTime<chrono::Utc>>,
        tray_dirty: &Arc<AtomicBool>,
        event_wake: &EventWake,
        stop_flag: &Arc<AtomicBool>,
        cx: &mut App,
    ) {
        if paused_until == self.scheduled_until {
            return;
        }
        self.scheduled_until = paused_until;
        self._task = None;
        let Some(until) = paused_until else {
            return;
        };
        let now = chrono::Utc::now();
        if until <= now {
            return;
        }
        let Ok(delay) = (until - now).to_std() else {
            return;
        };
        let wake = event_wake.clone();
        let dirty = tray_dirty.clone();
        let stop = stop_flag.clone();
        self._task = Some(cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(delay + Duration::from_millis(150))
                .await;
            if !stop.load(Ordering::Relaxed) {
                dirty.store(true, Ordering::Release);
                wake.notify();
            }
        }));
    }
}

fn launch_capture_after_closing_panel(
    workspace: &Entity<WorkspaceModel>,
    capture: &Entity<CaptureCoordinator>,
    current_window: Option<&mut Window>,
    launch: fn(&mut CaptureCoordinator, &mut Context<CaptureCoordinator>),
    cx: &mut App,
) {
    let was_open = workspace.update(cx, |ws, cx| {
        let open = ws.panel_window.is_some() || ws.preview_window.is_some();
        if open || current_window.is_some() {
            close_panel_and_preview_from(ws, current_window, false, cx);
        }
        open
    });
    if was_open {
        let cap_weak = capture.downgrade();
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(45))
                .await;
            let _ = cap_weak.update(cx, launch);
        })
        .detach();
    } else {
        capture.update(cx, launch);
    }
}

fn sync_after_pause_change(config_store: &Entity<AppConfigStore>, cx: &mut App) {
    config_store.update(cx, |cfg, cx| {
        cfg.refresh_settings_from_service(cx);
    });
}

fn refresh_panel_if_open(workspace: &Entity<WorkspaceModel>, cx: &mut App) {
    workspace.update(cx, |ws, cx| {
        ws.last_read_error = false;
        if ws.panel_window.is_some() {
            ws.reload_data(true);
            cx.notify();
            schedule_preview_bubble_sync(cx.entity(), cx);
        }
    });
}
