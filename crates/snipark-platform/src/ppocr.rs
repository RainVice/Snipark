use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use image::{DynamicImage, RgbaImage};
use pure_onnx_ocr::{OcrEngine, OcrEngineBuilder};
use sha2::{Digest, Sha256};
use snipark_capture::{
    OcrEnginePort, OcrError, OcrLine, OcrModelFileSpec, OcrModelInstallState, OcrModelManagerPort,
    OcrModelPack, OcrResult, PixelBuffer, pack_for_engine,
};
use snipark_domain::{OcrEngineChoice, Rect};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);
static TMP_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn installed_pack_bytes(models_root: &Path, pack: &OcrModelPack) -> Option<u64> {
    let pack_dir = pack.pack_dir(models_root);
    let mut total = 0u64;
    for file in pack.files {
        let meta = fs::metadata(pack_dir.join(file.rel_path)).ok()?;
        if !meta.is_file() || meta.len() == 0 {
            return None;
        }
        total = total.saturating_add(meta.len());
    }
    Some(total)
}

fn build_download_agent() -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .user_agent("Snipark/0.1")
        .http_status_as_error(false)
        .timeout_resolve(Some(Duration::from_secs(10)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(10)))
        .timeout_recv_body(None)
        .build()
        .new_agent()
}

struct DownloadFileCtx<'a> {
    agent: &'a Agent,
    spec: &'a OcrModelFileSpec,
    dest_path: &'a Path,
    cancel: &'a AtomicBool,
    base_downloaded: u64,
    total_pack_bytes: u64,
    on_progress: &'a (dyn Fn(u64, u64) + Send + Sync),
}

fn download_file_verified(ctx: DownloadFileCtx<'_>) -> Result<u64, String> {
    if ctx.cancel.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    if let Some(parent) = ctx.dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create model dir failed: {e}"))?;
    }

    let resp = ctx.agent.get(ctx.spec.url).call().map_err(|e| {
        if ctx.cancel.load(Ordering::Acquire) {
            "cancelled".to_string()
        } else {
            format!("download request failed: {e}")
        }
    })?;
    if ctx.cancel.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("download failed with HTTP {status}"));
    }

    let mut reader = resp.into_body().into_reader();
    let mut file =
        File::create(ctx.dest_path).map_err(|e| format!("create temp model file failed: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    let mut written = 0u64;
    let mut last_emit = Instant::now();
    let mut consecutive_timeouts = 0u8;

    loop {
        if ctx.cancel.load(Ordering::Acquire) {
            drop(file);
            let _ = fs::remove_file(ctx.dest_path);
            return Err("cancelled".into());
        }
        let n = match reader.read(&mut buf) {
            Ok(n) => {
                consecutive_timeouts = 0;
                n
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::TimedOut
                    || e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                if ctx.cancel.load(Ordering::Acquire) {
                    drop(file);
                    let _ = fs::remove_file(ctx.dest_path);
                    return Err("cancelled".into());
                }
                consecutive_timeouts = consecutive_timeouts.saturating_add(1);
                if consecutive_timeouts <= 1 {
                    continue;
                }
                drop(file);
                let _ = fs::remove_file(ctx.dest_path);
                return Err("download timed out while reading response".into());
            }
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(ctx.dest_path);
                return Err(if ctx.cancel.load(Ordering::Acquire) {
                    "cancelled".into()
                } else {
                    format!("read download stream failed: {e}")
                });
            }
        };
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        file.write_all(chunk)
            .map_err(|e| format!("write model file failed: {e}"))?;
        hasher.update(chunk);
        written = written.saturating_add(n as u64);

        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            (ctx.on_progress)(
                ctx.base_downloaded.saturating_add(written),
                ctx.total_pack_bytes,
            );
            last_emit = Instant::now();
        }
    }

    file.flush()
        .map_err(|e| format!("flush model file failed: {e}"))?;
    drop(file);

    if ctx.spec.size_bytes > 0 && written != ctx.spec.size_bytes {
        let _ = fs::remove_file(ctx.dest_path);
        return Err(format!(
            "model size mismatch: expected {}, got {written}",
            ctx.spec.size_bytes
        ));
    }

    let actual_sha = hex::encode(hasher.finalize());
    if !ctx.spec.sha256.is_empty() && actual_sha != ctx.spec.sha256 {
        let _ = fs::remove_file(ctx.dest_path);
        return Err("model checksum verification failed (SHA-256 mismatch)".into());
    }

    (ctx.on_progress)(
        ctx.base_downloaded.saturating_add(written),
        ctx.total_pack_bytes,
    );
    Ok(written)
}

