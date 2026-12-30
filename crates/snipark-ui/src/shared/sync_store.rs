use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chrono::Utc;
use snipark_application::ClipboardService;
use snipark_domain::{AppSettings, EntryId, RemoteSyncMode, SyncSettings};
use snipark_storage::{
    FileTransferRecord, PeerStatus, PendingAttachmentRecord, SYNC_RECOVERY_KEY_ACCOUNT,
    SYNC_SERVER_TOKEN_ACCOUNT, SYNC_WEBDAV_PASSWORD_ACCOUNT, StoredPeer,
};
use snipark_sync::{
    ApplyOutcome, AuthenticatedChannel, DiscoveredPeer, EntryFlagField, LanServerHandle,
    MAX_INLINE_ATT_BYTES, PairingSession, RegisterDeviceRequest, SelfHostedClient, SyncEngine,
    SyncError, SyncOp, SyncedImageMeta, WebDavClient, WireFrame, connect_authenticated,
    export_recovery_bundle, format_pair_uri, generate_recovery_key, handle_pair_request,
    import_recovery_bundle, parse_pair_uri, recv_file_from_channel,
    request_attachment_from_channel, send_attachment_over_channel, send_file_over_channel,
    sha256_file_hex, start_lan_server, validate_safe_filename,
};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncFlagKind {
    Pinned,
    Favorited,
    Locked,
}

