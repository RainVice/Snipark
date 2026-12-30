use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use hkdf::Hkdf;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519Secret};
use zeroize::Zeroizing;

use crate::crypto::{
    DeviceIdentity, KEY_LEN, WrappedGroupKey, aead_decrypt_binary, aead_encrypt_binary,
    compute_fingerprint_hex, decode_hex_32, fill_random,
};
use crate::error::SyncError;
use crate::pairing::PairingSession;
use crate::protocol::{EncryptedEnvelope, SYNC_PROTOCOL_VERSION};

pub const MDNS_SERVICE_TYPE: &str = "_snipark._tcp.local.";
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPeer {
    pub device_id: String,
    pub display_name: String,
    pub fingerprint: String,
    pub addr: SocketAddr,
    pub protocol_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum WireFrame {
    HandshakeHello {
        protocol_version: u32,
        device_id: String,
        display_name: String,
        signing_pubkey_hex: String,
        dh_pubkey_hex: String,
        ephemeral_dh_hex: String,
        nonce_hex: String,
    },
    HandshakeAuth {
        signature_hex: String,
    },
    PairRequest {
        code: String,
        sender_device_id: String,
        sender_display_name: String,
        sender_signing_pubkey_hex: String,
        sender_dh_pubkey_hex: String,
    },
    PairAccept {
        host_device_id: String,
        host_display_name: String,
        host_signing_pubkey_hex: String,
        host_dh_pubkey_hex: String,
        wrapped_group_key: WrappedGroupKey,
    },
    PairReject {
        reason: String,
    },
    SyncPush {
        envelopes: Vec<EncryptedEnvelope>,
    },
    SyncAck {
        event_ids: Vec<String>,
    },
    FileRequest {
        transfer_id: String,
    },
    FileMeta {
        transfer_id: String,
        file_name: String,
        byte_size: u64,
        sha256: String,
    },
    FileChunk {
        data_b64: String,
    },
    FileEnd,
    FileRejectNotice {
        transfer_id: String,
    },
    AttachmentRequest {
        attachment_id: String,
        sha256: String,
    },
    AttachmentData {
        attachment_id: String,
        sha256: String,
        key_epoch: u64,
        encrypted_b64: String,
    },
    Error {
        message: String,
    },
}

pub struct AuthenticatedChannel {
    stream: TcpStream,
    tx_key: Zeroizing<[u8; KEY_LEN]>,
    rx_key: Zeroizing<[u8; KEY_LEN]>,
    tx_seq: u64,
    rx_seq: u64,
    pub peer_device_id: String,
    pub peer_display_name: String,
    pub peer_signing_pubkey_hex: String,
    pub peer_dh_pubkey_hex: String,
    pub peer_fingerprint: String,
}

impl AuthenticatedChannel {
    pub fn send_frame(&mut self, frame: &WireFrame) -> Result<(), SyncError> {
        let plain = serde_json::to_vec(frame)?;
        let aad = self.tx_seq.to_be_bytes();
        let encrypted = aead_encrypt_binary(&self.tx_key, &plain, &aad)?;
        self.tx_seq = self.tx_seq.saturating_add(1);
        write_raw_frame(&mut self.stream, &encrypted)
    }

    pub fn recv_frame(&mut self) -> Result<WireFrame, SyncError> {
        let encrypted = read_raw_frame(&mut self.stream)?;
        let aad = self.rx_seq.to_be_bytes();
        let plain = aead_decrypt_binary(&self.rx_key, &encrypted, &aad)?;
        self.rx_seq = self.rx_seq.saturating_add(1);
        Ok(serde_json::from_slice(&plain)?)
    }
}

fn write_raw_frame(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), SyncError> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(SyncError::Network("outgoing frame exceeds 16 MiB".into()));
    }
    let len = (bytes.len() as u32).to_be_bytes();
    stream.write_all(&len)?;
    stream.write_all(bytes)?;
    stream.flush()?;
    Ok(())
}

fn read_raw_frame(stream: &mut TcpStream) -> Result<Vec<u8>, SyncError> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(SyncError::Network("invalid frame length".into()));
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    Ok(buf)
}

type SessionKeyPair = (Zeroizing<[u8; KEY_LEN]>, Zeroizing<[u8; KEY_LEN]>);