fn download_files_to_pack_dir(
    models_root: &Path,
    pack_id: &str,
    files: &[OcrModelFileSpec],
    total_bytes: u64,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<u64, String> {
    let base_dir = models_root.join("ppocrv6");
    fs::create_dir_all(&base_dir).map_err(|e| format!("create models root failed: {e}"))?;
    let seq = TMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_dir = base_dir.join(format!(".tmp-{pack_id}-{seq}"));
    let final_dir = base_dir.join(pack_id);
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("create temp pack dir failed: {e}"))?;

    let agent = build_download_agent();
    let mut cumulative = 0u64;
    for spec in files {
        let dest = tmp_dir.join(spec.rel_path);
        match download_file_verified(DownloadFileCtx {
            agent: &agent,
            spec,
            dest_path: &dest,
            cancel,
            base_downloaded: cumulative,
            total_pack_bytes: total_bytes,
            on_progress,
        }) {
            Ok(bytes) => cumulative = cumulative.saturating_add(bytes),
            Err(err) => {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(err);
            }
        }
    }

    if cancel.load(Ordering::Acquire) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err("cancelled".into());
    }

    if final_dir.exists() {
        let _ = fs::remove_dir_all(&final_dir);
    }
    if let Err(err) = fs::rename(&tmp_dir, &final_dir) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!("publish model pack failed: {err}"));
    }
    Ok(cumulative)
}

/// Switchable local OCR router that defaults to zero-size OS native OCR (`Windows.Media.Ocr` /
/// `Apple Vision`) and lazily loads optional user-downloaded PP-OCRv6 ONNX models only when asked.
pub struct SelectableOcrEngine {
    native: Arc<dyn OcrEnginePort>,
    models_root: PathBuf,
    selected: RwLock<OcrEngineChoice>,
    loaded: Mutex<Option<(OcrEngineChoice, OcrEngine)>>,
}

impl SelectableOcrEngine {
    pub fn new(
        native: Arc<dyn OcrEnginePort>,
        models_root: PathBuf,
        initial: OcrEngineChoice,
    ) -> Self {
        Self {
            native,
            models_root,
            selected: RwLock::new(initial),
            loaded: Mutex::new(None),
        }
    }

    pub fn current_choice(&self) -> OcrEngineChoice {
        self.selected
            .read()
            .map(|g| *g)
            .unwrap_or(OcrEngineChoice::System)
    }

    /// Switches active OCR engine and immediately frees cached ONNX weights if no longer selected.
    pub fn set_engine(&self, choice: OcrEngineChoice) {
        if let Ok(mut g) = self.selected.write() {
            *g = choice;
        }
        if let Ok(mut slot) = self.loaded.lock()
            && slot
                .as_ref()
                .is_some_and(|(loaded_c, _)| *loaded_c != choice)
        {
            *slot = None;
        }
    }

    /// Releases cached ONNX model memory when a model is deleted or app enters deep idle.
    pub fn unload_if_matches(&self, choice: OcrEngineChoice) {
        if let Ok(mut slot) = self.loaded.lock()
            && slot
                .as_ref()
                .is_some_and(|(loaded_c, _)| *loaded_c == choice)
        {
            *slot = None;
        }
    }

