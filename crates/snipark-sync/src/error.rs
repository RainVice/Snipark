use thiserror::Error;

#[derive(Debug, Error)]
pub enum SyncError {
    #[error("unsupported sync protocol version {found} (expected {expected})")]
    UnsupportedProtocolVersion { found: u32, expected: u32 },

    #[error("crypto error: {0}")]
    Crypto(String),

    #[error("unknown encryption key epoch {0}")]
    UnknownKeyEpoch(u64),

    #[error("invalid recovery key")]
    InvalidRecoveryKey,

    #[error("pairing error: {0}")]
    Pairing(String),

    #[error("peer {0} is revoked or unauthorized")]
    UnauthorizedPeer(String),

    #[error("integrity mismatch: expected {expected}, got {actual}")]
    IntegrityMismatch { expected: String, actual: String },

    #[error("authentication failed (HTTP {status}): {message}")]
    UnauthorizedRemote { status: u16, message: String },

    #[error("network error: {0}")]
    Network(String),

    #[error("remote server error (HTTP {status}): {message}")]
    RemoteHttp { status: u16, message: String },

    #[error("file transfer rejected: {0}")]
    FileTransfer(String),

    #[error("storage error: {0}")]
    Storage(#[from] snipark_storage::StorageError),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