fn derive_session_keys(
    shared: &[u8; KEY_LEN],
    transcript_hash: &[u8],
    is_initiator: bool,
) -> Result<SessionKeyPair, SyncError> {
    let hk = Hkdf::<Sha256>::new(Some(transcript_hash), shared);
    let mut k_i2r = Zeroizing::new([0u8; KEY_LEN]);
    let mut k_r2i = Zeroizing::new([0u8; KEY_LEN]);
    hk.expand(b"snipark-lan-i2r-v1", &mut *k_i2r)
        .map_err(|e| SyncError::Crypto(e.to_string()))?;
    hk.expand(b"snipark-lan-r2i-v1", &mut *k_r2i)
        .map_err(|e| SyncError::Crypto(e.to_string()))?;
    if is_initiator {
        Ok((k_i2r, k_r2i))
    } else {
        Ok((k_r2i, k_i2r))
    }
}

fn transcript_digest(a: &[u8], b: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"snipark-lan-handshake-v1:");
    h.update((a.len() as u32).to_be_bytes());
    h.update(a);
    h.update((b.len() as u32).to_be_bytes());
    h.update(b);
    h.finalize().into()
}

/// Initiates a mutually authenticated encrypted TCP channel with a peer.
pub fn connect_authenticated(
    addr: SocketAddr,
    identity: &DeviceIdentity,
    display_name: &str,
) -> Result<AuthenticatedChannel, SyncError> {
    let mut stream = TcpStream::connect_timeout(&addr, IO_TIMEOUT)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;

    let mut eph_bytes = Zeroizing::new([0u8; KEY_LEN]);
    fill_random(&mut *eph_bytes)?;
    let eph_secret = X25519Secret::from(*eph_bytes);
    let eph_pub = X25519PublicKey::from(&eph_secret).to_bytes();
    let mut nonce = [0u8; 16];
    fill_random(&mut nonce)?;

    let hello_c = WireFrame::HandshakeHello {
        protocol_version: SYNC_PROTOCOL_VERSION,
        device_id: identity.device_id.clone(),
        display_name: display_name.to_string(),
        signing_pubkey_hex: identity.signing_pubkey_hex(),
        dh_pubkey_hex: identity.dh_pubkey_hex(),
        ephemeral_dh_hex: hex::encode(eph_pub),
        nonce_hex: hex::encode(nonce),
    };
    let hello_c_bytes = serde_json::to_vec(&hello_c)?;
    write_raw_frame(&mut stream, &hello_c_bytes)?;

    let hello_s_bytes = read_raw_frame(&mut stream)?;
    let WireFrame::HandshakeHello {
        protocol_version,
        device_id: peer_id,
        display_name: peer_name,
        signing_pubkey_hex: peer_sign_hex,
        dh_pubkey_hex: peer_dh_hex,
        ephemeral_dh_hex: peer_eph_hex,
        ..
    } = serde_json::from_slice(&hello_s_bytes)?
    else {
        return Err(SyncError::Network("expected server HandshakeHello".into()));
    };
    if protocol_version != SYNC_PROTOCOL_VERSION {
        return Err(SyncError::UnsupportedProtocolVersion {
            found: protocol_version,
            expected: SYNC_PROTOCOL_VERSION,
        });
    }

    let peer_sign = decode_hex_32(&peer_sign_hex)?;
    let peer_dh = decode_hex_32(&peer_dh_hex)?;
    let peer_eph = decode_hex_32(&peer_eph_hex)?;
    let shared = eph_secret.diffie_hellman(&X25519PublicKey::from(peer_eph));
    if !shared.was_contributory() {
        return Err(SyncError::Crypto(
            "non-contributory ephemeral X25519".into(),
        ));
    }
    let transcript = transcript_digest(&hello_c_bytes, &hello_s_bytes);
    let my_sig = identity.sign(&transcript);
    let auth_c = serde_json::to_vec(&WireFrame::HandshakeAuth {
        signature_hex: hex::encode(my_sig),
    })?;
    write_raw_frame(&mut stream, &auth_c)?;

    let auth_s_bytes = read_raw_frame(&mut stream)?;
    let WireFrame::HandshakeAuth { signature_hex } = serde_json::from_slice(&auth_s_bytes)? else {
        return Err(SyncError::Network("expected server HandshakeAuth".into()));
    };
    let peer_sig: [u8; 64] = hex::decode(signature_hex)
        .map_err(|e| SyncError::Crypto(e.to_string()))?
        .try_into()
        .map_err(|_| SyncError::Crypto("invalid Ed25519 signature length".into()))?;
    DeviceIdentity::verify_peer(&peer_sign, &transcript, &peer_sig)?;

    let (tx_key, rx_key) = derive_session_keys(shared.as_bytes(), &transcript, true)?;
    let peer_fingerprint = compute_fingerprint_hex(&peer_sign, &peer_dh);
    Ok(AuthenticatedChannel {
        stream,
        tx_key,
        rx_key,
        tx_seq: 0,
        rx_seq: 0,
        peer_device_id: peer_id,
        peer_display_name: peer_name,
        peer_signing_pubkey_hex: peer_sign_hex,
        peer_dh_pubkey_hex: peer_dh_hex,
        peer_fingerprint,
    })
}