    pub fn unload_all(&self) {
        if let Ok(mut slot) = self.loaded.lock() {
            *slot = None;
        }
    }

    fn recognize_with_ppocr(
        &self,
        choice: OcrEngineChoice,
        image: &PixelBuffer,
    ) -> Result<OcrResult, OcrError> {
        let pack = pack_for_engine(choice).ok_or(OcrError::Unavailable)?;
        if installed_pack_bytes(&self.models_root, pack).is_none() {
            return Err(OcrError::EngineFailed(
                "PP-OCR model pack not downloaded".into(),
            ));
        }

        let rgba = RgbaImage::from_raw(image.width, image.height, image.rgba.clone())
            .ok_or_else(|| OcrError::EngineFailed("invalid RGBA image dimensions".into()))?;
        let dyn_img = DynamicImage::ImageRgba8(rgba);

        let mut guard = self
            .loaded
            .lock()
            .map_err(|_| OcrError::EngineFailed("OCR engine lock poisoned".into()))?;
        let needs_load = guard
            .as_ref()
            .is_none_or(|(loaded_c, _)| *loaded_c != choice);
        if needs_load {
            let engine = OcrEngineBuilder::new()
                .det_model_dir(pack.det_dir(&self.models_root))
                .rec_model_dir(pack.rec_dir(&self.models_root))
                .det_postprocess_from_model_config(true)
                .plan_cache_capacity(2, 4)
                .build()
                .map_err(|e| OcrError::EngineFailed(format!("PP-OCR load failed: {e}")))?;
            *guard = Some((choice, engine));
        }

        let Some((_, engine)) = guard.as_ref() else {
            return Err(OcrError::EngineFailed("PP-OCR engine missing".into()));
        };
        let raw_results = engine
            .run_from_image(&dyn_img)
            .map_err(|e| OcrError::EngineFailed(format!("PP-OCR inference failed: {e}")))?;

        let lines: Vec<OcrLine> = raw_results
            .into_iter()
            .filter_map(|item| {
                let text = item.text.trim().to_string();
                if text.is_empty() {
                    return None;
                }
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for pt in item.bounding_box.exterior().points() {
                    min_x = min_x.min(pt.x());
                    min_y = min_y.min(pt.y());
                    max_x = max_x.max(pt.x());
                    max_y = max_y.max(pt.y());
                }
                let bounds = if min_x.is_finite() && min_y.is_finite() {
                    Rect::new(
                        min_x as f32,
                        min_y as f32,
                        (max_x - min_x).max(1.0) as f32,
                        (max_y - min_y).max(1.0) as f32,
                    )
                } else {
                    Rect::new(0.0, 0.0, 1.0, 1.0)
                };
                Some(OcrLine {
                    text,
                    bounds,
                    words: Vec::new(),
                })
            })
            .collect();

        Ok(OcrResult::from_lines(pack.id, lines))
    }
}

impl OcrEnginePort for SelectableOcrEngine {
    fn engine_id(&self) -> &'static str {
        match self.current_choice() {
            OcrEngineChoice::System => self.native.engine_id(),
            OcrEngineChoice::PpOcrV6Tiny => "ppocrv6-tiny",
            OcrEngineChoice::PpOcrV6Small => "ppocrv6-small",
            OcrEngineChoice::PpOcrV6Medium => "ppocrv6-medium",
        }
    }

    fn recognize(&self, image: &PixelBuffer) -> Result<OcrResult, OcrError> {
        let choice = self.current_choice();
        match choice {
            OcrEngineChoice::System => self.native.recognize(image),
            other => self.recognize_with_ppocr(other, image),
        }
    }
}

/// Manages user-initiated downloads and deletions of optional PP-OCRv6 model packs.
pub struct PpOcrModelManager {
    models_root: PathBuf,
    engine: Arc<SelectableOcrEngine>,
}

impl PpOcrModelManager {
    pub fn new(models_root: PathBuf, engine: Arc<SelectableOcrEngine>) -> Self {
        Self {
            models_root,
            engine,
        }
    }
}