impl SyncFlagKind {
    fn to_entry_flag(self) -> EntryFlagField {
        match self {
            Self::Pinned => EntryFlagField::Pinned,
            Self::Favorited => EntryFlagField::Favorited,
            Self::Locked => EntryFlagField::Locked,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SyncUiSnapshot {
    pub device_id: String,
    pub display_name: String,
    pub fingerprint: String,
    pub active_epoch: u64,
    pub lan_running: bool,
    pub lan_bound_port: Option<u16>,
    pub remote_running: bool,
    pub remote_auth_paused: bool,
    pub pending_outbox_count: u64,
    pub last_lan_sync_at: Option<String>,
    pub last_remote_sync_at: Option<String>,
    pub last_error: Option<String>,
    pub recovery_key_exists: bool,
    pub pairing_code: Option<String>,
    pub pairing_uri: Option<String>,
    pub pairing_remaining_secs: u64,
    pub discovered_peers: Vec<DiscoveredPeer>,
    pub paired_peers: Vec<StoredPeer>,
    pub pending_transfers: Vec<FileTransferRecord>,
    pub pending_attachments: Vec<PendingAttachmentRecord>,
}

struct SyncRuntimeState {
    lan_server: Option<LanServerHandle>,
    remote_stop: Option<Arc<AtomicBool>>,
    remote_thread: Option<JoinHandle<()>>,
    sse_stop: Option<Arc<AtomicBool>>,
    sse_thread: Option<JoinHandle<()>>,
    remote_auth_paused: bool,
    last_lan_sync_at: Option<String>,
    last_remote_sync_at: Option<String>,
    last_error: Option<String>,
    pairing: Option<PairingSession>,
    latest_settings: SyncSettings,
    offline_only: bool,
    sync_sensitive_receive: bool,
}

/// Neutral sync coordinator shared across `settings/`, `clipboard/`, and `app_controller.rs`.
/// Guarantees zero background sockets, discovery, or polling threads when sync is disabled
/// or `offline_only` is active.
pub struct SharedSyncStore {
    service: Arc<ClipboardService>,
    engine: Arc<Mutex<SyncEngine>>,
    runtime: Arc<Mutex<SyncRuntimeState>>,
    remote_wake: Arc<(Mutex<bool>, Condvar)>,
    local_capture_seq: Arc<AtomicU64>,
    remote_dirty: Arc<AtomicBool>,
    on_wake: Arc<dyn Fn() + Send + Sync>,
}

impl SharedSyncStore {
    pub fn new(
        service: Arc<ClipboardService>,
        initial_settings: &AppSettings,
        on_wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, SyncError> {
        let secrets = service.secret_store();
        let display_name = if initial_settings.sync.device_display_name.trim().is_empty() {
            default_device_name()
        } else {
            initial_settings.sync.device_display_name.clone()
        };
        let engine = service
            .with_storage_mut(|st| SyncEngine::load_or_init(st, secrets.as_ref(), display_name))
            .map_err(|e| SyncError::Network(e.to_string()))??;

        let store = Self {
            service,
            engine: Arc::new(Mutex::new(engine)),
            runtime: Arc::new(Mutex::new(SyncRuntimeState {
                lan_server: None,
                remote_stop: None,
                remote_thread: None,
                sse_stop: None,
                sse_thread: None,
                remote_auth_paused: false,
                last_lan_sync_at: None,
                last_remote_sync_at: None,
                last_error: None,
                pairing: None,
                latest_settings: initial_settings.sync.clone().clamped(),
                offline_only: initial_settings.translation.offline_only,
                sync_sensitive_receive: initial_settings.sync.sync_sensitive_items,
            })),
            remote_wake: Arc::new((Mutex::new(false), Condvar::new())),
            local_capture_seq: Arc::new(AtomicU64::new(0)),
            remote_dirty: Arc::new(AtomicBool::new(false)),
            on_wake,
        };
        Ok(store)
    }

    pub fn take_remote_dirty(&self) -> bool {
        self.remote_dirty.swap(false, Ordering::AcqRel)
    }

    fn wake_remote_worker(&self) {
        let (lock, cvar) = &*self.remote_wake;
        if let Ok(mut woken) = lock.lock() {
            *woken = true;
            cvar.notify_all();
        }
    }

    /// Reconciles active LAN & remote transports with current settings.
    /// Turning `lan_enabled` off or `offline_only` on immediately unregisters mDNS
    /// and releases the listening TCP port without requiring an app restart.
    pub fn apply_settings(self: &Arc<Self>, settings: &AppSettings) {
        let sync_cfg = settings.sync.clone().clamped();
        let offline = settings.translation.offline_only;
        let display_name = if sync_cfg.device_display_name.is_empty() {
            default_device_name()
        } else {
            sync_cfg.device_display_name.clone()
        };

        if let Ok(mut eng) = self.engine.lock() {
            eng.set_display_name(display_name);
        }

        let need_lan = !offline && sync_cfg.lan_enabled;
        let need_remote = !offline && sync_cfg.remote_mode != RemoteSyncMode::Disabled;
        let need_sse = !offline && sync_cfg.remote_mode == RemoteSyncMode::SelfHosted;

        let (lan_to_stop, remote_to_stop, sse_to_stop) = {
            let Ok(mut rt) = self.runtime.lock() else {
                return;
            };
            rt.latest_settings = sync_cfg.clone();
            rt.offline_only = offline;
            rt.sync_sensitive_receive = sync_cfg.sync_sensitive_items;
            if offline {
                rt.remote_auth_paused = false;
            }
            let stop_lan = if !need_lan {
                rt.lan_server.take()
            } else {
                None
            };
            let stop_remote = if !need_remote {
                let flag = rt.remote_stop.take();
                let handle = rt.remote_thread.take();
                Some((flag, handle))
            } else {
                None
            };
            let stop_sse = if !need_sse {
                let flag = rt.sse_stop.take();
                let handle = rt.sse_thread.take();
                Some((flag, handle))
            } else {
                None
            };
            (stop_lan, stop_remote, stop_sse)
        };

        if let Some(lan) = lan_to_stop {
            lan.stop();
        }
        if let Some((Some(flag), handle)) = sse_to_stop {
            flag.store(true, Ordering::Release);
            // Detach SSE socket read thread cleanly (it checks stop flag on next line or read timeout).
            drop(handle);
        }
        if let Some((Some(flag), handle)) = remote_to_stop {
            flag.store(true, Ordering::Release);
            self.wake_remote_worker();
            if let Some(h) = handle {
                let _ = h.join();
            }
        }

        if need_lan {
            let already_running = self
                .runtime
                .lock()
                .map(|rt| rt.lan_server.is_some())
                .unwrap_or(false);
            if !already_running {
                if let Err(err) = self.start_lan_locked(sync_cfg.lan_port) {
                    self.set_error(err.to_string());
                } else if sync_cfg.lan_include_existing {
                    self.maybe_backfill_once("lan_backfill_done", &sync_cfg);
                }
            }
        }

        if need_remote {
            let already_running = self
                .runtime
                .lock()
                .map(|rt| rt.remote_thread.is_some())
                .unwrap_or(false);
            if !already_running {
                if sync_cfg.remote_include_existing {
                    self.maybe_backfill_once("remote_backfill_done", &sync_cfg);
                }
                self.start_remote_worker();
            }
        }

        if need_sse {
            let sse_running = self
                .runtime
                .lock()
                .map(|rt| rt.sse_thread.is_some())
                .unwrap_or(false);
            if !sse_running {
                self.start_sse_listener();
            }
        }
    }

    pub fn shutdown(&self) {
        let (lan, remote_flag, remote_thread, sse_flag, sse_thread) = {
            let Ok(mut rt) = self.runtime.lock() else {
                return;
            };
            (
                rt.lan_server.take(),
                rt.remote_stop.take(),
                rt.remote_thread.take(),
                rt.sse_stop.take(),
                rt.sse_thread.take(),
            )
        };
        if let Some(flag) = sse_flag {
            flag.store(true, Ordering::Release);
        }
        drop(sse_thread);
        if let Some(l) = lan {
            l.stop();
        }
        if let Some(flag) = remote_flag {
            flag.store(true, Ordering::Release);
        }
        self.wake_remote_worker();
        if let Some(h) = remote_thread {
            let _ = h.join();
        }
    }

    fn set_error(&self, msg: String) {
        if let Ok(mut rt) = self.runtime.lock() {
            rt.last_error = Some(msg);
        }
        (self.on_wake)();
    }

    fn start_lan_locked(self: &Arc<Self>, port: u16) -> Result<(), SyncError> {
        let (identity, display_name) = {
            let eng = self
                .engine
                .lock()
                .map_err(|_| SyncError::Network("sync engine lock poisoned".into()))?;
            let id = eng.identity();
            let raw = id.to_keyring_json()?;
            let cloned = snipark_sync::DeviceIdentity::from_keyring_json(&raw)?;
            (Arc::new(cloned), eng.display_name().to_string())
        };
        let bind_addr = SocketAddr::from(([0, 0, 0, 0], port));
        let self_weak = Arc::downgrade(self);
        let handle = start_lan_server(
            bind_addr,
            identity,
            display_name,
            true,
            Arc::new(move |channel, addr| {
                if let Some(store) = self_weak.upgrade() {
                    store.handle_incoming_lan_channel(channel, addr);
                }
            }),
        )?;
        if let Ok(mut rt) = self.runtime.lock() {
            rt.lan_server = Some(handle);
            rt.last_error = None;
        }
        Ok(())
    }

    fn handle_incoming_lan_channel(&self, mut channel: AuthenticatedChannel, addr: SocketAddr) {
        let Ok(frame) = channel.recv_frame() else {
            return;
        };
        match frame {
            WireFrame::PairRequest {
                code,
                sender_device_id,
                sender_display_name,
                sender_signing_pubkey_hex,
                sender_dh_pubkey_hex,
            } => {
                let response = {
                    let mut rt = match self.runtime.lock() {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    let Some(session) = rt.pairing.as_mut() else {
                        let _ = channel.send_frame(&WireFrame::PairReject {
                            reason: "no active pairing session".into(),
                        });
                        return;
                    };
                    let eng = match self.engine.lock() {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    let Ok(group_key) = eng.active_group_key() else {
                        return;
                    };
                    let resp = handle_pair_request(
                        session,
                        &channel,
                        &code,
                        eng.identity(),
                        eng.display_name(),
                        group_key,
                    );
                    if matches!(resp, WireFrame::PairAccept { .. }) {
                        rt.pairing = None;
                        let peer = SyncEngine::build_peer_record(
                            sender_device_id,
                            sender_display_name,
                            sender_signing_pubkey_hex,
                            sender_dh_pubkey_hex,
                            channel.peer_fingerprint.clone(),
                            Some(addr.to_string()),
                        );
                        let _ = self
                            .service
                            .with_storage_mut(|st| st.upsert_sync_peer(&peer));
                    }
                    resp
                };
                let _ = channel.send_frame(&response);
                (self.on_wake)();
            }
            WireFrame::SyncPush { envelopes } => {
                // Only paired & non-revoked peers may push sync envelopes.
                let is_authorized = self
                    .service
                    .with_storage(|st| st.get_sync_peer(&channel.peer_device_id))
                    .ok()
                    .and_then(|r| r.ok())
                    .flatten()
                    .is_some_and(|p| p.status == PeerStatus::Active);
                if !is_authorized {
                    let _ = channel.send_frame(&WireFrame::Error {
                        message: "peer not paired or revoked".into(),
                    });
                    return;
                }
                let seq_before = self.local_capture_seq.load(Ordering::Acquire);
                let allow_sens = self
                    .runtime
                    .lock()
                    .map(|r| r.sync_sensitive_receive)
                    .unwrap_or(false);
                let mut acked = Vec::new();
                let mut rtp_candidates = Vec::new();
                let secrets = self.service.secret_store();
                for env in envelopes {
                    let res = self.service.with_storage_mut(|st| {
                        let Ok(mut eng) = self.engine.lock() else {
                            return Err(SyncError::Network("engine lock poisoned".into()));
                        };
                        eng.apply_incoming_envelope(
                            st,
                            secrets.as_ref(),
                            &env,
                            "lan",
                            true,
                            allow_sens,
                        )
                    });
                    match res {
                        Ok(Ok(ApplyOutcome::Applied {
                            real_time_candidate,
                            ..
                        })) => {
                            acked.push(env.event_id);
                            self.remote_dirty.store(true, Ordering::Release);
                            if let Some(c) = real_time_candidate {
                                rtp_candidates.push(c);
                            }
                        }
                        Ok(Ok(
                            ApplyOutcome::Duplicate
                            | ApplyOutcome::IgnoredTombstoned
                            | ApplyOutcome::IgnoredStaleClock
                            | ApplyOutcome::KeyRotated { .. },
                        )) => {
                            acked.push(env.event_id);
                        }
                        Ok(Err(err)) => {
                            self.set_error(err.to_string());
                        }
                        Err(err) => {
                            self.set_error(err.to_string());
                        }
                    }
                }
                let _ = channel.send_frame(&WireFrame::SyncAck { event_ids: acked });
                if let Ok(mut rt) = self.runtime.lock() {
                    rt.last_lan_sync_at = Some(Utc::now().to_rfc3339());
                }
                // S05 real-time paste guard: never overwrite OS clipboard if user copied locally
                // while this message was in flight.
                if let Some(cand) = rtp_candidates.last()
                    && self.local_capture_seq.load(Ordering::Acquire) == seq_before
                {
                    let _ = self.service.write_entry_for_remote_paste(&cand.entry_id);
                }
                (self.on_wake)();
            }
            WireFrame::FileRequest { transfer_id } => {
                let (authorized, ft_enabled, max_bytes) = {
                    let is_auth = self
                        .service
                        .with_storage(|st| st.get_sync_peer(&channel.peer_device_id))
                        .ok()
                        .and_then(|r| r.ok())
                        .flatten()
                        .is_some_and(|p| p.status == PeerStatus::Active);
                    let (en, mb) = self
                        .runtime
                        .lock()
                        .map(|r| {
                            (
                                !r.offline_only && r.latest_settings.file_transfer_enabled,
                                u64::from(r.latest_settings.file_transfer_max_mb) * 1024 * 1024,
                            )
                        })
                        .unwrap_or((false, 0));
                    (is_auth, en, mb)
                };
                if !authorized || !ft_enabled {
                    let _ = channel.send_frame(&WireFrame::Error {
                        message: "file transfer not permitted".into(),
                    });
                    return;
                }
                let rec_opt = self
                    .service
                    .with_storage(|st| st.get_file_transfer(&transfer_id))
                    .ok()
                    .and_then(|r| r.ok())
                    .flatten();
                let Some(rec) = rec_opt else {
                    let _ = channel.send_frame(&WireFrame::Error {
                        message: "transfer not found".into(),
                    });
                    return;
                };
                if rec.direction != "outgoing" {
                    let _ = channel.send_frame(&WireFrame::Error {
                        message: "transfer is not outgoing".into(),
                    });
                    return;
                }
                let Some(local_path) = rec.local_path.as_deref() else {
                    let _ = channel.send_frame(&WireFrame::Error {
                        message: "source file path missing".into(),
                    });
                    return;
                };
                if let Err(err) = send_file_over_channel(
                    &mut channel,
                    &rec.transfer_id,
                    &rec.file_name,
                    Path::new(local_path),
                    &rec.sha256,
                    max_bytes,
                ) {
                    let _ = channel.send_frame(&WireFrame::Error {
                        message: err.to_string(),
                    });
                } else {
                    let _ = self.service.with_storage_mut(|st| {
                        let mut updated = rec;
                        updated.status = "sent".to_string();
                        updated.error_msg = None;
                        st.upsert_file_transfer(&updated)
                    });
                    (self.on_wake)();
                }
            }
            WireFrame::FileRejectNotice { transfer_id } => {
                let is_auth = self
                    .service
                    .with_storage(|st| st.get_sync_peer(&channel.peer_device_id))
                    .ok()
                    .and_then(|r| r.ok())
                    .flatten()
                    .is_some_and(|p| p.status == PeerStatus::Active);
                if is_auth {
                    let _ = self.service.with_storage_mut(|st| {
                        if let Some(mut rec) = st.get_file_transfer(&transfer_id)? {
                            rec.status = "rejected".to_string();
                            st.upsert_file_transfer(&rec)?;
                        }
                        Ok::<_, snipark_storage::StorageError>(())
                    });
                    (self.on_wake)();
                }
            }
            WireFrame::AttachmentRequest {
                attachment_id,
                sha256,
            } => {
                let is_auth = self
                    .service
                    .with_storage(|st| st.get_sync_peer(&channel.peer_device_id))
                    .ok()
                    .and_then(|r| r.ok())
                    .flatten()
                    .is_some_and(|p| p.status == PeerStatus::Active);
                if !is_auth {
                    let _ = channel.send_frame(&WireFrame::Error {
                        message: "peer not paired or revoked".into(),
                    });
                    return;
                }
                let sealed_res = self.service.with_storage(|st| {
                    let eng = self
                        .engine
                        .lock()
                        .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                    eng.seal_attachment_for_peer(st, &sha256, MAX_INLINE_ATT_BYTES)
                });
                match sealed_res {
                    Ok(Ok((key_epoch, sealed))) => {
                        let _ = send_attachment_over_channel(
                            &mut channel,
                            attachment_id,
                            sha256,
                            key_epoch,
                            &sealed,
                        );
                    }
                    Ok(Err(err)) => {
                        let _ = channel.send_frame(&WireFrame::Error {
                            message: err.to_string(),
                        });
                    }
                    Err(err) => {
                        let _ = channel.send_frame(&WireFrame::Error {
                            message: err.to_string(),
                        });
                    }
                }
            }
            _ => {
                let _ = channel.send_frame(&WireFrame::Error {
                    message: "unexpected frame".into(),
                });
            }
        }
    }

    fn wait_remote_or_stop(&self, stop: &AtomicBool, secs: u64) -> bool {
        let (lock, cvar) = &*self.remote_wake;
        let deadline = Duration::from_secs(secs.max(1));
        if let Ok(mut woken) = lock.lock() {
            if !*woken && !stop.load(Ordering::Acquire) {
                let res = cvar.wait_timeout(woken, deadline);
                woken = match res {
                    Ok((g, _)) => g,
                    Err(poisoned) => poisoned.into_inner().0,
                };
            }
            *woken = false;
        }
        stop.load(Ordering::Acquire)
    }

    fn start_remote_worker(self: &Arc<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let store = self.clone();
        let handle = thread::spawn(move || {
            let mut backoff_secs = 2u64;
            while !stop_t.load(Ordering::Acquire) {
                let (mode, poll_secs, auth_paused, offline) = {
                    let Ok(rt) = store.runtime.lock() else {
                        break;
                    };
                    let poll = match rt.latest_settings.remote_mode {
                        RemoteSyncMode::WebDav => rt.latest_settings.webdav_poll_secs,
                        RemoteSyncMode::SelfHosted => rt.latest_settings.server_poll_secs,
                        RemoteSyncMode::Disabled => 60,
                    };
                    (
                        rt.latest_settings.remote_mode,
                        poll,
                        rt.remote_auth_paused,
                        rt.offline_only,
                    )
                };
                if offline || mode == RemoteSyncMode::Disabled {
                    break;
                }
                if !auth_paused {
                    match store.sync_remote_once() {
                        Ok(_) => {
                            backoff_secs = 2;
                        }
                        Err(SyncError::UnauthorizedRemote { message, .. }) => {
                            if let Ok(mut rt) = store.runtime.lock() {
                                rt.remote_auth_paused = true;
                                rt.last_error = Some(message);
                            }
                            (store.on_wake)();
                        }
                        Err(err) => {
                            store.set_error(err.to_string());
                            backoff_secs = (backoff_secs * 2).min(300);
                            if store.wait_remote_or_stop(&stop_t, backoff_secs) {
                                return;
                            }
                            continue;
                        }
                    }
                }
                if store.wait_remote_or_stop(&stop_t, poll_secs) {
                    return;
                }
            }
        });
        if let Ok(mut rt) = self.runtime.lock() {
            rt.remote_stop = Some(stop);
            rt.remote_thread = Some(handle);
        }
    }

    /// Listens to self-hosted SSE change notifications solely to wake the pull worker immediately.
    /// Zero clipboard data is ever carried over SSE; polling continues as fallback if SSE drops.
    fn start_sse_listener(self: &Arc<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let store = self.clone();
        let handle = thread::spawn(move || {
            let mut backoff_secs = 2u64;
            while !stop_t.load(Ordering::Acquire) {
                let (url, mode, offline, auth_paused) = {
                    let Ok(rt) = store.runtime.lock() else {
                        break;
                    };
                    (
                        rt.latest_settings.server_url.clone(),
                        rt.latest_settings.remote_mode,
                        rt.offline_only,
                        rt.remote_auth_paused,
                    )
                };
                if offline || mode != RemoteSyncMode::SelfHosted {
                    break;
                }
                if auth_paused || url.trim().is_empty() {
                    thread::sleep(Duration::from_secs(5));
                    continue;
                }
                let token = store
                    .service
                    .secret_store()
                    .get_secret(SYNC_SERVER_TOKEN_ACCOUNT)
                    .ok()
                    .flatten();
                let Ok(client) = SelfHostedClient::new(url, token) else {
                    thread::sleep(Duration::from_secs(10));
                    continue;
                };
                let store_wake = store.clone();
                match client.listen_sse_notifications(stop_t.clone(), move |_seq| {
                    store_wake.wake_remote_worker();
                }) {
                    Ok(()) => {
                        backoff_secs = 2;
                    }
                    Err(SyncError::UnauthorizedRemote { message, .. }) => {
                        if let Ok(mut rt) = store.runtime.lock() {
                            rt.remote_auth_paused = true;
                            rt.last_error = Some(message);
                        }
                        (store.on_wake)();
                    }
                    Err(_) => {
                        backoff_secs = (backoff_secs * 2).min(60);
                    }
                }
                for _ in 0..backoff_secs {
                    if stop_t.load(Ordering::Acquire) {
                        return;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            }
        });
        if let Ok(mut rt) = self.runtime.lock() {
            rt.sse_stop = Some(stop);
            rt.sse_thread = Some(handle);
        }
    }

    pub fn generate_pairing_session(&self) -> Result<(String, String), SyncError> {
        let session = PairingSession::generate()?;
        let code = session.code().to_string();
        let (device_id, fp, port) = {
            let eng = self
                .engine
                .lock()
                .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
            let mut rt = self
                .runtime
                .lock()
                .map_err(|_| SyncError::Network("runtime lock poisoned".into()))?;
            let port = rt
                .lan_server
                .as_ref()
                .map(|s| s.bound_addr.port())
                .unwrap_or(0);
            rt.pairing = Some(session);
            (
                eng.identity().device_id.clone(),
                eng.identity().fingerprint.clone(),
                port,
            )
        };
        let addr_hint = format!("127.0.0.1:{port}");
        let uri = format_pair_uri(&addr_hint, &device_id, &fp, &code);
        (self.on_wake)();
        Ok((code, uri))
    }

    pub fn pair_with_input(
        &self,
        addr_or_uri: &str,
        code_opt: &str,
    ) -> Result<StoredPeer, SyncError> {
        let (addr_str, code) = if addr_or_uri.trim().starts_with("snipark-pair://") {
            let parsed = parse_pair_uri(addr_or_uri)?;
            (parsed.addr, parsed.code)
        } else {
            (addr_or_uri.trim().to_string(), code_opt.trim().to_string())
        };
        let addr: SocketAddr = addr_str
            .parse()
            .map_err(|e| SyncError::Pairing(format!("invalid peer address {addr_str:?}: {e}")))?;
        let (my_id_json, my_name) = {
            let eng = self
                .engine
                .lock()
                .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
            (
                eng.identity().to_keyring_json()?,
                eng.display_name().to_string(),
            )
        };
        let my_identity = snipark_sync::DeviceIdentity::from_keyring_json(&my_id_json)?;
        let mut ch = connect_authenticated(addr, &my_identity, &my_name)?;
        ch.send_frame(&WireFrame::PairRequest {
            code,
            sender_device_id: my_identity.device_id.clone(),
            sender_display_name: my_name,
            sender_signing_pubkey_hex: my_identity.signing_pubkey_hex(),
            sender_dh_pubkey_hex: my_identity.dh_pubkey_hex(),
        })?;
        match ch.recv_frame()? {
            WireFrame::PairAccept {
                host_device_id,
                host_display_name,
                host_signing_pubkey_hex,
                host_dh_pubkey_hex,
                wrapped_group_key,
            } => {
                let group_key = snipark_sync::crypto::unwrap_group_key_from_peer(
                    &my_identity,
                    &host_device_id,
                    &wrapped_group_key,
                )?;
                let peer = SyncEngine::build_peer_record(
                    host_device_id,
                    host_display_name,
                    host_signing_pubkey_hex,
                    host_dh_pubkey_hex,
                    ch.peer_fingerprint,
                    Some(addr.to_string()),
                );
                let secrets = self.service.secret_store();
                self.service
                    .with_storage_mut(|st| -> Result<(), SyncError> {
                        let mut eng = self
                            .engine
                            .lock()
                            .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                        eng.install_group_key(st, secrets.as_ref(), group_key, true)?;
                        st.upsert_sync_peer(&peer)?;
                        Ok(())
                    })
                    .map_err(|e| SyncError::Network(e.to_string()))??;
                (self.on_wake)();
                Ok(peer)
            }
            WireFrame::PairReject { reason } => Err(SyncError::Pairing(reason)),
            _ => Err(SyncError::Pairing("unexpected pairing response".into())),
        }
    }

    pub fn rename_peer(&self, device_id: &str, name: &str) -> Result<(), SyncError> {
        self.service
            .with_storage_mut(|st| st.rename_sync_peer(device_id, name))
            .map_err(|e| SyncError::Network(e.to_string()))??;
        (self.on_wake)();
        Ok(())
    }

    pub fn set_peer_status(&self, device_id: &str, status: PeerStatus) -> Result<(), SyncError> {
        self.service
            .with_storage_mut(|st| st.set_peer_status(device_id, status))
            .map_err(|e| SyncError::Network(e.to_string()))??;
        (self.on_wake)();
        Ok(())
    }

    pub fn set_peer_real_time_paste(
        &self,
        device_id: &str,
        allowed: bool,
    ) -> Result<(), SyncError> {
        self.service
            .with_storage_mut(|st| st.set_peer_real_time_paste(device_id, allowed))
            .map_err(|e| SyncError::Network(e.to_string()))??;
        (self.on_wake)();
        Ok(())
    }

    /// Revokes a paired device, rotates `key_epoch + 1`, and notifies the self-hosted server if active.
    pub fn revoke_peer(&self, device_id: &str) -> Result<u64, SyncError> {
        let secrets = self.service.secret_store();
        let new_epoch = self
            .service
            .with_storage_mut(|st| -> Result<u64, SyncError> {
                let mut eng = self
                    .engine
                    .lock()
                    .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                eng.rotate_group_key_after_revoke(st, secrets.as_ref(), device_id)
            })
            .map_err(|e| SyncError::Network(e.to_string()))??;

        let (remote_mode, server_url) = self
            .runtime
            .lock()
            .map(|r| {
                (
                    r.latest_settings.remote_mode,
                    r.latest_settings.server_url.clone(),
                )
            })
            .unwrap_or((RemoteSyncMode::Disabled, String::new()));
        if remote_mode == RemoteSyncMode::SelfHosted
            && !server_url.is_empty()
            && let Ok(Some(token)) = secrets.get_secret(SYNC_SERVER_TOKEN_ACCOUNT)
            && let Ok(client) = SelfHostedClient::new(server_url, Some(token))
        {
            let _ = client.revoke_device(device_id);
        }
        (self.on_wake)();
        Ok(new_epoch)
    }

    pub fn ensure_recovery_key(&self) -> Result<String, SyncError> {
        let secrets = self.service.secret_store();
        if let Some(existing) = secrets.get_secret(SYNC_RECOVERY_KEY_ACCOUNT)? {
            return Ok(existing);
        }
        let generated = generate_recovery_key()?;
        secrets.set_secret(SYNC_RECOVERY_KEY_ACCOUNT, &generated)?;
        (self.on_wake)();
        Ok(generated)
    }

    pub fn export_recovery_backup(&self) -> Result<String, SyncError> {
        let key = self.ensure_recovery_key()?;
        let keys = self
            .engine
            .lock()
            .map_err(|_| SyncError::Network("engine lock poisoned".into()))?
            .all_group_keys();
        export_recovery_bundle(&key, &keys)
    }

    pub fn import_recovery_backup(
        &self,
        recovery_key: &str,
        bundle_json: &str,
    ) -> Result<usize, SyncError> {
        let keys = import_recovery_bundle(recovery_key, bundle_json)?;
        let count = keys.len();
        let secrets = self.service.secret_store();
        secrets.set_secret(SYNC_RECOVERY_KEY_ACCOUNT, recovery_key.trim())?;
        self.service
            .with_storage_mut(|st| -> Result<(), SyncError> {
                let mut eng = self
                    .engine
                    .lock()
                    .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                for key in keys {
                    eng.install_group_key(st, secrets.as_ref(), key, true)?;
                }
                Ok(())
            })
            .map_err(|e| SyncError::Network(e.to_string()))??;
        (self.on_wake)();
        Ok(count)
    }

    pub fn test_remote_connection(&self, sync_cfg: &SyncSettings) -> Result<(), SyncError> {
        let cfg = sync_cfg.clone().clamped();
        let secrets = self.service.secret_store();
        let my_id = self
            .engine
            .lock()
            .map_err(|_| SyncError::Network("engine lock poisoned".into()))?
            .identity()
            .device_id
            .clone();
        match cfg.remote_mode {
            RemoteSyncMode::Disabled => Ok(()),
            RemoteSyncMode::WebDav => {
                let pw = secrets.get_secret(SYNC_WEBDAV_PASSWORD_ACCOUNT)?;
                let client =
                    WebDavClient::new(cfg.webdav_url, cfg.webdav_folder, cfg.webdav_username, pw)?;
                client.test_connection(&my_id)
            }
            RemoteSyncMode::SelfHosted => {
                let token = secrets.get_secret(SYNC_SERVER_TOKEN_ACCOUNT)?;
                let client = SelfHostedClient::new(cfg.server_url, token)?;
                client.health_check()
            }
        }
    }

    pub fn register_self_hosted_device(
        &self,
        server_url: &str,
        bootstrap_token: &str,
    ) -> Result<(), SyncError> {
        let client = SelfHostedClient::new(server_url.to_string(), None)?;
        let req = {
            let eng = self
                .engine
                .lock()
                .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
            let id = eng.identity();
            RegisterDeviceRequest {
                bootstrap_token: bootstrap_token.trim().to_string(),
                device_id: id.device_id.clone(),
                display_name: eng.display_name().to_string(),
                signing_pubkey_hex: id.signing_pubkey_hex(),
                dh_pubkey_hex: id.dh_pubkey_hex(),
                fingerprint: id.fingerprint.clone(),
            }
        };
        let resp = client.register_device(&req)?;
        self.service
            .secret_store()
            .set_secret(SYNC_SERVER_TOKEN_ACCOUNT, &resp.device_token)?;
        if let Ok(mut rt) = self.runtime.lock() {
            rt.remote_auth_paused = false;
            rt.last_error = None;
        }
        (self.on_wake)();
        Ok(())
    }

    pub fn sync_now(&self) -> Result<usize, SyncError> {
        let mut applied = self.push_outbox_to_lan_peers()?;
        applied += self.sync_remote_once()?;
        if let Ok(mut rt) = self.runtime.lock() {
            rt.remote_auth_paused = false;
        }
        (self.on_wake)();
        Ok(applied)
    }

    fn maybe_backfill_once(&self, state_key: &str, cfg: &SyncSettings) {
        let already = self
            .service
            .with_storage(|st| st.get_sync_state(state_key))
            .ok()
            .and_then(|r| r.ok())
            .flatten()
            .is_some();
        if already {
            return;
        }
        let _ = self.service.with_storage_mut(|st| {
            let entries = st
                .list_entries_for_sync_backfill(500, cfg.sync_sensitive_items)
                .unwrap_or_default();
            if let Ok(eng) = self.engine.lock() {
                for entry in &entries {
                    if let Some(payload) = eng.build_entry_payload(st, entry, cfg.sync_file_refs) {
                        let _ = eng.encrypt_and_enqueue_op(
                            st,
                            &entry.id.0,
                            &SyncOp::UpsertEntry(Box::new(payload)),
                        );
                    }
                }
            }
            let _ = st.set_sync_state(state_key, "1");
        });
    }

    pub fn on_local_entry_captured(&self, entry_id: &EntryId, settings: &AppSettings) {
        self.local_capture_seq.fetch_add(1, Ordering::AcqRel);
        if settings.translation.offline_only || !settings.sync.is_any_channel_enabled() {
            return;
        }
        let enqueued = self
            .service
            .with_storage_mut(|st| {
                let Ok(Some(entry)) = st.get_entry(entry_id) else {
                    return false;
                };
                if entry.is_sensitive && !settings.sync.sync_sensitive_items {
                    return false;
                }
                let Ok(eng) = self.engine.lock() else {
                    return false;
                };
                let Some(payload) =
                    eng.build_entry_payload(st, &entry, settings.sync.sync_file_refs)
                else {
                    return false;
                };
                eng.encrypt_and_enqueue_op(st, &entry.id.0, &SyncOp::UpsertEntry(Box::new(payload)))
                    .is_ok()
            })
            .unwrap_or(false);
        if enqueued && settings.sync.lan_enabled {
            let _ = self.push_outbox_to_lan_peers();
        }
    }

    pub fn on_local_flag_changed(
        &self,
        entry_id: &EntryId,
        field: SyncFlagKind,
        value: bool,
        settings: &AppSettings,
    ) {
        if settings.translation.offline_only || !settings.sync.is_any_channel_enabled() {
            return;
        }
        let _ = self.service.with_storage_mut(|st| {
            if let Ok(eng) = self.engine.lock() {
                let _ = eng.encrypt_and_enqueue_op(
                    st,
                    &entry_id.0,
                    &SyncOp::SetEntryFlag {
                        entry_id: entry_id.0.clone(),
                        field: field.to_entry_flag(),
                        value,
                    },
                );
            }
        });
        if settings.sync.lan_enabled {
            let _ = self.push_outbox_to_lan_peers();
        }
    }

    pub fn on_local_global_delete(&self, entry_id: &EntryId, settings: &AppSettings) {
        let now = Utc::now();
        let _ = self.service.with_storage_mut(|st| {
            if let Ok(eng) = self.engine.lock() {
                if let Ok(clock) =
                    st.next_logical_clock(&eng.identity().device_id, now.timestamp_millis())
                {
                    let _ = st.record_tombstone(&entry_id.0, "entry", &clock, now);
                }
                if !settings.translation.offline_only && settings.sync.is_any_channel_enabled() {
                    let _ = eng.encrypt_and_enqueue_op(
                        st,
                        &entry_id.0,
                        &SyncOp::DeleteEntryGlobal {
                            entry_id: entry_id.0.clone(),
                        },
                    );
                }
            }
        });
        if !settings.translation.offline_only && settings.sync.lan_enabled {
            let _ = self.push_outbox_to_lan_peers();
        }
    }

    pub fn offer_file_to_peer(
        &self,
        file_path: &Path,
        cfg: &SyncSettings,
    ) -> Result<String, SyncError> {
        if !cfg.file_transfer_enabled {
            return Err(SyncError::FileTransfer("file transfer is disabled".into()));
        }
        let meta = std::fs::metadata(file_path)?;
        let max_bytes = u64::from(cfg.file_transfer_max_mb) * 1024 * 1024;
        if meta.len() > max_bytes {
            return Err(SyncError::FileTransfer(format!(
                "file exceeds configured limit ({} MiB)",
                cfg.file_transfer_max_mb
            )));
        }
        let raw_name = file_path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| SyncError::FileTransfer("invalid file name".into()))?;
        let safe_name = validate_safe_filename(raw_name)?;
        let sha = sha256_file_hex(file_path)?;
        let transfer_id = Uuid::now_v7().to_string();
        let now = Utc::now();
        self.service
            .with_storage_mut(|st| -> Result<(), SyncError> {
                st.upsert_file_transfer(&FileTransferRecord {
                    transfer_id: transfer_id.clone(),
                    direction: "outgoing".to_string(),
                    peer_device_id: "all-paired".to_string(),
                    file_name: safe_name.clone(),
                    byte_size: meta.len(),
                    sha256: sha.clone(),
                    local_path: Some(file_path.to_string_lossy().to_string()),
                    status: "pending_confirm".to_string(),
                    error_msg: None,
                    created_at: now,
                })?;
                let eng = self
                    .engine
                    .lock()
                    .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                eng.encrypt_and_enqueue_op(
                    st,
                    &transfer_id,
                    &SyncOp::FileTransferOffer {
                        transfer_id: transfer_id.clone(),
                        file_name: safe_name,
                        byte_size: meta.len(),
                        sha256: sha,
                    },
                )?;
                Ok(())
            })
            .map_err(|e| SyncError::Network(e.to_string()))??;
        if cfg.lan_enabled {
            let _ = self.push_outbox_to_lan_peers();
        }
        (self.on_wake)();
        Ok(transfer_id)
    }

    fn my_identity_and_name(&self) -> Result<(snipark_sync::DeviceIdentity, String), SyncError> {
        let eng = self
            .engine
            .lock()
            .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
        let json = eng.identity().to_keyring_json()?;
        let id = snipark_sync::DeviceIdentity::from_keyring_json(&json)?;
        Ok((id, eng.display_name().to_string()))
    }

    fn resolve_peer_addr(&self, peer_device_id: &str) -> Option<SocketAddr> {
        if let Ok(rt) = self.runtime.lock()
            && let Some(lan) = rt.lan_server.as_ref()
            && let Some(disc) = lan
                .discovered_peers()
                .into_iter()
                .find(|p| p.device_id == peer_device_id)
        {
            return Some(disc.addr);
        }
        self.service
            .with_storage(|st| st.get_sync_peer(peer_device_id))
            .ok()
            .and_then(|r| r.ok())
            .flatten()
            .and_then(|p| p.last_addr)
            .and_then(|s| s.parse::<SocketAddr>().ok())
    }

    pub fn accept_incoming_transfer(
        &self,
        transfer_id: &str,
        cfg: &SyncSettings,
    ) -> Result<PathBuf, SyncError> {
        if !cfg.file_transfer_enabled {
            return Err(SyncError::FileTransfer("file transfer is disabled".into()));
        }
        let offline = self.runtime.lock().map(|r| r.offline_only).unwrap_or(true);
        if offline {
            return Err(SyncError::FileTransfer("offline mode is enabled".into()));
        }
        let rec = self
            .service
            .with_storage(|st| st.get_file_transfer(transfer_id))
            .map_err(|e| SyncError::Network(e.to_string()))??
            .ok_or_else(|| SyncError::FileTransfer("transfer not found".into()))?;
        if rec.direction != "incoming" {
            return Err(SyncError::FileTransfer("transfer is not incoming".into()));
        }
        let max_bytes = u64::from(cfg.file_transfer_max_mb) * 1024 * 1024;
        let save_dir = resolve_transfer_save_dir(cfg);
        let addr = self.resolve_peer_addr(&rec.peer_device_id).ok_or_else(|| {
            SyncError::FileTransfer("sender device is not reachable on LAN".into())
        })?;
        let (my_id, my_name) = self.my_identity_and_name()?;
        let mut ch = connect_authenticated(addr, &my_id, &my_name)?;
        let res = recv_file_from_channel(
            &mut ch,
            &rec.transfer_id,
            &rec.sha256,
            rec.byte_size,
            &save_dir,
            max_bytes,
        );
        let _ = self.service.with_storage_mut(|st| {
            let mut updated = rec;
            match &res {
                Ok(dest) => {
                    updated.status = "completed".to_string();
                    updated.local_path = Some(dest.to_string_lossy().to_string());
                    updated.error_msg = None;
                }
                Err(err) => {
                    updated.status = "failed".to_string();
                    updated.error_msg = Some(err.to_string());
                }
            }
            st.upsert_file_transfer(&updated)
        });
        (self.on_wake)();
        res
    }

    pub fn reject_incoming_transfer(&self, transfer_id: &str) -> Result<(), SyncError> {
        let peer_id_opt = self
            .service
            .with_storage_mut(|st| {
                let Some(mut rec) = st.get_file_transfer(transfer_id)? else {
                    return Ok::<_, snipark_storage::StorageError>(None);
                };
                rec.status = "rejected".to_string();
                let pid = rec.peer_device_id.clone();
                st.upsert_file_transfer(&rec)?;
                Ok(Some(pid))
            })
            .map_err(|e| SyncError::Network(e.to_string()))??;

        let (offline, lan_enabled) = self
            .runtime
            .lock()
            .map(|r| (r.offline_only, r.latest_settings.lan_enabled))
            .unwrap_or((true, false));
        if !offline
            && lan_enabled
            && let Some(pid) = peer_id_opt
            && let Some(addr) = self.resolve_peer_addr(&pid)
            && let Ok((my_id, my_name)) = self.my_identity_and_name()
            && let Ok(mut ch) = connect_authenticated(addr, &my_id, &my_name)
        {
            let _ = ch.send_frame(&WireFrame::FileRejectNotice {
                transfer_id: transfer_id.to_string(),
            });
        }
        (self.on_wake)();
        Ok(())
    }

    /// Downloads a pending image attachment on demand (trying active LAN peers first, then
    /// configured remote storage), decrypts with its `key_epoch`, verifies SHA-256, and stores
    /// locally without modifying the OS clipboard.
    pub fn download_pending_attachment(
        &self,
        attachment_id: &str,
        cfg: &SyncSettings,
    ) -> Result<(), SyncError> {
        let offline = self.runtime.lock().map(|r| r.offline_only).unwrap_or(true);
        if offline {
            return Err(SyncError::Network("offline mode is enabled".into()));
        }
        let pending = self
            .service
            .with_storage(|st| st.get_pending_attachment(attachment_id))
            .map_err(|e| SyncError::Network(e.to_string()))??
            .ok_or_else(|| SyncError::FileTransfer("pending attachment not found".into()))?;
        let meta = SyncedImageMeta {
            attachment_id: pending.attachment_id.clone(),
            sha256: pending.sha256.clone(),
            byte_size: pending.byte_size,
            width: pending.width,
            height: pending.height,
            mime: pending.mime.clone(),
            thumbnail_png_b64: pending.thumbnail_png_b64.clone(),
        };

        // 1) Try active LAN peers
        if cfg.lan_enabled
            && let Ok((my_id, my_name)) = self.my_identity_and_name()
        {
            let peers = self
                .service
                .with_storage(|st| st.list_sync_peers())
                .unwrap_or_else(|_| Ok(Vec::new()))
                .unwrap_or_default();
            for peer in peers.into_iter().filter(|p| p.status == PeerStatus::Active) {
                let Some(addr) = self.resolve_peer_addr(&peer.device_id) else {
                    continue;
                };
                if let Ok(mut ch) = connect_authenticated(addr, &my_id, &my_name)
                    && let Ok((key_epoch, blob)) = request_attachment_from_channel(
                        &mut ch,
                        &pending.attachment_id,
                        &pending.sha256,
                    )
                {
                    let res = self.service.with_storage_mut(|st| {
                        let eng = self
                            .engine
                            .lock()
                            .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                        eng.verify_and_store_attachment(st, &meta, key_epoch, &blob)
                    });
                    if matches!(res, Ok(Ok(_))) {
                        self.remote_dirty.store(true, Ordering::Release);
                        (self.on_wake)();
                        return Ok(());
                    }
                }
            }
        }

        // 2) Remote backend fallback (WebDAV / Self-Hosted)
        let secrets = self.service.secret_store();
        let blob_opt = match cfg.remote_mode {
            RemoteSyncMode::WebDav => {
                let pw = secrets.get_secret(SYNC_WEBDAV_PASSWORD_ACCOUNT)?;
                let client = WebDavClient::new(
                    cfg.webdav_url.clone(),
                    cfg.webdav_folder.clone(),
                    cfg.webdav_username.clone(),
                    pw,
                )?;
                Some(client.get_attachment(&pending.sha256)?)
            }
            RemoteSyncMode::SelfHosted => {
                let token = secrets.get_secret(SYNC_SERVER_TOKEN_ACCOUNT)?;
                let client = SelfHostedClient::new(cfg.server_url.clone(), token)?;
                Some(client.get_attachment(&pending.sha256)?)
            }
            RemoteSyncMode::Disabled => None,
        };
        let blob = blob_opt
            .ok_or_else(|| SyncError::FileTransfer("attachment unavailable from peers".into()))?;
        let epochs: Vec<u64> = self
            .engine
            .lock()
            .map_err(|_| SyncError::Network("engine lock poisoned".into()))?
            .all_group_keys()
            .into_iter()
            .rev()
            .map(|k| k.epoch)
            .collect();
        let mut last_err = SyncError::FileTransfer("no matching key epoch for attachment".into());
        for epoch in epochs {
            let res = self.service.with_storage_mut(|st| {
                let eng = self
                    .engine
                    .lock()
                    .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                eng.verify_and_store_attachment(st, &meta, epoch, &blob)
            });
            match res {
                Ok(Ok(_)) => {
                    self.remote_dirty.store(true, Ordering::Release);
                    (self.on_wake)();
                    return Ok(());
                }
                Ok(Err(err)) => last_err = err,
                Err(err) => last_err = SyncError::Network(err.to_string()),
            }
        }
        Err(last_err)
    }

    fn push_outbox_to_lan_peers(&self) -> Result<usize, SyncError> {
        let (offline, lan_enabled) = self
            .runtime
            .lock()
            .map(|r| (r.offline_only, r.latest_settings.lan_enabled))
            .unwrap_or((true, false));
        if offline || !lan_enabled {
            return Ok(0);
        }
        let peers = self
            .service
            .with_storage(|st| st.list_sync_peers())
            .map_err(|e| SyncError::Network(e.to_string()))??;
        let (my_id_json, my_name) = {
            let eng = self
                .engine
                .lock()
                .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
            (
                eng.identity().to_keyring_json()?,
                eng.display_name().to_string(),
            )
        };
        let my_id = snipark_sync::DeviceIdentity::from_keyring_json(&my_id_json)?;
        let mut sent = 0usize;
        for peer in peers.into_iter().filter(|p| p.status == PeerStatus::Active) {
            let Some(addr_s) = peer.last_addr else {
                continue;
            };
            let Ok(addr) = addr_s.parse::<SocketAddr>() else {
                continue;
            };
            let target = format!("lan:{}", peer.device_id);
            let recs = self
                .service
                .with_storage(|st| st.list_unacked_outbox_for_target(&target, 50))
                .map_err(|e| SyncError::Network(e.to_string()))??;
            if recs.is_empty() {
                continue;
            }
            let envelopes: Vec<snipark_sync::EncryptedEnvelope> = recs
                .iter()
                .filter_map(|r| serde_json::from_str(&r.envelope_json).ok())
                .collect();
            if envelopes.is_empty() {
                continue;
            }
            if let Ok(mut ch) = connect_authenticated(addr, &my_id, &my_name)
                && ch.send_frame(&WireFrame::SyncPush { envelopes }).is_ok()
                && let Ok(WireFrame::SyncAck { event_ids }) = ch.recv_frame()
                && !event_ids.is_empty()
            {
                sent += event_ids.len();
                let _ = self.service.with_storage_mut(|st| {
                    st.ack_outbox_for_target(&event_ids, &target, Utc::now())
                });
            }
        }
        if sent > 0
            && let Ok(mut rt) = self.runtime.lock()
        {
            rt.last_lan_sync_at = Some(Utc::now().to_rfc3339());
        }
        Ok(sent)
    }

    fn sync_remote_once(&self) -> Result<usize, SyncError> {
        let (cfg, offline, allow_sens) = self
            .runtime
            .lock()
            .map(|r| {
                (
                    r.latest_settings.clone(),
                    r.offline_only,
                    r.sync_sensitive_receive,
                )
            })
            .unwrap_or((SyncSettings::default(), true, false));
        if offline || cfg.remote_mode == RemoteSyncMode::Disabled {
            return Ok(0);
        }
        let secrets = self.service.secret_store();
        let mut applied_count = 0usize;
        match cfg.remote_mode {
            RemoteSyncMode::Disabled => return Ok(0),
            RemoteSyncMode::WebDav => {
                let pw = secrets.get_secret(SYNC_WEBDAV_PASSWORD_ACCOUNT)?;
                let client =
                    WebDavClient::new(cfg.webdav_url, cfg.webdav_folder, cfg.webdav_username, pw)?;
                let batch_opt = self
                    .service
                    .with_storage(|st| {
                        let eng = self
                            .engine
                            .lock()
                            .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                        eng.build_batch_from_outbox(st, "webdav", 50)
                    })
                    .map_err(|e| SyncError::Network(e.to_string()))??;
                if let Some((batch, ids)) = batch_opt {
                    client.push_batch(&batch)?;
                    let _ = self.service.with_storage_mut(|st| {
                        st.ack_outbox_for_target(&ids, "webdav", Utc::now())
                    });
                }
                for dev in client.list_device_folders()? {
                    for file in client.list_batches_for_device(&dev)? {
                        let batch_id = file.trim_end_matches(".enc.json");
                        let done = self
                            .service
                            .with_storage(|st| st.is_remote_batch_applied("webdav", batch_id))
                            .unwrap_or(Ok(false))
                            .unwrap_or(false);
                        if done {
                            continue;
                        }
                        let batch = client.fetch_batch(&dev, &file)?;
                        applied_count += self.apply_batch("webdav", &batch, allow_sens)?;
                    }
                }
            }
            RemoteSyncMode::SelfHosted => {
                let token = secrets.get_secret(SYNC_SERVER_TOKEN_ACCOUNT)?;
                let client = SelfHostedClient::new(cfg.server_url, token)?;
                let batch_opt = self
                    .service
                    .with_storage(|st| {
                        let eng = self
                            .engine
                            .lock()
                            .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                        eng.build_batch_from_outbox(st, "server", 50)
                    })
                    .map_err(|e| SyncError::Network(e.to_string()))??;
                if let Some((batch, ids)) = batch_opt {
                    let _ = client.push_batch(&batch)?;
                    let _ = self.service.with_storage_mut(|st| {
                        st.ack_outbox_for_target(&ids, "server", Utc::now())
                    });
                }
                let since: u64 = self
                    .service
                    .with_storage(|st| st.get_sync_state("server_cursor"))
                    .ok()
                    .and_then(|r| r.ok())
                    .flatten()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let pulled = client.pull_batches(since, 50)?;
                for rec in &pulled.batches {
                    applied_count += self.apply_batch("server", &rec.batch, allow_sens)?;
                }
                if pulled.next_cursor > since {
                    let _ = self.service.with_storage_mut(|st| {
                        st.set_sync_state("server_cursor", &pulled.next_cursor.to_string())
                    });
                }
            }
        }
        if let Ok(mut rt) = self.runtime.lock() {
            rt.last_remote_sync_at = Some(Utc::now().to_rfc3339());
            rt.last_error = None;
        }
        if applied_count > 0 {
            self.remote_dirty.store(true, Ordering::Release);
            (self.on_wake)();
        }
        Ok(applied_count)
    }

    fn apply_batch(
        &self,
        channel: &str,
        batch: &snipark_sync::SyncBatch,
        allow_sens: bool,
    ) -> Result<usize, SyncError> {
        let secrets = self.service.secret_store();
        let mut count = 0usize;
        for env in &batch.envelopes {
            let res = self.service.with_storage_mut(|st| {
                let mut eng = self
                    .engine
                    .lock()
                    .map_err(|_| SyncError::Network("engine lock poisoned".into()))?;
                eng.apply_incoming_envelope(st, secrets.as_ref(), env, channel, false, allow_sens)
            });
            if let Ok(Ok(ApplyOutcome::Applied { .. })) = res {
                count += 1;
            }
        }
        let _ = self.service.with_storage_mut(|st| {
            st.mark_remote_batch_applied(
                channel,
                &batch.batch_id,
                &batch.device_id,
                &batch.sha256,
                Utc::now(),
            )
        });
        Ok(count)
    }

    pub fn snapshot(&self) -> SyncUiSnapshot {
        let (device_id, display_name, fingerprint, active_epoch) = self
            .engine
            .lock()
            .map(|e| {
                (
                    e.identity().device_id.clone(),
                    e.display_name().to_string(),
                    e.identity().fingerprint.clone(),
                    e.active_epoch(),
                )
            })
            .unwrap_or_default();
        let recovery_key_exists = self
            .service
            .secret_store()
            .get_secret(SYNC_RECOVERY_KEY_ACCOUNT)
            .ok()
            .flatten()
            .is_some();
        let (
            lan_running,
            lan_bound_port,
            remote_running,
            remote_auth_paused,
            last_lan_sync_at,
            last_remote_sync_at,
            last_error,
            pairing_code,
            pairing_uri,
            pairing_remaining_secs,
            discovered_peers,
        ) = self
            .runtime
            .lock()
            .map(|rt| {
                let (code, uri, rem) = match rt.pairing.as_ref().filter(|s| s.is_active()) {
                    Some(s) => {
                        let port = rt
                            .lan_server
                            .as_ref()
                            .map(|l| l.bound_addr.port())
                            .unwrap_or(0);
                        (
                            Some(s.code().to_string()),
                            Some(format_pair_uri(
                                &format!("127.0.0.1:{port}"),
                                &device_id,
                                &fingerprint,
                                s.code(),
                            )),
                            s.remaining_secs(),
                        )
                    }
                    None => (None, None, 0),
                };
                (
                    rt.lan_server.is_some(),
                    rt.lan_server.as_ref().map(|s| s.bound_addr.port()),
                    rt.remote_thread.is_some(),
                    rt.remote_auth_paused,
                    rt.last_lan_sync_at.clone(),
                    rt.last_remote_sync_at.clone(),
                    rt.last_error.clone(),
                    code,
                    uri,
                    rem,
                    rt.lan_server
                        .as_ref()
                        .map(|s| s.discovered_peers())
                        .unwrap_or_default(),
                )
            })
            .unwrap_or_default();
        let (pending_outbox_count, paired_peers, pending_transfers, pending_attachments) = self
            .service
            .with_storage(|st| {
                (
                    st.count_pending_outbox().unwrap_or(0),
                    st.list_sync_peers().unwrap_or_default(),
                    st.list_file_transfers().unwrap_or_default(),
                    st.list_pending_attachments().unwrap_or_default(),
                )
            })
            .unwrap_or_default();
        SyncUiSnapshot {
            device_id,
            display_name,
            fingerprint,
            active_epoch,
            lan_running,
            lan_bound_port,
            remote_running,
            remote_auth_paused,
            pending_outbox_count,
            last_lan_sync_at,
            last_remote_sync_at,
            last_error,
            recovery_key_exists,
            pairing_code,
            pairing_uri,
            pairing_remaining_secs,
            discovered_peers,
            paired_peers,
            pending_transfers,
            pending_attachments,
        }
    }
}

fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Snipark Device".to_string())
}

fn resolve_transfer_save_dir(cfg: &SyncSettings) -> PathBuf {
    if let Some(dir) = cfg
        .file_transfer_save_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(dir);
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        return PathBuf::from(home).join("Downloads").join("Snipark");
    }
    std::env::temp_dir().join("Snipark")
}
