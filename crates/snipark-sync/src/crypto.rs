use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519Secret};
use zeroize::{Zeroize, Zeroizing};

use crate::error::SyncError;
use crate::protocol::{EncryptedEnvelope, SYNC_PROTOCOL_VERSION};

pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;

pub fn fill_random(dest: &mut [u8]) -> Result<(), SyncError> {
    getrandom::fill(dest).map_err(|e| SyncError::Crypto(format!("CSPRNG failed: {e}")))
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

pub fn compute_fingerprint_hex(signing_pub: &[u8; 32], dh_pub: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"snipark-device-fp-v1:");
    hasher.update(signing_pub);
    hasher.update(dh_pub);
    let digest = hasher.finalize();
    let hex_str = hex::encode_upper(&digest[..8]);
    // Grouped XXXX-XXXX-XXXX-XXXX for readable visual verification.
    format!(
        "{}-{}-{}-{}",
        &hex_str[0..4],
        &hex_str[4..8],
        &hex_str[8..12],
        &hex_str[12..16]
    )
}

#[derive(Serialize, Deserialize)]
struct StoredIdentityJson {
    device_id: String,
    signing_secret_b64: String,
    dh_secret_b64: String,
}

/// Long-term local device identity holding Ed25519 signing and X25519 key-agreement keys.
/// Secret material is zeroized on drop and persisted solely inside OS keyring.
pub struct DeviceIdentity {
    pub device_id: String,
    signing_secret: Zeroizing<[u8; KEY_LEN]>,
    pub signing_public: [u8; KEY_LEN],
    dh_secret: Zeroizing<[u8; KEY_LEN]>,
    pub dh_public: [u8; KEY_LEN],
    pub fingerprint: String,
}

impl DeviceIdentity {
    pub fn generate() -> Result<Self, SyncError> {
        let mut signing_bytes = Zeroizing::new([0u8; KEY_LEN]);
        let mut dh_bytes = Zeroizing::new([0u8; KEY_LEN]);
        fill_random(&mut *signing_bytes)?;
        fill_random(&mut *dh_bytes)?;
        Ok(Self::from_secrets(
            Uuid::now_v7().to_string(),
            signing_bytes,
            dh_bytes,
        ))
    }

    fn from_secrets(
        device_id: String,
        signing_secret: Zeroizing<[u8; KEY_LEN]>,
        dh_secret: Zeroizing<[u8; KEY_LEN]>,
    ) -> Self {
        let signing_key = SigningKey::from_bytes(&signing_secret);
        let signing_public = signing_key.verifying_key().to_bytes();
        let dh_key = X25519Secret::from(*dh_secret);
        let dh_public = X25519PublicKey::from(&dh_key).to_bytes();
        let fingerprint = compute_fingerprint_hex(&signing_public, &dh_public);
        Self {
            device_id,
            signing_secret,
            signing_public,
            dh_secret,
            dh_public,
            fingerprint,
        }
    }

    pub fn signing_pubkey_hex(&self) -> String {
        hex::encode(self.signing_public)
    }