impl OcrModelManagerPort for PpOcrModelManager {
    fn models_root_dir(&self) -> PathBuf {
        self.models_root.clone()
    }

    fn status(&self, choice: OcrEngineChoice) -> OcrModelInstallState {
        let Some(pack) = pack_for_engine(choice) else {
            return OcrModelInstallState::Installed { bytes: 0 };
        };
        match installed_pack_bytes(&self.models_root, pack) {
            Some(bytes) => OcrModelInstallState::Installed { bytes },
            None => OcrModelInstallState::NotInstalled,
        }
    }

    fn download(
        &self,
        choice: OcrEngineChoice,
        cancel: Arc<AtomicBool>,
        on_progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
    ) -> Result<u64, String> {
        let pack =
            pack_for_engine(choice).ok_or_else(|| "system engine needs no download".to_string())?;
        download_files_to_pack_dir(
            &self.models_root,
            pack.id,
            pack.files,
            pack.total_bytes,
            &cancel,
            on_progress.as_ref(),
        )
    }

    fn remove(&self, choice: OcrEngineChoice) -> Result<(), String> {
        let Some(pack) = pack_for_engine(choice) else {
            return Ok(());
        };
        self.engine.unload_if_matches(choice);
        let dir = pack.pack_dir(&self.models_root);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| format!("remove model pack failed: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn download_files_verifies_sha256_and_publishes_atomically() {
        let payload = b"snipark-test-model-bytes";
        let expected_sha = hex::encode(Sha256::digest(payload));
        let listener = match TcpListener::bind("127.0.0.1:0") {
            Ok(l) => l,
            Err(e) => panic!("bind failed: {e}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(e) => panic!("local_addr failed: {e}"),
        };
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 512];
                let _ = stream.read(&mut req);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(payload);
            }
        });

        let dir = match tempfile::tempdir() {
            Ok(d) => d,
            Err(e) => panic!("tempdir failed: {e}"),
        };
        let spec = OcrModelFileSpec {
            url: Box::leak(format!("http://{addr}/inference.onnx").into_boxed_str()),
            rel_path: "det/inference.onnx",
            size_bytes: payload.len() as u64,
            sha256: Box::leak(expected_sha.into_boxed_str()),
        };
        let cancel = AtomicBool::new(false);
        let res = download_files_to_pack_dir(
            dir.path(),
            "test-pack",
            &[spec],
            payload.len() as u64,
            &cancel,
            &|_, _| {},
        );
        let _ = server.join();
        assert_eq!(res, Ok(payload.len() as u64));
        assert!(
            dir.path()
                .join("ppocrv6/test-pack/det/inference.onnx")
                .is_file()
        );
    }

    #[test]
    fn download_files_rejects_bad_sha256_and_cleans_tmp() {
        let payload = b"corrupted";
        let listener = match TcpListener::bind("127.0.0.1:0") {
            Ok(l) => l,
            Err(e) => panic!("bind failed: {e}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(e) => panic!("local_addr failed: {e}"),
        };
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 512];
                let _ = stream.read(&mut req);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(payload);
            }
        });

        let dir = match tempfile::tempdir() {
            Ok(d) => d,
            Err(e) => panic!("tempdir failed: {e}"),
        };
        let spec = OcrModelFileSpec {
            url: Box::leak(format!("http://{addr}/inference.onnx").into_boxed_str()),
            rel_path: "det/inference.onnx",
            size_bytes: payload.len() as u64,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        };
        let cancel = AtomicBool::new(false);
        let res = download_files_to_pack_dir(
            dir.path(),
            "bad-pack",
            &[spec],
            payload.len() as u64,
            &cancel,
            &|_, _| {},
        );
        let _ = server.join();
        assert!(res.is_err());
        assert!(!dir.path().join("ppocrv6/bad-pack").exists());
        assert!(!dir.path().join("ppocrv6/.tmp-bad-pack").exists());
    }
}