/// Accepts and authenticates an incoming peer TCP connection.
pub fn accept_authenticated(
    mut stream: TcpStream,
    identity: &DeviceIdentity,
    display_name: &str,
) -> Result<AuthenticatedChannel, SyncError> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;

    let hello_c_bytes = read_raw_frame(&mut stream)?;
    let WireFrame::HandshakeHello {
        protocol_version,
        device_id: peer_id,
        display_name: peer_name,
        signing_pubkey_hex: peer_sign_hex,
        dh_pubkey_hex: peer_dh_hex,
        ephemeral_dh_hex: peer_eph_hex,
        ..
    } = serde_json::from_slice(&hello_c_bytes)?
    else {
        return Err(SyncError::Network("expected client HandshakeHello".into()));
    };
    if protocol_version != SYNC_PROTOCOL_VERSION {
        return Err(SyncError::UnsupportedProtocolVersion {
            found: protocol_version,
            expected: SYNC_PROTOCOL_VERSION,
        });
    }

    let mut eph_bytes = Zeroizing::new([0u8; KEY_LEN]);
    fill_random(&mut *eph_bytes)?;
    let eph_secret = X25519Secret::from(*eph_bytes);
    let eph_pub = X25519PublicKey::from(&eph_secret).to_bytes();
    let mut nonce = [0u8; 16];
    fill_random(&mut nonce)?;

    let hello_s = WireFrame::HandshakeHello {
        protocol_version: SYNC_PROTOCOL_VERSION,
        device_id: identity.device_id.clone(),
        display_name: display_name.to_string(),
        signing_pubkey_hex: identity.signing_pubkey_hex(),
        dh_pubkey_hex: identity.dh_pubkey_hex(),
        ephemeral_dh_hex: hex::encode(eph_pub),
        nonce_hex: hex::encode(nonce),
    };
    let hello_s_bytes = serde_json::to_vec(&hello_s)?;
    write_raw_frame(&mut stream, &hello_s_bytes)?;

    let peer_sign = decode_hex_32(&peer_sign_hex)?;
    let peer_dh = decode_hex_32(&peer_dh_hex)?;
    let peer_eph = decode_hex_32(&peer_eph_hex)?;
    let shared = eph_secret.diffie_hellman(&X25519PublicKey::from(peer_eph));
    if !shared.was_contributory() {
        return Err(SyncError::Crypto(
            "non-contributory ephemeral X25519".into(),
        ));
    }
    let transcript = transcript_digest(&hello_c_bytes, &hello_s_bytes);

    let auth_c_bytes = read_raw_frame(&mut stream)?;
    let WireFrame::HandshakeAuth { signature_hex } = serde_json::from_slice(&auth_c_bytes)? else {
        return Err(SyncError::Network("expected client HandshakeAuth".into()));
    };
    let peer_sig: [u8; 64] = hex::decode(signature_hex)
        .map_err(|e| SyncError::Crypto(e.to_string()))?
        .try_into()
        .map_err(|_| SyncError::Crypto("invalid Ed25519 signature length".into()))?;
    DeviceIdentity::verify_peer(&peer_sign, &transcript, &peer_sig)?;

    let my_sig = identity.sign(&transcript);
    let auth_s = serde_json::to_vec(&WireFrame::HandshakeAuth {
        signature_hex: hex::encode(my_sig),
    })?;
    write_raw_frame(&mut stream, &auth_s)?;

    let (tx_key, rx_key) = derive_session_keys(shared.as_bytes(), &transcript, false)?;
    let peer_fingerprint = compute_fingerprint_hex(&peer_sign, &peer_dh);
    Ok(AuthenticatedChannel {
        stream,
        tx_key,
        rx_key,
        tx_seq: 0,
        rx_seq: 0,
        peer_device_id: peer_id,
        peer_display_name: peer_name,
        peer_signing_pubkey_hex: peer_sign_hex,
        peer_dh_pubkey_hex: peer_dh_hex,
        peer_fingerprint,
    })
}

