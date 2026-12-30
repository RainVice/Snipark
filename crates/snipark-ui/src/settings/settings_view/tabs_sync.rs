use std::rc::Rc;

use gpui::{AnyElement, Context, div, prelude::*, px};
use snipark_domain::{RemoteSyncMode, ResolvedLocale, SyncSettings};
use snipark_i18n::{TextKey, t, t_args};
use snipark_storage::{PeerStatus, SYNC_WEBDAV_PASSWORD_ACCOUNT};

use crate::shared::icons::{Icon, icon};
use crate::shared::theme::RADIUS_CHIP;
use crate::shared::ui_kit::{
    BannerTone, SolidButtonTone, solid_button, status_banner, subtle_button,
};

use super::SettingsWindowView;
use super::controls::{
    SegmentChoice, SettingsVisualStyle, card_control_row, form_field_row, section_label,
    segmented_control, setting_card, stat_card_row, toggle_card_row,
};

impl SettingsWindowView {
    fn apply_sync_settings(&mut self, next_sync: SyncSettings, cx: &mut Context<Self>) {
        let cfg = self.config.clone();
        let next = next_sync.clamped();
        let mut settings = cfg.read(cx).settings.clone();
        settings.sync = next;
        let locale = cfg.read(cx).locale;
        cfg.update(cx, |c, cx| c.apply_settings(settings.clone(), false, cx));
        self.set_status_banner(
            t(locale, TextKey::SyncToastSaved).to_string(),
            BannerTone::Success,
            cx,
        );
        cx.notify();
    }

    fn save_sync_forms(&mut self, cx: &mut Context<Self>) {
        let dev_name = self.sync_device_name_input.read(cx).text().to_string();
        let wd_url = self.sync_webdav_url_input.read(cx).text().to_string();
        let wd_user = self.sync_webdav_user_input.read(cx).text().to_string();
        let wd_folder = self.sync_webdav_folder_input.read(cx).text().to_string();
        let wd_pass = self.sync_webdav_pass_input.read(cx).text().to_string();
        let srv_url = self.sync_server_url_input.read(cx).text().to_string();
        let ft_dir = self
            .sync_ft_save_dir_input
            .read(cx)
            .text()
            .trim()
            .to_string();

        if !wd_pass.is_empty() {
            let secrets = self.config.read(cx).service.secret_store();
            let _ = secrets.set_secret(SYNC_WEBDAV_PASSWORD_ACCOUNT, &wd_pass);
            self.sync_webdav_pass_input.update(cx, |i, cx| {
                i.set_text(String::new(), cx);
            });
        }

        let mut next = self.config.read(cx).settings.sync.clone();
        next.device_display_name = dev_name;
        next.webdav_url = wd_url;
        next.webdav_username = wd_user;
        next.webdav_folder = wd_folder;
        next.server_url = srv_url;
        next.file_transfer_save_dir = (!ft_dir.is_empty()).then_some(ft_dir);
        self.apply_sync_settings(next, cx);
    }

