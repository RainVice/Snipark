use std::cmp::Ordering as CmpOrdering;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use url::Url;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/RainVice/Snipark/releases/latest";
pub const GITHUB_RELEASES_WEB_URL: &str = "https://github.com/RainVice/Snipark/releases";

const MAX_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;
const MAX_RELEASE_NOTES_CHARS: usize = 900;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePlatform {
    WindowsX64,
    MacosArm64,
    Other,
}

impl UpdatePlatform {
    pub fn current() -> Self {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            Self::WindowsX64
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Self::MacosArm64
        }
        #[cfg(not(any(
            all(target_os = "windows", target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64")
        )))]
        {
            Self::Other
        }
    }

    pub fn checksum_asset_name(self) -> Option<&'static str> {
        match self {
            Self::WindowsX64 => Some("SHA256SUMS-windows.txt"),
            Self::MacosArm64 => Some("SHA256SUMS-macos.txt"),
            Self::Other => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let no_build = trimmed.split('+').next()?;
        let (core, pre) = match no_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (no_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => CmpOrdering::Equal,
                (None, Some(_)) => CmpOrdering::Greater,
                (Some(_), None) => CmpOrdering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAsset {
    pub name: String,
    pub download_url: String,
    pub byte_size: u64,
    pub checksum_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub html_url: String,
    pub published_at: Option<String>,
    pub notes_excerpt: String,
    pub asset: Option<UpdateAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate { current: String, latest: String },
    UpdateAvailable(UpdateReleaseInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedUpdateFile {
    pub version: String,
    pub file_path: PathBuf,
    pub sha256_hex: String,
    pub byte_size: u64,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum UpdateError {
    #[error("offline mode is enabled")]
    OfflineMode,
    #[error("untrusted or insecure update URL: {0}")]
    UntrustedUrl(String),
    #[error("invalid release metadata: {0}")]
    InvalidMetadata(String),
    #[error("HTTP {status}: {detail}")]
    Http { status: u16, detail: String },
    #[error("network request failed: {0}")]
    Network(String),
    #[error("no verified installer asset found for this platform")]
    NoPlatformAsset,
    #[error("missing or malformed SHA-256 checksum for {0}")]
    MissingChecksum(String),
    #[error("SHA-256 verification failed (corrupted or tampered file removed)")]
    ChecksumMismatch,
    #[error("installer exceeds safety size limit ({0} bytes)")]
    SizeLimitExceeded(u64),
    #[error("download cancelled")]
    Cancelled,
    #[error("filesystem error: {0}")]
    Io(String),
}

#[derive(Debug, Deserialize)]
struct GhReleasePayload {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAssetPayload>,
}

#[derive(Debug, Deserialize)]
struct GhAssetPayload {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (SemVer::parse(current), SemVer::parse(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

/// Validates that an update API or download URL strictly uses `https://` on trusted GitHub
/// domains (`api.github.com`, `github.com`, `*.githubusercontent.com`).
/// Loopback `http://127.0.0.1` / `http://localhost` is allowed only when `allow_loopback` is
/// explicitly enabled for deterministic tests.
pub fn validate_update_url(raw: &str, allow_loopback: bool) -> Result<Url, UpdateError> {
    let parsed = Url::parse(raw.trim()).map_err(|e| UpdateError::UntrustedUrl(e.to_string()))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| UpdateError::UntrustedUrl("missing host".into()))?
        .to_ascii_lowercase();

    let is_loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]");
    if allow_loopback && is_loopback && matches!(parsed.scheme(), "http" | "https") {
        return Ok(parsed);
    }

    if parsed.scheme() != "https" {
        return Err(UpdateError::UntrustedUrl(format!(
            "non-HTTPS scheme: {}",
            parsed.scheme()
        )));
    }

    let trusted_host = host == "api.github.com"
        || host == "github.com"
        || host == "githubusercontent.com"
        || host.ends_with(".githubusercontent.com");
    if !trusted_host {
        return Err(UpdateError::UntrustedUrl(format!("untrusted host: {host}")));
    }
    Ok(parsed)
}

/// Parses standard `sha256sum` / `shasum -a 256` output lines (`<64-hex>  <filename>` or
/// `<64-hex> *<filename>`) and returns the lowercase 64-character SHA-256 hex for `target_name`.
pub fn parse_sha256sums_for_file(content: &str, target_name: &str) -> Option<String> {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let file_tok = parts.next()?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let clean_file = file_tok.trim_start_matches('*');
        let base_name = Path::new(clean_file)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(clean_file);
        if base_name == target_name {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn is_safe_installer_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn build_update_agent() -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .user_agent(format!("Snipark/{APP_VERSION}"))
        .http_status_as_error(false)
        .timeout_resolve(Some(Duration::from_secs(10)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(10)))
        .timeout_recv_body(None)
        .build()
        .new_agent()
}

fn select_platform_asset(
    assets: &[GhAssetPayload],
    platform: UpdatePlatform,
    allow_loopback: bool,
) -> Option<UpdateAsset> {
    let chosen = match platform {
        UpdatePlatform::WindowsX64 => assets.iter().find(|a| {
            let low = a.name.to_ascii_lowercase();
            low.ends_with("-setup.exe") && low.contains("x86_64")
        }),
        UpdatePlatform::MacosArm64 => assets
            .iter()
            .find(|a| {
                let low = a.name.to_ascii_lowercase();
                low.ends_with("-macos-arm64.dmg")
            })
            .or_else(|| {
                assets.iter().find(|a| {
                    let low = a.name.to_ascii_lowercase();
                    low.ends_with("-macos-arm64.zip")
                })
            }),
        UpdatePlatform::Other => None,
    }?;

    if !is_safe_installer_filename(&chosen.name) {
        return None;
    }
    if validate_update_url(&chosen.browser_download_url, allow_loopback).is_err() {
        return None;
    }

    let checksum_url = platform
        .checksum_asset_name()
        .and_then(|chk_name| assets.iter().find(|a| a.name == chk_name))
        .filter(|a| validate_update_url(&a.browser_download_url, allow_loopback).is_ok())
        .map(|a| a.browser_download_url.clone());

    Some(UpdateAsset {
        name: chosen.name.clone(),
        download_url: chosen.browser_download_url.clone(),
        byte_size: chosen.size,
        checksum_url,
    })
}

/// Checks GitHub Releases for a newer stable version of Snipark.
/// Refuses immediately with [`UpdateError::OfflineMode`] when `offline_only` is enabled.
pub fn check_for_update(offline_only: bool) -> Result<UpdateCheckOutcome, UpdateError> {
    check_for_update_from(
        GITHUB_RELEASES_API_URL,
        APP_VERSION,
        UpdatePlatform::current(),
        offline_only,
        false,
    )
}

pub fn check_for_update_from(
    api_url: &str,
    current_version: &str,
    platform: UpdatePlatform,
    offline_only: bool,
    allow_loopback: bool,
) -> Result<UpdateCheckOutcome, UpdateError> {
    if offline_only {
        return Err(UpdateError::OfflineMode);
    }
    let validated = validate_update_url(api_url, allow_loopback)?;
    let agent = build_update_agent();
    let resp = agent
        .get(validated.as_str())
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| UpdateError::Network(e.to_string()))?;

    let status = resp.status().as_u16();
    if status != 200 {
        return Err(UpdateError::Http {
            status,
            detail: format!("release check returned HTTP {status}"),
        });
    }

    let body_text = resp
        .into_body()
        .read_to_string()
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    let payload: GhReleasePayload = serde_json::from_str(&body_text)
        .map_err(|e| UpdateError::InvalidMetadata(e.to_string()))?;

    if payload.draft || payload.prerelease {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: current_version.to_string(),
            latest: current_version.to_string(),
        });
    }

    let latest_clean = payload
        .tag_name
        .trim()
        .strip_prefix('v')
        .unwrap_or(payload.tag_name.trim())
        .to_string();
    if SemVer::parse(&latest_clean).is_none() {
        return Err(UpdateError::InvalidMetadata(format!(
            "invalid semver tag: {}",
            payload.tag_name
        )));
    }

    if !is_newer_version(current_version, &latest_clean) {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: current_version.to_string(),
            latest: latest_clean,
        });
    }

    let html_url = if validate_update_url(&payload.html_url, allow_loopback).is_ok() {
        payload.html_url
    } else {
        GITHUB_RELEASES_WEB_URL.to_string()
    };

    let notes_excerpt: String = payload
        .body
        .unwrap_or_default()
        .trim()
        .chars()
        .take(MAX_RELEASE_NOTES_CHARS)
        .collect();
    let asset = select_platform_asset(&payload.assets, platform, allow_loopback);

    Ok(UpdateCheckOutcome::UpdateAvailable(UpdateReleaseInfo {
        version: latest_clean,
        tag_name: payload.tag_name,
        html_url,
        published_at: payload.published_at,
        notes_excerpt,
        asset,
    }))
}

/// Downloads the platform installer into `<data_dir>/updates/`, strictly verifies its SHA-256
/// digest against the release's `SHA256SUMS-*.txt`, and atomically promotes `.part` on match.
/// Any error, cancellation, or checksum mismatch immediately deletes the `.part` artifact.
pub fn download_verified_update(
    release: &UpdateReleaseInfo,
    data_dir: &Path,
    offline_only: bool,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<VerifiedUpdateFile, UpdateError> {
    download_verified_update_inner(release, data_dir, offline_only, false, cancel, on_progress)
}

pub fn download_verified_update_inner(
    release: &UpdateReleaseInfo,
    data_dir: &Path,
    offline_only: bool,
    allow_loopback: bool,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<VerifiedUpdateFile, UpdateError> {
    if offline_only {
        return Err(UpdateError::OfflineMode);
    }
    if cancel.load(Ordering::Acquire) {
        return Err(UpdateError::Cancelled);
    }
    let Some(asset) = release.asset.as_ref() else {
        return Err(UpdateError::NoPlatformAsset);
    };
    if !is_safe_installer_filename(&asset.name) {
        return Err(UpdateError::InvalidMetadata(format!(
            "unsafe asset filename: {}",
            asset.name
        )));
    }
    if asset.byte_size > MAX_INSTALLER_BYTES {
        return Err(UpdateError::SizeLimitExceeded(asset.byte_size));
    }
    let download_url = validate_update_url(&asset.download_url, allow_loopback)?;
    let Some(checksum_url_raw) = asset.checksum_url.as_deref() else {
        return Err(UpdateError::MissingChecksum(asset.name.clone()));
    };
    let checksum_url = validate_update_url(checksum_url_raw, allow_loopback)?;

    let agent = build_update_agent();

    // Step 1: Fetch SHA256SUMS manifest and require exact match for asset.name.
    let chk_resp = agent
        .get(checksum_url.as_str())
        .call()
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    let chk_status = chk_resp.status().as_u16();
    if chk_status != 200 {
        return Err(UpdateError::Http {
            status: chk_status,
            detail: format!("checksum fetch returned HTTP {chk_status}"),
        });
    }
    let chk_text = chk_resp
        .into_body()
        .read_to_string()
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    let expected_sha = parse_sha256sums_for_file(&chk_text, &asset.name)
        .ok_or_else(|| UpdateError::MissingChecksum(asset.name.clone()))?;

    if cancel.load(Ordering::Acquire) {
        return Err(UpdateError::Cancelled);
    }

    // Step 2: Prepare staged download directory & `.part` path.
    let updates_dir = data_dir.join("updates");
    fs::create_dir_all(&updates_dir).map_err(|e| UpdateError::Io(e.to_string()))?;
    let final_path = updates_dir.join(&asset.name);

    // If an already-downloaded file exists and matches expected SHA-256, reuse it immediately!
    if final_path.is_file()
        && let Ok((existing_sha, existing_len)) = sha256_file(&final_path)
        && existing_sha == expected_sha
    {
        on_progress(existing_len, existing_len);
        return Ok(VerifiedUpdateFile {
            version: release.version.clone(),
            file_path: final_path,
            sha256_hex: existing_sha,
            byte_size: existing_len,
        });
    }

    let part_path = updates_dir.join(format!("{}.part", asset.name));
    let _ = fs::remove_file(&part_path);

    let resp = agent.get(download_url.as_str()).call().map_err(|e| {
        if cancel.load(Ordering::Acquire) {
            UpdateError::Cancelled
        } else {
            UpdateError::Network(e.to_string())
        }
    })?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(UpdateError::Http {
            status,
            detail: format!("installer download returned HTTP {status}"),
        });
    }

    let total_bytes = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(asset.byte_size);
    if total_bytes > MAX_INSTALLER_BYTES {
        return Err(UpdateError::SizeLimitExceeded(total_bytes));
    }

    let mut reader = resp.into_body().into_reader();
    let mut file = File::create(&part_path).map_err(|e| UpdateError::Io(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    let mut downloaded = 0u64;
    let mut last_emit = Instant::now();
    on_progress(0, total_bytes);

    loop {
        if cancel.load(Ordering::Acquire) {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(UpdateError::Cancelled);
        }
        let n = match reader.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(&part_path);
                return Err(if cancel.load(Ordering::Acquire) {
                    UpdateError::Cancelled
                } else {
                    UpdateError::Network(e.to_string())
                });
            }
        };
        if n == 0 {
            break;
        }
        downloaded = downloaded.saturating_add(n as u64);
        if downloaded > MAX_INSTALLER_BYTES {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(UpdateError::SizeLimitExceeded(downloaded));
        }
        if let Err(e) = file.write_all(&buf[..n]) {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(UpdateError::Io(e.to_string()));
        }
        hasher.update(&buf[..n]);
        if last_emit.elapsed() >= Duration::from_millis(80) {
            on_progress(downloaded, total_bytes.max(downloaded));
            last_emit = Instant::now();
        }
    }

    if let Err(e) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&part_path);
        return Err(UpdateError::Io(e.to_string()));
    }
    drop(file);

    let actual_sha = hex::encode(hasher.finalize());
    if actual_sha != expected_sha {
        let _ = fs::remove_file(&part_path);
        return Err(UpdateError::ChecksumMismatch);
    }

    // Atomic promotion into final verified installer path.
    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        UpdateError::Io(e.to_string())
    })?;
    on_progress(downloaded, downloaded);

    Ok(VerifiedUpdateFile {
        version: release.version.clone(),
        file_path: final_path,
        sha256_hex: actual_sha,
        byte_size: downloaded,
    })
}