    pub fn dh_pubkey_hex(&self) -> String {
        hex::encode(self.dh_public)
    }

    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        let sk = SigningKey::from_bytes(&self.signing_secret);
        sk.sign(msg).to_bytes()
    }

    pub fn verify_peer(
        signing_public: &[u8; KEY_LEN],
        msg: &[u8],
        sig_bytes: &[u8; 64],
    ) -> Result<(), SyncError> {
        let vk = VerifyingKey::from_bytes(signing_public)
            .map_err(|e| SyncError::Crypto(format!("invalid Ed25519 pubkey: {e}")))?;
        let sig = Signature::from_bytes(sig_bytes);
        vk.verify(msg, &sig)
            .map_err(|_| SyncError::Crypto("Ed25519 signature verification failed".into()))
    }

    pub fn dh_shared_secret(
        &self,
        peer_dh_public: &[u8; KEY_LEN],
    ) -> Result<Zeroizing<[u8; KEY_LEN]>, SyncError> {
        let sk = X25519Secret::from(*self.dh_secret);
        let pk = X25519PublicKey::from(*peer_dh_public);
        let shared = sk.diffie_hellman(&pk);
        if !shared.was_contributory() {
            return Err(SyncError::Crypto(
                "non-contributory X25519 public key".into(),
            ));
        }
        Ok(Zeroizing::new(*shared.as_bytes()))
    }

    pub fn to_keyring_json(&self) -> Result<String, SyncError> {
        let payload = StoredIdentityJson {
            device_id: self.device_id.clone(),
            signing_secret_b64: B64.encode(*self.signing_secret),
            dh_secret_b64: B64.encode(*self.dh_secret),
        };
        Ok(serde_json::to_string(&payload)?)
    }

    pub fn from_keyring_json(raw: &str) -> Result<Self, SyncError> {
        let parsed: StoredIdentityJson = serde_json::from_str(raw)?;
        let signing_vec = Zeroizing::new(
            B64.decode(parsed.signing_secret_b64.as_bytes())
                .map_err(|e| SyncError::Crypto(format!("invalid signing key b64: {e}")))?,
        );
        let dh_vec = Zeroizing::new(
            B64.decode(parsed.dh_secret_b64.as_bytes())
                .map_err(|e| SyncError::Crypto(format!("invalid dh key b64: {e}")))?,
        );
        let mut signing_arr = Zeroizing::new([0u8; KEY_LEN]);
        let mut dh_arr = Zeroizing::new([0u8; KEY_LEN]);
        if signing_vec.len() != KEY_LEN || dh_vec.len() != KEY_LEN {
            return Err(SyncError::Crypto(
                "invalid stored identity key length".into(),
            ));
        }
        signing_arr.copy_from_slice(&signing_vec);
        dh_arr.copy_from_slice(&dh_vec);
        Ok(Self::from_secrets(parsed.device_id, signing_arr, dh_arr))
    }
}

pub fn decode_hex_32(s: &str) -> Result<[u8; 32], SyncError> {
    let bytes = hex::decode(s).map_err(|e| SyncError::Crypto(format!("invalid hex key: {e}")))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| SyncError::Crypto("expected 32-byte hex key".into()))?;
    Ok(arr)
}

#[derive(Clone)]
pub struct GroupKey {
    pub epoch: u64,
    bytes: Zeroizing<[u8; KEY_LEN]>,
}

pub struct EnvelopeHeader<'a> {
    pub event_id: &'a str,
    pub origin_device_id: &'a str,
    pub entity_id: &'a str,
    pub op_kind: &'a str,
    pub hlc_ts_ms: i64,
    pub hlc_counter: u32,
}

impl GroupKey {
    pub fn generate(epoch: u64) -> Result<Self, SyncError> {
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        fill_random(&mut *bytes)?;
        Ok(Self { epoch, bytes })
    }

    pub fn from_raw(epoch: u64, raw: [u8; KEY_LEN]) -> Self {
        Self {
            epoch,
            bytes: Zeroizing::new(raw),
        }
    }

    pub fn to_b64(&self) -> String {
        B64.encode(*self.bytes)
    }

    pub fn from_b64(epoch: u64, b64: &str) -> Result<Self, SyncError> {
        let vec = Zeroizing::new(
            B64.decode(b64.as_bytes())
                .map_err(|e| SyncError::Crypto(format!("invalid group key b64: {e}")))?,
        );
        let mut arr = Zeroizing::new([0u8; KEY_LEN]);
        if vec.len() != KEY_LEN {
            return Err(SyncError::Crypto("invalid group key length".into()));
        }
        arr.copy_from_slice(&vec);
        Ok(Self { epoch, bytes: arr })
    }

    pub fn derive_subkey(
        &self,
        salt: &[u8],
        info: &[u8],
    ) -> Result<Zeroizing<[u8; KEY_LEN]>, SyncError> {
        let hk = Hkdf::<Sha256>::new(Some(salt), &*self.bytes);
        let mut out = Zeroizing::new([0u8; KEY_LEN]);
        hk.expand(info, &mut *out)
            .map_err(|e| SyncError::Crypto(format!("HKDF expand failed: {e}")))?;
        Ok(out)
    }

