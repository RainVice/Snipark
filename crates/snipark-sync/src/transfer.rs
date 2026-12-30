use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::SyncError;

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validates a received file name strictly against path traversal, separators,
/// control characters, empty strings, and Windows reserved device names.
pub fn validate_safe_filename(raw: &str) -> Result<String, SyncError> {
    if raw.is_empty() || raw.len() > 240 {
        return Err(SyncError::FileTransfer("invalid file name length".into()));
    }
    if raw == "." || raw == ".." {
        return Err(SyncError::FileTransfer(
            "relative path segment rejected".into(),
        ));
    }
    if raw.contains('/') || raw.contains('\\') || raw.contains(':') || raw.contains('\0') {
        return Err(SyncError::FileTransfer("path separator rejected".into()));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(SyncError::FileTransfer(
            "control character in file name rejected".into(),
        ));
    }
    if raw.ends_with('.') || raw.ends_with(' ') || raw.starts_with(' ') {
        return Err(SyncError::FileTransfer(
            "leading/trailing space or dot in file name rejected".into(),
        ));
    }
    let stem = raw.split('.').next().unwrap_or(raw).to_ascii_uppercase();
    if WINDOWS_RESERVED.contains(&stem.as_str()) {
        return Err(SyncError::FileTransfer(
            "reserved Windows device name rejected".into(),
        ));
    }
    Ok(raw.to_string())
}

/// Resolves a destination path strictly within `save_dir` and refuses overwriting existing files.
pub fn resolve_safe_dest_path(save_dir: &Path, raw_name: &str) -> Result<PathBuf, SyncError> {
    let safe_name = validate_safe_filename(raw_name)?;
    fs::create_dir_all(save_dir)?;
    let canonical_dir = fs::canonicalize(save_dir)?;
    let candidate = canonical_dir.join(&safe_name);
    if candidate.parent() != Some(canonical_dir.as_path()) {
        return Err(SyncError::FileTransfer("path traversal rejected".into()));
    }
    if candidate.exists() {
        return Err(SyncError::FileTransfer(format!(
            "destination file already exists: {safe_name}"
        )));
    }
    Ok(candidate)
}

/// Streams incoming bytes into a `.part` temp file enforcing `max_bytes`, computes SHA-256,
/// refuses overwrite, cleans up `.part` on any error, and atomically publishes on exact match.
/// Never opens the received file.
pub fn save_verified_file_atomic<R: Read>(
    save_dir: &Path,
    raw_name: &str,
    max_bytes: u64,
    expected_sha256: &str,
    expected_size: u64,
    mut reader: R,
) -> Result<PathBuf, SyncError> {
    if expected_size > max_bytes {
        return Err(SyncError::FileTransfer(format!(
            "file exceeds max size ({expected_size} > {max_bytes} bytes)"
        )));
    }
    let dest = resolve_safe_dest_path(save_dir, raw_name)?;
    let part_name = format!(
        ".{}.snipark-{}.part",
        raw_name,
        uuid::Uuid::now_v7().simple()
    );
    let part_path = dest
        .parent()
        .ok_or_else(|| SyncError::FileTransfer("missing parent directory".into()))?
        .join(part_name);

    let result = (|| -> Result<PathBuf, SyncError> {
        let mut out = File::create(&part_path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 32 * 1024];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > max_bytes || total > expected_size {
                return Err(SyncError::FileTransfer(
                    "incoming stream exceeded limit".into(),
                ));
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        out.sync_all()?;
        drop(out);

        if total != expected_size {
            return Err(SyncError::FileTransfer(format!(
                "size mismatch: expected {expected_size}, got {total}"
            )));
        }
        let actual_sha = hex::encode(hasher.finalize());
        if !actual_sha.eq_ignore_ascii_case(expected_sha256) {
            return Err(SyncError::IntegrityMismatch {
                expected: expected_sha256.to_string(),
                actual: actual_sha,
            });
        }
        if dest.exists() {
            return Err(SyncError::FileTransfer(
                "destination file appeared during transfer".into(),
            ));
        }
        fs::rename(&part_path, &dest)?;
        Ok(dest.clone())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&part_path);
    }
    result
}