/// Starts the LAN sync server and optional mDNS discovery with instant socket release on `stop()`.
pub fn start_lan_server(
    bind_addr: SocketAddr,
    identity: Arc<DeviceIdentity>,
    display_name: String,
    enable_mdns: bool,
    on_channel: Arc<dyn Fn(AuthenticatedChannel, SocketAddr) + Send + Sync + 'static>,
) -> Result<LanServerHandle, SyncError> {
    let listener = TcpListener::bind(bind_addr)?;
    listener.set_nonblocking(true)?;
    let bound_addr = listener.local_addr()?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let discovered = Arc::new(Mutex::new(HashMap::new()));
    let mut threads = Vec::new();

    let stop_accept = stop_flag.clone();
    let id_accept = identity.clone();
    let name_accept = display_name.clone();
    threads.push(thread::spawn(move || {
        while !stop_accept.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, peer_addr)) => {
                    let _ = stream.set_nonblocking(false);
                    let id_c = id_accept.clone();
                    let name_c = name_accept.clone();
                    let cb = on_channel.clone();
                    thread::spawn(move || {
                        if let Ok(ch) = accept_authenticated(stream, &id_c, &name_c) {
                            cb(ch, peer_addr);
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(30));
                }
                Err(_) => {
                    if stop_accept.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(40));
                }
            }
        }
        drop(listener);
    }));

    let (mdns, service_fullname) = if enable_mdns {
        match ServiceDaemon::new() {
            Ok(daemon) => {
                let compact = identity.device_id.replace('-', "");
                let instance_name = format!("snipark-{}", &compact[..8.min(compact.len())]);
                let host_name = format!("{instance_name}.local.");
                let props = [
                    ("id", identity.device_id.as_str()),
                    ("name", display_name.as_str()),
                    ("fp", identity.fingerprint.as_str()),
                    ("proto", "1"),
                ];
                let fullname = ServiceInfo::new(
                    MDNS_SERVICE_TYPE,
                    &instance_name,
                    &host_name,
                    "",
                    bound_addr.port(),
                    &props[..],
                )
                .ok()
                .map(|info| info.enable_addr_auto())
                .and_then(|info| {
                    let full = info.get_fullname().to_string();
                    daemon.register(info).ok().map(|()| full)
                });
                if let Ok(rx) = daemon.browse(MDNS_SERVICE_TYPE) {
                    let stop_mdns = stop_flag.clone();
                    let disc_map = discovered.clone();
                    let self_id = identity.device_id.clone();
                    threads.push(thread::spawn(move || {
                        while !stop_mdns.load(Ordering::Acquire) {
                            match rx.recv_timeout(Duration::from_millis(120)) {
                                Ok(ServiceEvent::ServiceResolved(info)) => {
                                    let Some(id) = info.get_property_val_str("id") else {
                                        continue;
                                    };
                                    if id == self_id {
                                        continue;
                                    }
                                    let proto = info
                                        .get_property_val_str("proto")
                                        .and_then(|v| v.parse::<u32>().ok())
                                        .unwrap_or(0);
                                    if proto != SYNC_PROTOCOL_VERSION {
                                        continue;
                                    }
                                    let name = info
                                        .get_property_val_str("name")
                                        .unwrap_or("Unknown")
                                        .to_string();
                                    let fp =
                                        info.get_property_val_str("fp").unwrap_or("").to_string();
                                    if let Some(ip) = info.get_addresses_v4().into_iter().next() {
                                        let addr = SocketAddr::from((ip, info.get_port()));
                                        if let Ok(mut map) = disc_map.lock() {
                                            map.insert(
                                                id.to_string(),
                                                DiscoveredPeer {
                                                    device_id: id.to_string(),
                                                    display_name: name,
                                                    fingerprint: fp,
                                                    addr,
                                                    protocol_version: proto,
                                                },
                                            );
                                        }
                                    }
                                }
                                Ok(ServiceEvent::ServiceRemoved(_, full)) => {
                                    if let Ok(mut map) = disc_map.lock() {
                                        map.retain(|k, _| {
                                            let compact_k = k.replace('-', "");
                                            !full.contains(&compact_k[..8.min(compact_k.len())])
                                        });
                                    }
                                }
                                Err(_) => {}
                                _ => {}
                            }
                        }
                    }));
                }
                (Some(daemon), fullname)
            }
            Err(err) => {
                tracing::warn!("mDNS daemon unavailable: {err}");
                (None, None)
            }
        }
    } else {
        (None, None)
    };

    Ok(LanServerHandle {
        stop_flag,
        bound_addr,
        discovered,
        mdns,
        service_fullname,
        threads,
    })
}