    pub(super) fn render_sync(
        &mut self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let settings = self.config.read(cx).settings.clone();
        let sync_cfg = settings.sync.clone();
        let offline = settings.translation.offline_only;
        let sync_store = self.config.read(cx).sync_store.clone();
        let snap = sync_store
            .as_ref()
            .map(|s| s.snapshot())
            .unwrap_or_default();
        let view = cx.entity();

        let mut col = div().flex().flex_col().gap(px(14.0)).w_full().min_w_0();

        if offline {
            col = col.child(status_banner(
                BannerTone::Info,
                t(locale, TextKey::SyncOfflineBanner),
                theme,
                None,
            ));
        }

        if let Some(err) = &snap.last_error {
            col = col.child(status_banner(
                BannerTone::Error,
                t_args(locale, TextKey::SyncToastFailed, &[("error", err)]),
                theme,
                None,
            ));
        }

        // ---- Card 1: Device Identity & Recovery Key ----
        let rec_hint = if let Some(key) = &self.sync_revealed_recovery_key {
            t_args(locale, TextKey::SyncRecoveryKeyShown, &[("key", key)])
        } else {
            t(locale, TextKey::SyncRecoveryHint).to_string()
        };

        let mut rec_actions = div().flex().items_center().gap(px(8.0)).flex_wrap();
        {
            let ve = view.clone();
            let ss = sync_store.clone();
            rec_actions = rec_actions.child(subtle_button(
                "sync-rec-gen",
                t(locale, TextKey::SyncRecoveryGenerateBtn),
                ss.is_some(),
                None,
                None,
                theme,
                move |_, cx| {
                    let Some(store) = ss.clone() else { return };
                    ve.update(cx, |this, cx| {
                        let loc = this.config.read(cx).locale;
                        match store.ensure_recovery_key() {
                            Ok(key) => {
                                this.sync_revealed_recovery_key = Some(key);
                            }
                            Err(err) => {
                                this.set_status_banner(
                                    t_args(
                                        loc,
                                        TextKey::SyncToastFailed,
                                        &[("error", &err.to_string())],
                                    ),
                                    BannerTone::Error,
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                },
            ));
        }
        if let Some(key) = self.sync_revealed_recovery_key.clone() {
            let ve = view.clone();
            rec_actions = rec_actions.child(subtle_button(
                "sync-rec-copy",
                t(locale, TextKey::SyncRecoveryCopyBtn),
                true,
                Some(Icon::Copy),
                None,
                theme,
                move |_, cx| {
                    ve.update(cx, |this, cx| {
                        let _ = this
                            .config
                            .read(cx)
                            .service
                            .copy_or_paste_text(&key, false, None);
                        cx.notify();
                    });
                },
            ));
        }
        {
            let ve = view.clone();
            let ss = sync_store.clone();
            rec_actions = rec_actions.child(subtle_button(
                "sync-rec-export",
                t(locale, TextKey::SyncRecoveryExportBtn),
                ss.is_some(),
                Some(Icon::Shield),
                None,
                theme,
                move |_, cx| {
                    let Some(store) = ss.clone() else { return };
                    ve.update(cx, |this, cx| {
                        let loc = this.config.read(cx).locale;
                        match store.export_recovery_backup() {
                            Ok(bundle) => {
                                let _ = this
                                    .config
                                    .read(cx)
                                    .service
                                    .copy_or_paste_text(&bundle, false, None);
                                this.set_status_banner(
                                    t(loc, TextKey::SyncToastRecoveryExported).to_string(),
                                    BannerTone::Success,
                                    cx,
                                );
                            }
                            Err(err) => {
                                this.set_status_banner(
                                    t_args(
                                        loc,
                                        TextKey::SyncToastFailed,
                                        &[("error", &err.to_string())],
                                    ),
                                    BannerTone::Error,
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                },
            ));
        }

        col = col.child(section_label(
            theme,
            t(locale, TextKey::SyncLocalIdentityTitle),
        ));
        col = col.child(setting_card(
            style,
            vec![
                form_field_row(
                    theme,
                    t(locale, TextKey::SyncDeviceNameLabel),
                    self.sync_device_name_input.clone(),
                    None,
                    None,
                    None,
                ),
                stat_card_row(
                    theme,
                    t(locale, TextKey::SyncDeviceFingerprintLabel),
                    snap.fingerprint.clone(),
                ),
                stat_card_row(
                    theme,
                    t(locale, TextKey::SyncKeyEpochLabel),
                    snap.active_epoch.to_string(),
                ),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .w_full()
                    .min_w_0()
                    .px(px(16.0))
                    .py(px(11.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .flex_wrap()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .child(t(locale, TextKey::SyncRecoveryTitle)),
                            )
                            .child(rec_actions),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_secondary)
                            .child(rec_hint),
                    )
                    .child({
                        let ve = view.clone();
                        let ss = sync_store.clone();
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .w_full()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_secondary)
                                    .child(t(locale, TextKey::SyncRecoveryImportTitle)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .w_full()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(self.sync_rec_import_key_input.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(self.sync_rec_import_bundle_input.clone()),
                                    )
                                    .child(subtle_button(
                                        "sync-rec-import",
                                        t(locale, TextKey::SyncRecoveryImportBtn),
                                        ss.is_some(),
                                        None,
                                        None,
                                        theme,
                                        move |_, cx| {
                                            let Some(store) = ss.clone() else { return };
                                            ve.update(cx, |this, cx| {
                                                let loc = this.config.read(cx).locale;
                                                let key = this
                                                    .sync_rec_import_key_input
                                                    .read(cx)
                                                    .text()
                                                    .to_string();
                                                let bundle = this
                                                    .sync_rec_import_bundle_input
                                                    .read(cx)
                                                    .text()
                                                    .to_string();
                                                match store.import_recovery_backup(&key, &bundle) {
                                                    Ok(count) => {
                                                        this.sync_rec_import_key_input
                                                            .update(cx, |i, cx| {
                                                                i.set_text(String::new(), cx)
                                                            });
                                                        this.sync_rec_import_bundle_input
                                                            .update(cx, |i, cx| {
                                                                i.set_text(String::new(), cx)
                                                            });
                                                        this.set_status_banner(
                                                            t_args(
                                                                loc,
                                                                TextKey::SyncToastRecoveryImported,
                                                                &[("count", &count.to_string())],
                                                            ),
                                                            BannerTone::Success,
                                                            cx,
                                                        );
                                                    }
                                                    Err(err) => {
                                                        this.set_status_banner(
                                                            t_args(
                                                                loc,
                                                                TextKey::SyncToastFailed,
                                                                &[("error", &err.to_string())],
                                                            ),
                                                            BannerTone::Error,
                                                            cx,
                                                        );
                                                    }
                                                }
                                                cx.notify();
                                            });
                                        },
                                    )),
                            )
                    })
                    .into_any_element(),
            ],
        ));

        // ---- Card 2: LAN Sync (M5) ----
        let lan_status_text = if snap.lan_running {
            t_args(
                locale,
                TextKey::SyncLanStatusRunning,
                &[("port", &snap.lan_bound_port.unwrap_or(0).to_string())],
            )
        } else {
            t(locale, TextKey::SyncLanStatusStopped).to_string()
        };

        let mut lan_rows: Vec<AnyElement> = vec![
            toggle_card_row(
                "tog-sync-lan",
                t(locale, TextKey::SyncLanEnable),
                Some(t(locale, TextKey::SyncLanEnableHint)),
                sync_cfg.lan_enabled && !offline,
                style,
                {
                    let ve = view.clone();
                    move |cx| {
                        ve.update(cx, |this, cx| {
                            let mut next = this.config.read(cx).settings.sync.clone();
                            next.lan_enabled = !next.lan_enabled;
                            next.lan_history_choice_made = true;
                            this.apply_sync_settings(next, cx);
                        });
                    }
                },
                cx,
            ),
            stat_card_row(theme, t(locale, TextKey::SyncLanEnable), lan_status_text),
            card_control_row(
                theme,
                t(locale, TextKey::SyncLanHistoryChoiceLabel),
                segmented_control(
                    "seg-sync-lan-hist",
                    style,
                    vec![
                        SegmentChoice {
                            id: "lan-hist-now".into(),
                            label: t(locale, TextKey::SyncLanHistoryFromNow).to_string(),
                            active: !sync_cfg.lan_include_existing,
                            on_select: {
                                let ve = view.clone();
                                Rc::new(move |cx| {
                                    ve.update(cx, |this, cx| {
                                        let mut next = this.config.read(cx).settings.sync.clone();
                                        next.lan_include_existing = false;
                                        this.apply_sync_settings(next, cx);
                                    });
                                })
                            },
                        },
                        SegmentChoice {
                            id: "lan-hist-all".into(),
                            label: t(locale, TextKey::SyncLanHistoryIncludeExisting).to_string(),
                            active: sync_cfg.lan_include_existing,
                            on_select: {
                                let ve = view.clone();
                                Rc::new(move |cx| {
                                    ve.update(cx, |this, cx| {
                                        let mut next = this.config.read(cx).settings.sync.clone();
                                        next.lan_include_existing = true;
                                        this.apply_sync_settings(next, cx);
                                    });
                                })
                            },
                        },
                    ],
                    cx,
                ),
            ),
        ];

        // Pairing controls
        let mut pair_btn_row = div().flex().items_center().gap(px(8.0)).flex_wrap();
        {
            let ve = view.clone();
            let ss = sync_store.clone();
            pair_btn_row = pair_btn_row.child(solid_button(
                "sync-pair-gen",
                t(locale, TextKey::SyncLanPairGenerateBtn),
                SolidButtonTone::Primary,
                ss.is_some() && !offline,
                None,
                theme,
                move |_, cx| {
                    let Some(store) = ss.clone() else { return };
                    ve.update(cx, |this, cx| {
                        let loc = this.config.read(cx).locale;
                        if let Err(err) = store.generate_pairing_session() {
                            this.set_status_banner(
                                t_args(
                                    loc,
                                    TextKey::SyncToastFailed,
                                    &[("error", &err.to_string())],
                                ),
                                BannerTone::Error,
                                cx,
                            );
                        }
                        cx.notify();
                    });
                },
            ));
        }
        if let (Some(code), Some(uri)) = (&snap.pairing_code, &snap.pairing_uri) {
            pair_btn_row = pair_btn_row.child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(RADIUS_CHIP))
                    .bg(theme.accent_soft)
                    .text_size(px(12.0))
                    .text_color(theme.accent)
                    .child(t_args(
                        locale,
                        TextKey::SyncLanPairCodeHint,
                        &[
                            ("code", code),
                            ("secs", &snap.pairing_remaining_secs.to_string()),
                        ],
                    )),
            );
            let uri_copy = uri.clone();
            let ve = view.clone();
            pair_btn_row = pair_btn_row.child(subtle_button(
                "sync-pair-copy-uri",
                "URI",
                true,
                Some(Icon::Copy),
                None,
                theme,
                move |_, cx| {
                    ve.update(cx, |this, cx| {
                        let _ = this
                            .config
                            .read(cx)
                            .service
                            .copy_or_paste_text(&uri_copy, false, None);
                        cx.notify();
                    });
                },
            ));
        }

        let ve_join = view.clone();
        let ss_join = sync_store.clone();
        let pair_bar = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .w_full()
            .min_w_0()
            .px(px(16.0))
            .py(px(11.0))
            .child(pair_btn_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .min_w_0()
                    .child(div().flex_1().min_w_0().child(self.sync_pair_input.clone()))
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_none()
                            .child(self.sync_pair_code_input.clone()),
                    )
                    .child(subtle_button(
                        "sync-pair-join",
                        t(locale, TextKey::SyncLanPairJoinBtn),
                        ss_join.is_some() && !offline,
                        None,
                        None,
                        theme,
                        move |_, cx| {
                            let Some(store) = ss_join.clone() else {
                                return;
                            };
                            ve_join.update(cx, |this, cx| {
                                let loc = this.config.read(cx).locale;
                                let raw = this.sync_pair_input.read(cx).text().to_string();
                                let code = this.sync_pair_code_input.read(cx).text().to_string();
                                match store.pair_with_input(&raw, &code) {
                                    Ok(peer) => {
                                        this.sync_pair_input.update(cx, |i, cx| {
                                            i.set_text(String::new(), cx);
                                        });
                                        this.sync_pair_code_input.update(cx, |i, cx| {
                                            i.set_text(String::new(), cx);
                                        });
                                        this.set_status_banner(
                                            t_args(
                                                loc,
                                                TextKey::SyncToastPaired,
                                                &[("name", &peer.display_name)],
                                            ),
                                            BannerTone::Success,
                                            cx,
                                        );
                                    }
                                    Err(err) => {
                                        this.set_status_banner(
                                            t_args(
                                                loc,
                                                TextKey::SyncToastFailed,
                                                &[("error", &err.to_string())],
                                            ),
                                            BannerTone::Error,
                                            cx,
                                        );
                                    }
                                }
                                cx.notify();
                            });
                        },
                    )),
            );
        lan_rows.push(pair_bar.into_any_element());

        // Paired peers list
        if snap.paired_peers.is_empty() {
            lan_rows.push(
                div()
                    .px(px(16.0))
                    .py(px(11.0))
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(t(locale, TextKey::SyncLanPeersEmpty))
                    .into_any_element(),
            );
        } else {
            for peer in &snap.paired_peers {
                let dev_id = peer.device_id.clone();
                let is_paused = peer.status == PeerStatus::Paused;
                let is_revoked = peer.status == PeerStatus::Revoked;
                let rtp_allowed = peer.real_time_paste;

                let mut top = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .flex_wrap()
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .child(peer.display_name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .child(format!(
                                        "{} · {}",
                                        peer.fingerprint,
                                        peer.status.as_str()
                                    )),
                            ),
                    );
                if !is_revoked {
                    let mut btns = div().flex().items_center().gap(px(6.0)).flex_wrap();
                    {
                        let id_c = dev_id.clone();
                        let cur_name = peer.display_name.clone();
                        let ve = view.clone();
                        btns = btns.child(subtle_button(
                            format!("peer-rename-{dev_id}"),
                            t(locale, TextKey::SyncPeerRenameBtn),
                            true,
                            None,
                            None,
                            theme,
                            move |_, cx| {
                                ve.update(cx, |this, cx| {
                                    if this.sync_renaming_peer_id.as_deref() == Some(id_c.as_str())
                                    {
                                        this.sync_renaming_peer_id = None;
                                    } else {
                                        this.sync_renaming_peer_id = Some(id_c.clone());
                                        this.sync_peer_rename_input
                                            .update(cx, |i, cx| i.set_text(cur_name.clone(), cx));
                                    }
                                    cx.notify();
                                });
                            },
                        ));
                    }
                    {
                        let ss = sync_store.clone();
                        let id_c = dev_id.clone();
                        let ve = view.clone();
                        btns = btns.child(subtle_button(
                            format!("peer-rtp-{dev_id}"),
                            t(locale, TextKey::SyncPeerRealTimePaste),
                            true,
                            rtp_allowed.then_some(Icon::Check),
                            None,
                            theme,
                            move |_, cx| {
                                if let Some(store) = &ss {
                                    let _ = store.set_peer_real_time_paste(&id_c, !rtp_allowed);
                                }
                                ve.update(cx, |_, cx| cx.notify());
                            },
                        ));
                    }
                    {
                        let ss = sync_store.clone();
                        let id_c = dev_id.clone();
                        let ve = view.clone();
                        btns = btns.child(subtle_button(
                            format!("peer-pause-{dev_id}"),
                            if is_paused {
                                t(locale, TextKey::SyncPeerResume)
                            } else {
                                t(locale, TextKey::SyncPeerPause)
                            },
                            true,
                            None,
                            None,
                            theme,
                            move |_, cx| {
                                if let Some(store) = &ss {
                                    let next = if is_paused {
                                        PeerStatus::Active
                                    } else {
                                        PeerStatus::Paused
                                    };
                                    let _ = store.set_peer_status(&id_c, next);
                                }
                                ve.update(cx, |_, cx| cx.notify());
                            },
                        ));
                    }
                    {
                        let ss = sync_store.clone();
                        let id_c = dev_id.clone();
                        let ve = view.clone();
                        btns = btns.child(subtle_button(
                            format!("peer-revoke-{dev_id}"),
                            t(locale, TextKey::SyncPeerRevoke),
                            true,
                            None,
                            None,
                            theme,
                            move |_, cx| {
                                let Some(store) = ss.clone() else { return };
                                ve.update(cx, |this, cx| {
                                    let loc = this.config.read(cx).locale;
                                    match store.revoke_peer(&id_c) {
                                        Ok(epoch) => {
                                            this.set_status_banner(
                                                t_args(
                                                    loc,
                                                    TextKey::SyncToastRevoked,
                                                    &[("epoch", &epoch.to_string())],
                                                ),
                                                BannerTone::Info,
                                                cx,
                                            );
                                        }
                                        Err(err) => {
                                            this.set_status_banner(
                                                t_args(
                                                    loc,
                                                    TextKey::SyncToastFailed,
                                                    &[("error", &err.to_string())],
                                                ),
                                                BannerTone::Error,
                                                cx,
                                            );
                                        }
                                    }
                                    cx.notify();
                                });
                            },
                        ));
                    }
                    top = top.child(btns);
                }
                let is_renaming = self.sync_renaming_peer_id.as_deref() == Some(dev_id.as_str());
                let mut peer_row = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .px(px(16.0))
                    .py(px(10.0))
                    .w_full()
                    .min_w_0()
                    .child(top);
                if is_renaming {
                    let ss = sync_store.clone();
                    let id_c = dev_id.clone();
                    let ve = view.clone();
                    peer_row = peer_row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .w_full()
                            .min_w_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.sync_peer_rename_input.clone()),
                            )
                            .child(solid_button(
                                format!("peer-rename-save-{dev_id}"),
                                t(locale, TextKey::SettingSave),
                                SolidButtonTone::Primary,
                                ss.is_some(),
                                None,
                                theme,
                                move |_, cx| {
                                    let Some(store) = ss.clone() else { return };
                                    ve.update(cx, |this, cx| {
                                        let new_name = this
                                            .sync_peer_rename_input
                                            .read(cx)
                                            .text()
                                            .trim()
                                            .to_string();
                                        if !new_name.is_empty()
                                            && store.rename_peer(&id_c, &new_name).is_ok()
                                        {
                                            this.sync_renaming_peer_id = None;
                                        }
                                        cx.notify();
                                    });
                                },
                            )),
                    );
                }
                lan_rows.push(peer_row.into_any_element());
            }
            lan_rows.push(
                div()
                    .px(px(16.0))
                    .pb(px(10.0))
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(t(locale, TextKey::SyncPeerRevokeWarn))
                    .into_any_element(),
            );
        }

        col = col.child(section_label(
            theme,
            t(locale, TextKey::SyncLanSectionTitle),
        ));
        col = col.child(setting_card(style, lan_rows));

        // ---- Card 3: Remote Sync (M6: WebDAV / Self-Hosted) ----
        let mut remote_rows: Vec<AnyElement> = vec![card_control_row(
            theme,
            t(locale, TextKey::SyncRemoteSectionTitle),
            segmented_control(
                "seg-sync-remote-mode",
                style,
                [
                    (
                        RemoteSyncMode::Disabled,
                        t(locale, TextKey::SyncRemoteModeOff),
                    ),
                    (
                        RemoteSyncMode::WebDav,
                        t(locale, TextKey::SyncRemoteModeWebDav),
                    ),
                    (
                        RemoteSyncMode::SelfHosted,
                        t(locale, TextKey::SyncRemoteModeSelfHosted),
                    ),
                ]
                .into_iter()
                .map(|(mode, label)| SegmentChoice {
                    id: format!("rem-mode-{mode:?}"),
                    label: label.to_string(),
                    active: sync_cfg.remote_mode == mode,
                    on_select: {
                        let ve = view.clone();
                        Rc::new(move |cx| {
                            ve.update(cx, |this, cx| {
                                let mut next = this.config.read(cx).settings.sync.clone();
                                next.remote_mode = mode;
                                this.apply_sync_settings(next, cx);
                            });
                        })
                    },
                })
                .collect(),
                cx,
            ),
        )];

        if snap.remote_auth_paused {
            remote_rows.push(
                div()
                    .px(px(16.0))
                    .py(px(6.0))
                    .child(status_banner(
                        BannerTone::Error,
                        t(locale, TextKey::SyncAuthPausedWarn),
                        theme,
                        None,
                    ))
                    .into_any_element(),
            );
        }

        match sync_cfg.remote_mode {
            RemoteSyncMode::WebDav => {
                remote_rows.push(form_field_row(
                    theme,
                    t(locale, TextKey::SyncWebDavUrlLabel),
                    self.sync_webdav_url_input.clone(),
                    None,
                    None,
                    None,
                ));
                remote_rows.push(form_field_row(
                    theme,
                    t(locale, TextKey::SyncWebDavUsernameLabel),
                    self.sync_webdav_user_input.clone(),
                    None,
                    None,
                    None,
                ));
                remote_rows.push(form_field_row(
                    theme,
                    t(locale, TextKey::SyncWebDavFolderLabel),
                    self.sync_webdav_folder_input.clone(),
                    None,
                    None,
                    None,
                ));
                remote_rows.push(form_field_row(
                    theme,
                    t(locale, TextKey::SyncWebDavPasswordLabel),
                    self.sync_webdav_pass_input.clone(),
                    None,
                    None,
                    None,
                ));
            }
            RemoteSyncMode::SelfHosted => {
                remote_rows.push(form_field_row(
                    theme,
                    t(locale, TextKey::SyncServerUrlLabel),
                    self.sync_server_url_input.clone(),
                    None,
                    None,
                    None,
                ));
                remote_rows.push(form_field_row(
                    theme,
                    t(locale, TextKey::SyncServerBootstrapLabel),
                    self.sync_server_token_input.clone(),
                    None,
                    None,
                    None,
                ));
            }
            RemoteSyncMode::Disabled => {}
        }

        let last_sync_str = snap
            .last_remote_sync_at
            .clone()
            .or_else(|| snap.last_lan_sync_at.clone())
            .unwrap_or_else(|| t(locale, TextKey::SyncNeverSynced).to_string());
        remote_rows.push(stat_card_row(
            theme,
            t(locale, TextKey::SyncLastSuccessLabel),
            format!(
                "{} · {}",
                last_sync_str,
                t_args(
                    locale,
                    TextKey::SyncPendingOutboxLabel,
                    &[("count", &snap.pending_outbox_count.to_string())],
                )
            ),
        ));

        let mut action_bar = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .flex_wrap()
            .px(px(16.0))
            .py(px(11.0));
        {
            let ve = view.clone();
            action_bar = action_bar.child(solid_button(
                "sync-save-btn",
                t(locale, TextKey::SettingSave),
                SolidButtonTone::Primary,
                true,
                None,
                theme,
                move |_, cx| {
                    ve.update(cx, |this, cx| this.save_sync_forms(cx));
                },
            ));
        }
        if sync_cfg.remote_mode == RemoteSyncMode::SelfHosted {
            let ve = view.clone();
            let ss = sync_store.clone();
            action_bar = action_bar.child(subtle_button(
                "sync-srv-register",
                t(locale, TextKey::SyncServerRegisterBtn),
                ss.is_some() && !offline,
                None,
                None,
                theme,
                move |_, cx| {
                    let Some(store) = ss.clone() else { return };
                    ve.update(cx, |this, cx| {
                        let loc = this.config.read(cx).locale;
                        let url = this.sync_server_url_input.read(cx).text().to_string();
                        let tok = this.sync_server_token_input.read(cx).text().to_string();
                        match store.register_self_hosted_device(&url, &tok) {
                            Ok(()) => {
                                this.sync_server_token_input.update(cx, |i, cx| {
                                    i.set_text(String::new(), cx);
                                });
                                this.save_sync_forms(cx);
                                this.set_status_banner(
                                    t(loc, TextKey::SyncToastRegistered).to_string(),
                                    BannerTone::Success,
                                    cx,
                                );
                            }
                            Err(err) => {
                                this.set_status_banner(
                                    t_args(
                                        loc,
                                        TextKey::SyncToastFailed,
                                        &[("error", &err.to_string())],
                                    ),
                                    BannerTone::Error,
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                },
            ));
        }
        if sync_cfg.remote_mode != RemoteSyncMode::Disabled {
            {
                let ve = view.clone();
                let ss = sync_store.clone();
                action_bar = action_bar.child(subtle_button(
                    "sync-test-conn",
                    t(locale, TextKey::SyncTestConnBtn),
                    ss.is_some() && !offline,
                    None,
                    None,
                    theme,
                    move |_, cx| {
                        let Some(store) = ss.clone() else { return };
                        ve.update(cx, |this, cx| {
                            let loc = this.config.read(cx).locale;
                            this.save_sync_forms(cx);
                            let cfg = this.config.read(cx).settings.sync.clone();
                            match store.test_remote_connection(&cfg) {
                                Ok(()) => {
                                    this.set_status_banner(
                                        t(loc, TextKey::SyncToastConnOk).to_string(),
                                        BannerTone::Success,
                                        cx,
                                    );
                                }
                                Err(err) => {
                                    this.set_status_banner(
                                        t_args(
                                            loc,
                                            TextKey::SyncToastFailed,
                                            &[("error", &err.to_string())],
                                        ),
                                        BannerTone::Error,
                                        cx,
                                    );
                                }
                            }
                            cx.notify();
                        });
                    },
                ));
            }
            {
                let ve = view.clone();
                let ss = sync_store.clone();
                action_bar = action_bar.child(subtle_button(
                    "sync-now-btn",
                    t(locale, TextKey::SyncNowBtn),
                    ss.is_some() && !offline,
                    Some(Icon::Refresh),
                    None,
                    theme,
                    move |_, cx| {
                        let Some(store) = ss.clone() else { return };
                        ve.update(cx, |this, cx| {
                            let loc = this.config.read(cx).locale;
                            if let Err(err) = store.sync_now() {
                                this.set_status_banner(
                                    t_args(
                                        loc,
                                        TextKey::SyncToastFailed,
                                        &[("error", &err.to_string())],
                                    ),
                                    BannerTone::Error,
                                    cx,
                                );
                            }
                            cx.notify();
                        });
                    },
                ));
            }
        }
        remote_rows.push(action_bar.into_any_element());

        // Privacy gates
        remote_rows.push(toggle_card_row(
            "tog-sync-sensitive",
            t(locale, TextKey::SyncPrivacySensitiveOptIn),
            None,
            sync_cfg.sync_sensitive_items,
            style,
            {
                let ve = view.clone();
                move |cx| {
                    ve.update(cx, |this, cx| {
                        let mut next = this.config.read(cx).settings.sync.clone();
                        next.sync_sensitive_items = !next.sync_sensitive_items;
                        this.apply_sync_settings(next, cx);
                    });
                }
            },
            cx,
        ));
        remote_rows.push(toggle_card_row(
            "tog-sync-filerefs",
            t(locale, TextKey::SyncPrivacyFileRefsOptIn),
            None,
            sync_cfg.sync_file_refs,
            style,
            {
                let ve = view.clone();
                move |cx| {
                    ve.update(cx, |this, cx| {
                        let mut next = this.config.read(cx).settings.sync.clone();
                        next.sync_file_refs = !next.sync_file_refs;
                        this.apply_sync_settings(next, cx);
                    });
                }
            },
            cx,
        ));

        col = col.child(section_label(
            theme,
            t(locale, TextKey::SyncRemoteSectionTitle),
        ));
        col = col.child(setting_card(style, remote_rows));

        // ---- Card 4: Cross-Device File Transfer (E07) ----
        let mut ft_rows: Vec<AnyElement> = vec![
            toggle_card_row(
                "tog-sync-ft",
                t(locale, TextKey::SyncFileTransferEnable),
                Some(t(locale, TextKey::SyncFileTransferWarning)),
                sync_cfg.file_transfer_enabled,
                style,
                {
                    let ve = view.clone();
                    move |cx| {
                        ve.update(cx, |this, cx| {
                            let mut next = this.config.read(cx).settings.sync.clone();
                            next.file_transfer_enabled = !next.file_transfer_enabled;
                            this.apply_sync_settings(next, cx);
                        });
                    }
                },
                cx,
            ),
            card_control_row(
                theme,
                t(locale, TextKey::SyncFileTransferMaxMb),
                segmented_control(
                    "seg-sync-ft-mb",
                    style,
                    [20u32, 50, 100, 500]
                        .into_iter()
                        .map(|mb| SegmentChoice {
                            id: format!("ft-mb-{mb}"),
                            label: format!("{mb} MB"),
                            active: sync_cfg.file_transfer_max_mb == mb,
                            on_select: {
                                let ve = view.clone();
                                Rc::new(move |cx| {
                                    ve.update(cx, |this, cx| {
                                        let mut next = this.config.read(cx).settings.sync.clone();
                                        next.file_transfer_max_mb = mb;
                                        this.apply_sync_settings(next, cx);
                                    });
                                })
                            },
                        })
                        .collect(),
                    cx,
                ),
            ),
            form_field_row(
                theme,
                t(locale, TextKey::SyncFileTransferSaveDirLabel),
                self.sync_ft_save_dir_input.clone(),
                None,
                None,
                None,
            ),
        ];
        if snap.pending_transfers.is_empty() {
            ft_rows.push(
                div()
                    .px(px(16.0))
                    .py(px(11.0))
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(t(locale, TextKey::SyncFileTransferEmpty))
                    .into_any_element(),
            );
        } else {
            for tr in snap.pending_transfers.iter().take(10) {
                let tid = tr.transfer_id.clone();
                let mut row = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(16.0))
                    .py(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon(Icon::Download, 13.0, theme.text_secondary))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_primary)
                                    .child(format!("{} ({})", tr.file_name, tr.status)),
                            ),
                    );
                if tr.direction == "incoming" && tr.status == "pending_confirm" {
                    let mut btns = div().flex().items_center().gap(px(6.0));
                    {
                        let ss = sync_store.clone();
                        let ve = view.clone();
                        let tid_acc = tid.clone();
                        btns = btns.child(solid_button(
                            format!("ft-acc-{tid}"),
                            t(locale, TextKey::SyncFileTransferAccept),
                            SolidButtonTone::Primary,
                            ss.is_some() && !offline,
                            None,
                            theme,
                            move |_, cx| {
                                let Some(store) = ss.clone() else { return };
                                ve.update(cx, |this, cx| {
                                    let cfg = this.config.read(cx).settings.sync.clone();
                                    let loc = this.config.read(cx).locale;
                                    match store.accept_incoming_transfer(&tid_acc, &cfg) {
                                        Ok(dest) => {
                                            let name = dest
                                                .file_name()
                                                .and_then(|s| s.to_str())
                                                .unwrap_or("file");
                                            this.set_status_banner(
                                                t_args(
                                                    loc,
                                                    TextKey::SyncToastFileReceived,
                                                    &[("name", name)],
                                                ),
                                                BannerTone::Success,
                                                cx,
                                            );
                                        }
                                        Err(err) => {
                                            this.set_status_banner(
                                                t_args(
                                                    loc,
                                                    TextKey::SyncToastFailed,
                                                    &[("error", &err.to_string())],
                                                ),
                                                BannerTone::Error,
                                                cx,
                                            );
                                        }
                                    }
                                    cx.notify();
                                });
                            },
                        ));
                    }
                    {
                        let ss = sync_store.clone();
                        let ve = view.clone();
                        btns = btns.child(subtle_button(
                            format!("ft-rej-{tid}"),
                            t(locale, TextKey::SyncFileTransferReject),
                            true,
                            None,
                            None,
                            theme,
                            move |_, cx| {
                                if let Some(store) = &ss {
                                    let _ = store.reject_incoming_transfer(&tid);
                                }
                                ve.update(cx, |_, cx| cx.notify());
                            },
                        ));
                    }
                    row = row.child(btns);
                }
                ft_rows.push(row.into_any_element());
            }
        }
        col = col.child(section_label(
            theme,
            t(locale, TextKey::SyncFileTransferTitle),
        ));
        col = col.child(setting_card(style, ft_rows));

        if !snap.pending_attachments.is_empty() {
            let mut att_rows = Vec::new();
            for att in snap.pending_attachments.iter().take(10) {
                let att_id = att.attachment_id.clone();
                let ss = sync_store.clone();
                let ve = view.clone();
                att_rows.push(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(16.0))
                        .py(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.text_primary)
                                .child(format!(
                                    "{}x{} · {} B · {}",
                                    att.width, att.height, att.byte_size, att.source_channel
                                )),
                        )
                        .child(subtle_button(
                            format!("att-dl-{att_id}"),
                            t(locale, TextKey::SyncDownloadFullImageBtn),
                            ss.is_some() && !offline,
                            Some(Icon::Download),
                            None,
                            theme,
                            move |_, cx| {
                                let Some(store) = ss.clone() else { return };
                                ve.update(cx, |this, cx| {
                                    let cfg = this.config.read(cx).settings.sync.clone();
                                    let loc = this.config.read(cx).locale;
                                    match store.download_pending_attachment(&att_id, &cfg) {
                                        Ok(()) => {
                                            this.set_status_banner(
                                                t(loc, TextKey::SyncToastImageDownloaded)
                                                    .to_string(),
                                                BannerTone::Success,
                                                cx,
                                            );
                                        }
                                        Err(err) => {
                                            this.set_status_banner(
                                                t_args(
                                                    loc,
                                                    TextKey::SyncToastFailed,
                                                    &[("error", &err.to_string())],
                                                ),
                                                BannerTone::Error,
                                                cx,
                                            );
                                        }
                                    }
                                    cx.notify();
                                });
                            },
                        ))
                        .into_any_element(),
                );
            }
            col = col.child(section_label(
                theme,
                t(locale, TextKey::SyncPendingAttachmentsTitle),
            ));
            col = col.child(setting_card(style, att_rows));
        }

        col.into_any_element()
    }
}