fn sha256_file(path: &Path) -> Result<(String, u64), std::io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        hasher.update(&buf[..n]);
    }
    Ok((hex::encode(hasher.finalize()), total))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write as IoWrite};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn semver_parsing_and_ordering_handles_tags_and_prereleases() {
        assert!(is_newer_version("0.1.13", "v0.1.14"));
        assert!(is_newer_version("0.1.14-rc.1", "0.1.14"));
        assert!(is_newer_version("0.1.14-rc.1", "0.1.14-rc.2"));
        assert!(!is_newer_version("0.1.13", "0.1.13"));
        assert!(!is_newer_version("0.2.0", "0.1.99"));
        assert!(!is_newer_version("0.1.13", "not-a-semver"));
    }

    #[test]
    fn sha256sums_parser_matches_windows_and_macos_formats() {
        let hash = "a".repeat(64);
        let sums = format!(
            "{hash}  Snipark-0.1.14-x86_64-Setup.exe\n\
             {} *dist/Snipark-0.1.14-macos-arm64.dmg\n",
            "B".repeat(64)
        );
        assert_eq!(
            parse_sha256sums_for_file(&sums, "Snipark-0.1.14-x86_64-Setup.exe"),
            Some(hash)
        );
        assert_eq!(
            parse_sha256sums_for_file(&sums, "Snipark-0.1.14-macos-arm64.dmg"),
            Some("b".repeat(64))
        );
        assert_eq!(parse_sha256sums_for_file(&sums, "missing.exe"), None);
    }

    #[test]
    fn offline_mode_and_untrusted_urls_are_strictly_blocked() {
        assert_eq!(check_for_update(true), Err(UpdateError::OfflineMode));
        assert!(
            validate_update_url(
                "https://api.github.com/repos/RainVice/Snipark/releases/latest",
                false
            )
            .is_ok()
        );
        assert!(
            validate_update_url("https://objects.githubusercontent.com/some/file.exe", false)
                .is_ok()
        );
        assert!(matches!(
            validate_update_url("http://github.com/RainVice/Snipark", false),
            Err(UpdateError::UntrustedUrl(_))
        ));
        assert!(matches!(
            validate_update_url("https://evil.example.com/setup.exe", false),
            Err(UpdateError::UntrustedUrl(_))
        ));
    }

    #[test]
    fn loopback_update_check_verified_download_tamper_rejection_and_cancel_cleanup() {
        let payload = b"Snipark mock installer payload bytes for SHA-256 verification".to_vec();
        let good_sha = hex::encode(Sha256::digest(&payload));
        let bad_sha = "0".repeat(64);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let release_json = serde_json::json!({
            "tag_name": "v0.1.14",
            "html_url": format!("{base}/releases/tag/v0.1.14"),
            "body": "Phase 3 release notes",
            "published_at": "2026-12-30T05:00:00Z",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "Snipark-0.1.14-x86_64-Setup.exe",
                    "browser_download_url": format!("{base}/good.exe"),
                    "size": payload.len()
                },
                {
                    "name": "SHA256SUMS-windows.txt",
                    "browser_download_url": format!("{base}/sums-good.txt"),
                    "size": 120
                }
            ]
        })
        .to_string();
        let sums_good = format!("{good_sha}  Snipark-0.1.14-x86_64-Setup.exe\n");
        let sums_bad = format!("{bad_sha}  Snipark-0.1.14-x86_64-Setup.exe\n");

        let payload_srv = payload.clone();
        let srv = thread::spawn(move || {
            for _ in 0..5 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                // Drain remaining request headers
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                        break;
                    }
                }
                let (ct, body): (&str, Vec<u8>) = match path {
                    "/latest" => ("application/json", release_json.as_bytes().to_vec()),
                    "/sums-good.txt" => ("text/plain", sums_good.as_bytes().to_vec()),
                    "/sums-bad.txt" => ("text/plain", sums_bad.as_bytes().to_vec()),
                    "/good.exe" => ("application/octet-stream", payload_srv.clone()),
                    _ => ("text/plain", b"not found".to_vec()),
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
            }
        });

        // 1) Release check finds v0.1.14 > 0.1.13
        let outcome = check_for_update_from(
            &format!("{base}/latest"),
            "0.1.13",
            UpdatePlatform::WindowsX64,
            false,
            true,
        )
        .unwrap();
        let UpdateCheckOutcome::UpdateAvailable(rel) = outcome else {
            panic!("expected UpdateAvailable");
        };
        assert_eq!(rel.version, "0.1.14");
        assert!(rel.asset.is_some());

        // 2) Verified download succeeds and atomically promotes file
        let tmp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let verified =
            download_verified_update_inner(&rel, tmp.path(), false, true, &cancel, &|_, _| {})
                .unwrap();
        assert_eq!(verified.sha256_hex, good_sha);
        assert_eq!(fs::read(&verified.file_path).unwrap(), payload);
        assert!(
            !tmp.path()
                .join("updates/Snipark-0.1.14-x86_64-Setup.exe.part")
                .exists()
        );

        // 3) Tampered checksum rejects download and deletes .part file
        let tmp_bad = tempfile::tempdir().unwrap();
        let mut tampered_rel = rel.clone();
        if let Some(ref mut a) = tampered_rel.asset {
            a.checksum_url = Some(format!("{base}/sums-bad.txt"));
        }
        let err = download_verified_update_inner(
            &tampered_rel,
            tmp_bad.path(),
            false,
            true,
            &cancel,
            &|_, _| {},
        )
        .unwrap_err();
        assert_eq!(err, UpdateError::ChecksumMismatch);
        assert!(
            !tmp_bad
                .path()
                .join("updates/Snipark-0.1.14-x86_64-Setup.exe")
                .exists()
        );
        assert!(
            !tmp_bad
                .path()
                .join("updates/Snipark-0.1.14-x86_64-Setup.exe.part")
                .exists()
        );

        // 4) Cancelled download exits cleanly before writing
        cancel.store(true, Ordering::Release);
        let cancel_err =
            download_verified_update_inner(&rel, tmp_bad.path(), false, true, &cancel, &|_, _| {})
                .unwrap_err();
        assert_eq!(cancel_err, UpdateError::Cancelled);

        let _ = srv.join();
    }
}