pub struct LanServerHandle {
    stop_flag: Arc<AtomicBool>,
    pub bound_addr: SocketAddr,
    discovered: Arc<Mutex<HashMap<String, DiscoveredPeer>>>,
    mdns: Option<ServiceDaemon>,
    service_fullname: Option<String>,
    threads: Vec<JoinHandle<()>>,
}

impl LanServerHandle {
    pub fn discovered_peers(&self) -> Vec<DiscoveredPeer> {
        self.discovered
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn stop(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(daemon) = self.mdns.take() {
            if let Some(full) = self.service_fullname.take() {
                let _ = daemon.unregister(&full);
            }
            let _ = daemon.shutdown();
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for LanServerHandle {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Validates a pairing request against an active `PairingSession`, returning `PairAccept`
/// or `PairReject` without exposing internal state.
pub fn handle_pair_request(
    session: &mut PairingSession,
    channel: &AuthenticatedChannel,
    submitted_code: &str,
    host_identity: &DeviceIdentity,
    host_display_name: &str,
    active_group_key: &crate::crypto::GroupKey,
) -> WireFrame {
    if let Err(err) = session.verify_and_consume(submitted_code) {
        return WireFrame::PairReject {
            reason: err.to_string(),
        };
    }
    let peer_dh = match decode_hex_32(&channel.peer_dh_pubkey_hex) {
        Ok(k) => k,
        Err(err) => {
            return WireFrame::PairReject {
                reason: err.to_string(),
            };
        }
    };
    let wrapped = match crate::crypto::wrap_group_key_for_peer(
        host_identity,
        &channel.peer_device_id,
        &peer_dh,
        active_group_key,
    ) {
        Ok(w) => w,
        Err(err) => {
            return WireFrame::PairReject {
                reason: err.to_string(),
            };
        }
    };
    WireFrame::PairAccept {
        host_device_id: host_identity.device_id.clone(),
        host_display_name: host_display_name.to_string(),
        host_signing_pubkey_hex: host_identity.signing_pubkey_hex(),
        host_dh_pubkey_hex: host_identity.dh_pubkey_hex(),
        wrapped_group_key: wrapped,
    }
}

pub const MAX_FILE_CHUNK_BYTES: usize = 256 * 1024;
pub const MAX_INLINE_ATT_BYTES: u64 = 10 * 1024 * 1024;

/// Streams a local file over an authenticated LAN channel in 256 KiB base64 chunks.
/// Verifies `max_bytes` and SHA-256 before transmitting any chunk.
pub fn send_file_over_channel(
    channel: &mut AuthenticatedChannel,
    transfer_id: &str,
    file_name: &str,
    file_path: &std::path::Path,
    expected_sha256: &str,
    max_bytes: u64,
) -> Result<(), SyncError> {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64;

    let meta = std::fs::metadata(file_path)?;
    if meta.len() > max_bytes {
        return Err(SyncError::FileTransfer(format!(
            "file exceeds max size ({} > {max_bytes} bytes)",
            meta.len()
        )));
    }
    let mut file = std::fs::File::open(file_path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; MAX_FILE_CHUNK_BYTES];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual_sha = hex::encode(hasher.finalize());
    if !actual_sha.eq_ignore_ascii_case(expected_sha256) {
        return Err(SyncError::IntegrityMismatch {
            expected: expected_sha256.to_string(),
            actual: actual_sha,
        });
    }

    channel.send_frame(&WireFrame::FileMeta {
        transfer_id: transfer_id.to_string(),
        file_name: file_name.to_string(),
        byte_size: meta.len(),
        sha256: actual_sha,
    })?;

    let mut file = std::fs::File::open(file_path)?;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        channel.send_frame(&WireFrame::FileChunk {
            data_b64: B64.encode(&buf[..n]),
        })?;
    }
    channel.send_frame(&WireFrame::FileEnd)?;
    Ok(())
}

struct ChannelChunkReader<'a> {
    channel: &'a mut AuthenticatedChannel,
    buf: Vec<u8>,
    pos: usize,
    done: bool,
}

impl Read for ChannelChunkReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD as B64;

        while self.pos >= self.buf.len() {
            if self.done {
                return Ok(0);
            }
            match self.channel.recv_frame() {
                Ok(WireFrame::FileChunk { data_b64 }) => {
                    let bytes = B64
                        .decode(data_b64)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                    self.buf = bytes;
                    self.pos = 0;
                }
                Ok(WireFrame::FileEnd) => {
                    self.done = true;
                    return Ok(0);
                }
                Ok(WireFrame::Error { message }) => {
                    return Err(std::io::Error::other(message));
                }
                Ok(_) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "unexpected frame during file transfer",
                    ));
                }
                Err(e) => return Err(std::io::Error::other(e.to_string())),
            }
        }
        let avail = &self.buf[self.pos..];
        let to_copy = avail.len().min(out.len());
        out[..to_copy].copy_from_slice(&avail[..to_copy]);
        self.pos += to_copy;
        Ok(to_copy)
    }
}

