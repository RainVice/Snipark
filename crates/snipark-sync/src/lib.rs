pub mod crypto;
pub mod engine;
pub mod error;
pub mod lan;
pub mod pairing;
pub mod protocol;
pub mod remote;
pub mod transfer;
pub mod webdav;

pub use crypto::{
    DeviceIdentity, EnvelopeHeader, GroupKey, WrappedGroupKey, compute_fingerprint_hex,
    export_recovery_bundle, generate_recovery_key, import_recovery_bundle, parse_recovery_key,
    sha256_hex,
};
pub use engine::{ApplyOutcome, RealTimePasteCandidate, SyncEngine};
pub use error::SyncError;
pub use lan::{
    AuthenticatedChannel, DiscoveredPeer, LanServerHandle, MAX_INLINE_ATT_BYTES, MDNS_SERVICE_TYPE,
    WireFrame, accept_authenticated, connect_authenticated, handle_pair_request,
    recv_file_from_channel, request_attachment_from_channel, send_attachment_over_channel,
    send_file_over_channel, sha256_file_hex, start_lan_server,
};
pub use pairing::{
    PAIRING_CODE_TTL, PAIRING_MAX_ATTEMPTS, PairingSession, ParsedPairUri, format_pair_uri,
    parse_pair_uri,
};
pub use protocol::{
    EncryptedEnvelope, EntryFlagField, SYNC_PROTOCOL_VERSION, SyncBatch, SyncOp,
    SyncedEntryPayload, SyncedImageMeta, SyncedRepresentation,
};
pub use remote::{
    PullBatchesResponse, RegisterDeviceRequest, RegisterDeviceResponse, RemoteDeviceInfo,
    SelfHostedClient, ServerBatchRecord,
};
pub use transfer::{resolve_safe_dest_path, save_verified_file_atomic, validate_safe_filename};
pub use webdav::{WebDavClient, parse_webdav_propfind_names};