    pub fn seal_event_envelope(
        &self,
        header: EnvelopeHeader<'_>,
        plaintext: &[u8],
    ) -> Result<EncryptedEnvelope, SyncError> {
        let subkey = self.derive_subkey(header.event_id.as_bytes(), b"snipark-event-v1")?;
        let aad = envelope_aad(
            SYNC_PROTOCOL_VERSION,
            header.event_id,
            header.origin_device_id,
            self.epoch,
        );
        let (nonce_b64, ciphertext_b64) = aead_encrypt(&subkey, plaintext, &aad)?;
        Ok(EncryptedEnvelope {
            protocol_version: SYNC_PROTOCOL_VERSION,
            event_id: header.event_id.to_string(),
            origin_device_id: header.origin_device_id.to_string(),
            entity_id: header.entity_id.to_string(),
            op_kind: header.op_kind.to_string(),
            hlc_ts_ms: header.hlc_ts_ms,
            hlc_counter: header.hlc_counter,
            key_epoch: self.epoch,
            nonce_b64,
            ciphertext_b64,
        })
    }

    pub fn open_event_envelope(&self, env: &EncryptedEnvelope) -> Result<Vec<u8>, SyncError> {
        if env.protocol_version != SYNC_PROTOCOL_VERSION {
            return Err(SyncError::UnsupportedProtocolVersion {
                found: env.protocol_version,
                expected: SYNC_PROTOCOL_VERSION,
            });
        }
        if env.key_epoch != self.epoch {
            return Err(SyncError::UnknownKeyEpoch(env.key_epoch));
        }
        let subkey = self.derive_subkey(env.event_id.as_bytes(), b"snipark-event-v1")?;
        let aad = envelope_aad(
            env.protocol_version,
            &env.event_id,
            &env.origin_device_id,
            env.key_epoch,
        );
        aead_decrypt(&subkey, &env.nonce_b64, &env.ciphertext_b64, &aad)
    }