/// Requests a offered file from an authenticated LAN peer and saves it atomically via
/// `save_verified_file_atomic` (verifying name, size limit, SHA-256, and refusing overwrite).
pub fn recv_file_from_channel(
    channel: &mut AuthenticatedChannel,
    transfer_id: &str,
    expected_sha256: &str,
    expected_size: u64,
    save_dir: &std::path::Path,
    max_bytes: u64,
) -> Result<std::path::PathBuf, SyncError> {
    if expected_size > max_bytes {
        return Err(SyncError::FileTransfer(format!(
            "file exceeds max size ({expected_size} > {max_bytes} bytes)"
        )));
    }
    channel.send_frame(&WireFrame::FileRequest {
        transfer_id: transfer_id.to_string(),
    })?;
    let (file_name, byte_size, sha256) = match channel.recv_frame()? {
        WireFrame::FileMeta {
            transfer_id: meta_id,
            file_name,
            byte_size,
            sha256,
        } => {
            if meta_id != transfer_id {
                return Err(SyncError::FileTransfer("transfer id mismatch".into()));
            }
            if byte_size != expected_size || !sha256.eq_ignore_ascii_case(expected_sha256) {
                return Err(SyncError::IntegrityMismatch {
                    expected: expected_sha256.to_string(),
                    actual: sha256,
                });
            }
            (file_name, byte_size, sha256)
        }
        WireFrame::Error { message } => return Err(SyncError::FileTransfer(message)),
        _ => return Err(SyncError::FileTransfer("expected FileMeta frame".into())),
    };
    let reader = ChannelChunkReader {
        channel,
        buf: Vec::new(),
        pos: 0,
        done: false,
    };
    crate::transfer::save_verified_file_atomic(
        save_dir, &file_name, max_bytes, &sha256, byte_size, reader,
    )
}

/// Computes lowercase hex SHA-256 of a local file by streaming chunks.
pub fn sha256_file_hex(path: &std::path::Path) -> Result<String, SyncError> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Sends a sealed attachment payload over an authenticated LAN channel.
pub fn send_attachment_over_channel(
    channel: &mut AuthenticatedChannel,
    attachment_id: String,
    sha256: String,
    key_epoch: u64,
    sealed_bytes: &[u8],
) -> Result<(), SyncError> {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64;

    channel.send_frame(&WireFrame::AttachmentData {
        attachment_id,
        sha256,
        key_epoch,
        encrypted_b64: B64.encode(sealed_bytes),
    })
}

/// Requests a sealed attachment from an authenticated LAN peer and returns `(key_epoch, sealed_bytes)`.
pub fn request_attachment_from_channel(
    channel: &mut AuthenticatedChannel,
    attachment_id: &str,
    sha256: &str,
) -> Result<(u64, Vec<u8>), SyncError> {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64;

    channel.send_frame(&WireFrame::AttachmentRequest {
        attachment_id: attachment_id.to_string(),
        sha256: sha256.to_string(),
    })?;
    match channel.recv_frame()? {
        WireFrame::AttachmentData {
            key_epoch,
            encrypted_b64,
            ..
        } => {
            let bytes = B64
                .decode(encrypted_b64)
                .map_err(|e| SyncError::Crypto(format!("invalid attachment base64: {e}")))?;
            Ok((key_epoch, bytes))
        }
        WireFrame::Error { message } => Err(SyncError::FileTransfer(message)),
        _ => Err(SyncError::FileTransfer(
            "expected AttachmentData frame".into(),
        )),
    }
}