    pub fn seal_attachment(
        &self,
        sha256_hex: &str,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, SyncError> {
        let subkey = self.derive_subkey(sha256_hex.as_bytes(), b"snipark-att-v1")?;
        let aad = format!("snipark-att-v1:{}:{sha256_hex}", self.epoch);
        aead_encrypt_binary(&subkey, plaintext, aad.as_bytes())
    }

    pub fn open_attachment(&self, sha256_hex: &str, blob: &[u8]) -> Result<Vec<u8>, SyncError> {
        let subkey = self.derive_subkey(sha256_hex.as_bytes(), b"snipark-att-v1")?;
        let aad = format!("snipark-att-v1:{}:{sha256_hex}", self.epoch);
        aead_decrypt_binary(&subkey, blob, aad.as_bytes())
    }
}

fn envelope_aad(
    protocol_version: u32,
    event_id: &str,
    origin_device_id: &str,
    key_epoch: u64,
) -> Vec<u8> {
    format!("snipark-v{protocol_version}|{event_id}|{origin_device_id}|{key_epoch}").into_bytes()
}

pub fn aead_encrypt(
    key_bytes: &[u8; KEY_LEN],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<(String, String), SyncError> {
    let mut nonce_bytes = [0u8; NONCE_LEN];
    fill_random(&mut nonce_bytes)?;
    let cipher = ChaCha20Poly1305::new(&Key::from(*key_bytes));
    let ct = cipher
        .encrypt(
            &Nonce::from(nonce_bytes),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|e| SyncError::Crypto(format!("AEAD encrypt failed: {e}")))?;
    Ok((B64.encode(nonce_bytes), B64.encode(ct)))
}

pub fn aead_decrypt(
    key_bytes: &[u8; KEY_LEN],
    nonce_b64: &str,
    ciphertext_b64: &str,
    aad: &[u8],
) -> Result<Vec<u8>, SyncError> {
    let nonce_vec = B64
        .decode(nonce_b64.as_bytes())
        .map_err(|e| SyncError::Crypto(format!("invalid nonce b64: {e}")))?;
    let nonce_arr: [u8; NONCE_LEN] = nonce_vec
        .try_into()
        .map_err(|_| SyncError::Crypto("invalid AEAD nonce length".into()))?;
    let ct = B64
        .decode(ciphertext_b64.as_bytes())
        .map_err(|e| SyncError::Crypto(format!("invalid ciphertext b64: {e}")))?;
    let cipher = ChaCha20Poly1305::new(&Key::from(*key_bytes));
    cipher
        .decrypt(&Nonce::from(nonce_arr), Payload { msg: &ct, aad })
        .map_err(|_| SyncError::Crypto("AEAD authentication/decryption failed".into()))
}

pub fn aead_encrypt_binary(
    key_bytes: &[u8; KEY_LEN],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, SyncError> {
    let mut nonce_bytes = [0u8; NONCE_LEN];
    fill_random(&mut nonce_bytes)?;
    let cipher = ChaCha20Poly1305::new(&Key::from(*key_bytes));
    let ct = cipher
        .encrypt(
            &Nonce::from(nonce_bytes),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|e| SyncError::Crypto(format!("AEAD encrypt failed: {e}")))?;
    let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn aead_decrypt_binary(
    key_bytes: &[u8; KEY_LEN],
    blob: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, SyncError> {
    if blob.len() < NONCE_LEN + 16 {
        return Err(SyncError::Crypto("ciphertext blob truncated".into()));
    }
    let (nonce_slice, ct) = blob.split_at(NONCE_LEN);
    let nonce_arr: [u8; NONCE_LEN] = nonce_slice
        .try_into()
        .map_err(|_| SyncError::Crypto("invalid AEAD nonce length".into()))?;
    let cipher = ChaCha20Poly1305::new(&Key::from(*key_bytes));
    cipher
        .decrypt(&Nonce::from(nonce_arr), Payload { msg: ct, aad })
        .map_err(|_| SyncError::Crypto("AEAD binary decrypt failed".into()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedGroupKey {
    pub target_device_id: String,
    pub sender_dh_pubkey_hex: String,
    pub epoch: u64,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

pub fn wrap_group_key_for_peer(
    sender: &DeviceIdentity,
    target_device_id: &str,
    peer_dh_public: &[u8; KEY_LEN],
    group_key: &GroupKey,
) -> Result<WrappedGroupKey, SyncError> {
    let shared = sender.dh_shared_secret(peer_dh_public)?;
    let hk = Hkdf::<Sha256>::new(Some(target_device_id.as_bytes()), &*shared);
    let mut wrap_key = Zeroizing::new([0u8; KEY_LEN]);
    hk.expand(b"snipark-keywrap-v1", &mut *wrap_key)
        .map_err(|e| SyncError::Crypto(format!("HKDF wrap failed: {e}")))?;
    let aad = format!(
        "wrap|{}|{}|{}",
        sender.device_id, target_device_id, group_key.epoch
    );
    let (nonce_b64, ciphertext_b64) = aead_encrypt(&wrap_key, &*group_key.bytes, aad.as_bytes())?;
    Ok(WrappedGroupKey {
        target_device_id: target_device_id.to_string(),
        sender_dh_pubkey_hex: sender.dh_pubkey_hex(),
        epoch: group_key.epoch,
        nonce_b64,
        ciphertext_b64,
    })
}

pub fn unwrap_group_key_from_peer(
    recipient: &DeviceIdentity,
    sender_device_id: &str,
    wrapped: &WrappedGroupKey,
) -> Result<GroupKey, SyncError> {
    let sender_dh_pub = decode_hex_32(&wrapped.sender_dh_pubkey_hex)?;
    let shared = recipient.dh_shared_secret(&sender_dh_pub)?;
    let hk = Hkdf::<Sha256>::new(Some(recipient.device_id.as_bytes()), &*shared);
    let mut wrap_key = Zeroizing::new([0u8; KEY_LEN]);
    hk.expand(b"snipark-keywrap-v1", &mut *wrap_key)
        .map_err(|e| SyncError::Crypto(format!("HKDF unwrap failed: {e}")))?;
    let aad = format!(
        "wrap|{sender_device_id}|{}|{}",
        recipient.device_id, wrapped.epoch
    );
    let mut raw = aead_decrypt(
        &wrap_key,
        &wrapped.nonce_b64,
        &wrapped.ciphertext_b64,
        aad.as_bytes(),
    )?;
    if raw.len() != KEY_LEN {
        raw.zeroize();
        return Err(SyncError::Crypto(
            "unwrapped group key has wrong length".into(),
        ));
    }
    let mut arr = [0u8; KEY_LEN];
    arr.copy_from_slice(&raw);
    raw.zeroize();
    Ok(GroupKey::from_raw(wrapped.epoch, arr))
}

/// Generates a 256-bit recovery key formatted as 16 four-character uppercase hex groups.
pub fn generate_recovery_key() -> Result<String, SyncError> {
    let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
    fill_random(&mut *bytes)?;
    let hex_s = hex::encode_upper(*bytes);
    let groups: Vec<&str> = (0..hex_s.len())
        .step_by(4)
        .map(|i| &hex_s[i..i + 4])
        .collect();
    Ok(groups.join("-"))
}

pub fn parse_recovery_key(formatted: &str) -> Result<Zeroizing<[u8; KEY_LEN]>, SyncError> {
    let cleaned: String = formatted
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if cleaned.len() != 64 {
        return Err(SyncError::InvalidRecoveryKey);
    }
    let raw = hex::decode(&cleaned).map_err(|_| SyncError::InvalidRecoveryKey)?;
    let mut arr = Zeroizing::new([0u8; KEY_LEN]);
    if raw.len() != KEY_LEN {
        return Err(SyncError::InvalidRecoveryKey);
    }
    arr.copy_from_slice(&raw);
    Ok(arr)
}

#[derive(Serialize, Deserialize)]
struct RecoveryPlaintextEntry {
    epoch: u64,
    key_b64: String,
}

#[derive(Serialize, Deserialize)]
struct RecoveryBundleJson {
    protocol_version: u32,
    nonce_b64: String,
    ciphertext_b64: String,
}

pub fn export_recovery_bundle(recovery_key: &str, keys: &[GroupKey]) -> Result<String, SyncError> {
    let rk = parse_recovery_key(recovery_key)?;
    let hk = Hkdf::<Sha256>::new(Some(b"snipark-recovery-salt-v1"), &*rk);
    let mut enc_key = Zeroizing::new([0u8; KEY_LEN]);
    hk.expand(b"snipark-recovery-wrap-v1", &mut *enc_key)
        .map_err(|e| SyncError::Crypto(format!("HKDF recovery failed: {e}")))?;
    let items: Vec<RecoveryPlaintextEntry> = keys
        .iter()
        .map(|k| RecoveryPlaintextEntry {
            epoch: k.epoch,
            key_b64: k.to_b64(),
        })
        .collect();
    let pt = Zeroizing::new(serde_json::to_vec(&items)?);
    let (nonce_b64, ciphertext_b64) = aead_encrypt(&enc_key, &pt, b"snipark-recovery-v1")?;
    Ok(serde_json::to_string(&RecoveryBundleJson {
        protocol_version: SYNC_PROTOCOL_VERSION,
        nonce_b64,
        ciphertext_b64,
    })?)
}

pub fn import_recovery_bundle(
    recovery_key: &str,
    bundle_json: &str,
) -> Result<Vec<GroupKey>, SyncError> {
    let rk = parse_recovery_key(recovery_key)?;
    let bundle: RecoveryBundleJson = serde_json::from_str(bundle_json)?;
    if bundle.protocol_version != SYNC_PROTOCOL_VERSION {
        return Err(SyncError::UnsupportedProtocolVersion {
            found: bundle.protocol_version,
            expected: SYNC_PROTOCOL_VERSION,
        });
    }
    let hk = Hkdf::<Sha256>::new(Some(b"snipark-recovery-salt-v1"), &*rk);
    let mut enc_key = Zeroizing::new([0u8; KEY_LEN]);
    hk.expand(b"snipark-recovery-wrap-v1", &mut *enc_key)
        .map_err(|e| SyncError::Crypto(format!("HKDF recovery failed: {e}")))?;
    let pt = Zeroizing::new(aead_decrypt(
        &enc_key,
        &bundle.nonce_b64,
        &bundle.ciphertext_b64,
        b"snipark-recovery-v1",
    )?);
    let items: Vec<RecoveryPlaintextEntry> = serde_json::from_slice(&pt)?;
    items
        .into_iter()
        .map(|it| GroupKey::from_b64(it.epoch, &it.key_b64))
        .collect()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}
