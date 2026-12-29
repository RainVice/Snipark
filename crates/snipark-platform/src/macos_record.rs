use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::NSWorkspace;
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterStatus, AVAuthorizationStatus,
    AVCaptureAudioDataOutput, AVCaptureAudioDataOutputSampleBufferDelegate, AVCaptureDevice,
    AVCaptureDeviceInput, AVCaptureSession, AVFileTypeMPEG4, AVMediaTypeAudio, AVMediaTypeVideo,
    AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264,
    AVVideoCompressionPropertiesKey, AVVideoHeightKey, AVVideoWidthKey,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGMouseButton};
use objc2_core_media::{CMSampleBuffer, CMSampleTimingInfo, CMTime, kCMTimeInvalid};
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSFileManager, NSFileSystemFreeSize, NSNumber,
    NSObjectProtocol, NSString, NSURL,
};
use objc2_screen_capture_kit::{
    SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamOutput,
    SCStreamOutputType, SCWindow,
};
use snipark_capture::{
    Mp4RecordingSession, PermissionState, RecordingControl, RecordingPhase, RecordingSessionConfig,
    RecordingStopReason, RecordingSummary, ScreenRecordingPort, compute_output_dimensions,
    estimate_mp4_bitrate_bps,
};
use snipark_domain::RecordingFormat;

const AUDIO_FORMAT_AAC: u32 = u32::from_be_bytes(*b"aac ");
const PIXEL_FORMAT_BGRA: u32 = u32::from_be_bytes(*b"BGRA");
const AUDIO_SAMPLE_RATE: i64 = 48_000;
const AUDIO_CHANNELS: i64 = 2;
const DISK_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Wrapper allowing Objective-C ref-counted objects whose mutations are serialized under our
/// `Mutex` / serial `DispatchQueue` to cross thread boundaries cleanly.
struct SendObj<T>(T);

// SAFETY: Every inner handle is an Objective-C ref-counted object (`Retained` / `DispatchRetained`)
// accessed strictly under our serial `DispatchQueue` or `Mutex`.
unsafe impl<T> Send for SendObj<T> {}
// SAFETY: Inner handle is synchronized via `Mutex` / serial `DispatchQueue`.
unsafe impl<T> Sync for SendObj<T> {}

pub struct PlatformScreenRecording;

impl ScreenRecordingPort for PlatformScreenRecording {
    fn supports_mp4(&self) -> bool {
        true
    }

    fn mic_permission_state(&self) -> PermissionState {
        // SAFETY: Read-only TCC microphone authorization query on `AVCaptureDevice`.
        let status = unsafe {
            let Some(media_type) = AVMediaTypeAudio else {
                return PermissionState::Denied;
            };
            AVCaptureDevice::authorizationStatusForMediaType(media_type)
        };
        match status {
            AVAuthorizationStatus::Authorized => PermissionState::Granted,
            AVAuthorizationStatus::NotDetermined => PermissionState::NotDetermined,
            _ => PermissionState::Denied,
        }
    }

    fn request_mic_permission(&self) -> bool {
        if self.mic_permission_state() == PermissionState::Granted {
            return true;
        }
        // SAFETY: Requests TCC microphone access asynchronously and waits for completion.
        unsafe {
            let Some(media_type) = AVMediaTypeAudio else {
                return false;
            };
            let (tx, rx) = mpsc::sync_channel::<bool>(1);
            let block = RcBlock::new(move |granted: objc2::runtime::Bool| {
                let _ = tx.send(granted.as_bool());
            });
            AVCaptureDevice::requestAccessForMediaType_completionHandler(media_type, &block);
            rx.recv_timeout(Duration::from_secs(60)).unwrap_or(false)
        }
    }

    fn open_mic_settings(&self) {
        autoreleasepool(|_| {
            let url_str = NSString::from_str(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
            );
            if let Some(url) = NSURL::URLWithString(&url_str) {
                let ws = NSWorkspace::sharedWorkspace();
                let _ = ws.openURL(&url);
            }
        });
    }

    fn left_mouse_button_down(&self) -> bool {
        CGEventSource::button_state(
            CGEventSourceStateID::CombinedSessionState,
            CGMouseButton::Left,
        )
    }

    fn free_disk_bytes(&self, dir: &Path) -> Option<u64> {
        let probe = if dir.exists() {
            dir
        } else {
            dir.parent().unwrap_or(dir)
        };
        autoreleasepool(|_| {
            let ns_path = NSString::from_str(&probe.to_string_lossy());
            let fm = NSFileManager::defaultManager();
            let attrs = fm.attributesOfFileSystemForPath_error(&ns_path).ok()?;
            // SAFETY: Standard Foundation file system attribute key constant.
            let key = unsafe { NSFileSystemFreeSize };
            let obj = attrs.objectForKey(key)?;
            let val: u64 = unsafe { msg_send![&*obj, unsignedLongLongValue] };
            Some(val)
        })
    }

    fn start_mp4_recording(
        &self,
        config: RecordingSessionConfig,
        control: Arc<RecordingControl>,
    ) -> Result<Box<dyn Mp4RecordingSession>, String> {
        if let Some(parent) = config.output_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create recording dir failed: {e}"))?;
        }
        let part_path = part_path_for(&config.output_path);
        let _ = fs::remove_file(&part_path);

        let (out_w, out_h) = compute_output_dimensions(
            config.region.width,
            config.region.height,
            config.display_scale,
            config.scale,
            config.max_edge,
            true,
        );
        let fps = config.fps.clamp(15, 60);
        let bitrate = estimate_mp4_bitrate_bps(out_w, out_h, fps, config.mp4_quality);

        // Fetch shareable displays/windows from ScreenCaptureKit synchronously.
        let (sc_tx, sc_rx) =
            mpsc::sync_channel::<Result<(SendObj<Retained<SCContentFilter>>, CGRect), String>>(1);
        let region = config.region;
        let my_pid = std::process::id() as i32;
        let display_scale = config.display_scale.max(1.0);
        // SAFETY: Standard ScreenCaptureKit shareable content query.
        unsafe {
            let block = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
                if !err.is_null() {
                    let msg = (*err).localizedDescription().to_string();
                    let _ = sc_tx.send(Err(format!("ScreenCaptureKit error: {msg}")));
                    return;
                }
                let Some(content) = content.as_ref() else {
                    let _ = sc_tx.send(Err("empty SCShareableContent".into()));
                    return;
                };
                let displays = content.displays();
                if displays.count() == 0 {
                    let _ = sc_tx.send(Err("no displays found".into()));
                    return;
                }
                let cx_log =
                    (region.x as f64 + f64::from(region.width) * 0.5) / f64::from(display_scale);
                let cy_log =
                    (region.y as f64 + f64::from(region.height) * 0.5) / f64::from(display_scale);
                let mut picked = displays.objectAtIndex(0);
                let mut picked_frame = picked.frame();
                for i in 0..displays.count() {
                    let d = displays.objectAtIndex(i);
                    let fr = d.frame();
                    if cx_log >= fr.origin.x
                        && cx_log <= fr.origin.x + fr.size.width
                        && cy_log >= fr.origin.y
                        && cy_log <= fr.origin.y + fr.size.height
                    {
                        picked = d;
                        picked_frame = fr;
                        break;
                    }
                }

                let mut excluded: Vec<Retained<SCWindow>> = Vec::new();
                let wins = content.windows();
                for i in 0..wins.count() {
                    let w = wins.objectAtIndex(i);
                    if let Some(app) = w.owningApplication()
                        && app.processID() == my_pid
                    {
                        excluded.push(w);
                    }
                }
                let excluded_arr = NSArray::from_retained_slice(&excluded);
                let filter = SCContentFilter::initWithDisplay_excludingWindows(
                    SCContentFilter::alloc(),
                    &picked,
                    &excluded_arr,
                );
                let _ = sc_tx.send(Ok((SendObj(filter), picked_frame)));
            });
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false,
                true,
                &block,
            );
        }
        let (SendObj(filter), disp_frame) = sc_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "ScreenCaptureKit timed out".to_string())??;

        let src_x = (f64::from(region.x) / f64::from(display_scale) - disp_frame.origin.x)
            .clamp(0.0, (disp_frame.size.width - 2.0).max(0.0));
        let src_y = (f64::from(region.y) / f64::from(display_scale) - disp_frame.origin.y)
            .clamp(0.0, (disp_frame.size.height - 2.0).max(0.0));
        let src_w = (f64::from(region.width) / f64::from(display_scale))
            .clamp(2.0, (disp_frame.size.width - src_x).max(2.0));
        let src_h = (f64::from(region.height) / f64::from(display_scale))
            .clamp(2.0, (disp_frame.size.height - src_y).max(2.0));

        let enable_sys_audio = config.record_system_audio;
        let enable_mic =
            config.record_mic && self.mic_permission_state() == PermissionState::Granted;

        let (writer, video_input, sys_audio_input, mic_audio_input) = autoreleasepool(|_| {
            build_asset_writer(
                &part_path,
                out_w,
                out_h,
                bitrate,
                enable_sys_audio,
                enable_mic,
            )
        })?;

        let sample_state = Arc::new(Mutex::new(WriterState {
            writer: SendObj(writer.clone()),
            video_input: SendObj(video_input),
            sys_audio_input: sys_audio_input.map(SendObj),
            mic_audio_input: mic_audio_input.map(SendObj),
            control: control.clone(),
            part_path: part_path.clone(),
            parent_dir: config
                .output_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
            max_duration_ms: config.max_duration_ms,
            min_free_disk_bytes: config.min_free_disk_bytes,
            session_started: false,
            first_pts_secs: 0.0,
            pause_started_secs: None,
            paused_accum_secs: 0.0,
            last_disk_check: Instant::now(),
            stop_reason: RecordingStopReason::Completed,
            frames_written: 0,
            finished: false,
        }));

        let queue = DispatchQueue::new("io.github.rainvice.snipark.record", None);
        let delegate = RecorderDelegate::new(sample_state.clone());

        // SAFETY: Configures SCStream & starts capture onto our dedicated serial queue.
        let stream = unsafe {
            let sc_cfg = SCStreamConfiguration::new();
            sc_cfg.setWidth(out_w as usize);
            sc_cfg.setHeight(out_h as usize);
            sc_cfg.setSourceRect(CGRect::new(
                CGPoint::new(src_x, src_y),
                CGSize::new(src_w, src_h),
            ));
            sc_cfg.setMinimumFrameInterval(CMTime::new(1, fps as i32));
            sc_cfg.setPixelFormat(PIXEL_FORMAT_BGRA);
            sc_cfg.setShowsCursor(config.record_cursor);
            sc_cfg.setQueueDepth(5);
            if enable_sys_audio {
                sc_cfg.setCapturesAudio(true);
                sc_cfg.setSampleRate(AUDIO_SAMPLE_RATE as isize);
                sc_cfg.setChannelCount(AUDIO_CHANNELS as isize);
            }
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &sc_cfg,
                None,
            );
            let output_proto = ProtocolObject::from_ref(&*delegate);
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    output_proto,
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| format!("addStreamOutput Screen failed: {e}"))?;
            if enable_sys_audio {
                let _ = stream.addStreamOutput_type_sampleHandlerQueue_error(
                    output_proto,
                    SCStreamOutputType::Audio,
                    Some(&queue),
                );
            }
            let (st_tx, st_rx) = mpsc::sync_channel::<Result<(), String>>(1);
            let start_block = RcBlock::new(move |err: *mut NSError| {
                if !err.is_null() {
                    let msg = (*err).localizedDescription().to_string();
                    let _ = st_tx.send(Err(msg));
                } else {
                    let _ = st_tx.send(Ok(()));
                }
            });
            stream.startCaptureWithCompletionHandler(Some(&start_block));
            match st_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(format!("SCStream start failed: {e}")),
                Err(_) => return Err("SCStream start timed out".into()),
            }
            stream
        };

        // Optional macOS 13+-compatible microphone session via AVCaptureSession.
        let mic_session = if enable_mic {
            start_mic_capture_session(&delegate, &queue)
        } else {
            None
        };

        control.set_phase(RecordingPhase::Recording);

        Ok(Box::new(MacosMp4Session {
            output_path: config.output_path,
            part_path,
            width: out_w,
            height: out_h,
            control,
            stream: Some(SendObj(stream)),
            mic_session: mic_session.map(SendObj),
            _delegate: SendObj(delegate),
            _queue: SendObj(queue),
            state: sample_state,
        }))
    }
}

struct WriterState {
    writer: SendObj<Retained<AVAssetWriter>>,
    video_input: SendObj<Retained<AVAssetWriterInput>>,
    sys_audio_input: Option<SendObj<Retained<AVAssetWriterInput>>>,
    mic_audio_input: Option<SendObj<Retained<AVAssetWriterInput>>>,
    control: Arc<RecordingControl>,
    part_path: PathBuf,
    parent_dir: PathBuf,
    max_duration_ms: u64,
    min_free_disk_bytes: u64,
    session_started: bool,
    first_pts_secs: f64,
    pause_started_secs: Option<f64>,
    paused_accum_secs: f64,
    last_disk_check: Instant,
    stop_reason: RecordingStopReason,
    frames_written: u64,
    finished: bool,
}

impl WriterState {
    fn append_sample(&mut self, sample: &CMSampleBuffer, kind: SampleKind) {
        if self.finished
            || self.control.stop_requested.load(Ordering::Acquire)
            || self.control.cancel_requested.load(Ordering::Acquire)
        {
            return;
        }
        // SAFETY: Reads PTS from live CoreMedia sample buffer delivered by SCStream/AVCapture.
        let raw_pts = unsafe { sample.presentation_time_stamp() };
        let raw_secs = unsafe { raw_pts.seconds() };
        if !raw_secs.is_finite() {
            return;
        }

        if self.control.paused.load(Ordering::Acquire) {
            if self.pause_started_secs.is_none() {
                self.pause_started_secs = Some(raw_secs);
            }
            return;
        } else if let Some(ps) = self.pause_started_secs.take() {
            self.paused_accum_secs += (raw_secs - ps).max(0.0);
        }

        if !self.session_started {
            if !matches!(kind, SampleKind::Video) {
                return;
            }
            self.first_pts_secs = raw_secs;
            // SAFETY: Starts AVAssetWriter writing and anchors session at t=0.
            unsafe {
                if !self.writer.0.startWriting() {
                    return;
                }
                self.writer.0.startSessionAtSourceTime(CMTime::new(0, 600));
            }
            self.session_started = true;
        }

        let adj_secs = (raw_secs - self.first_pts_secs - self.paused_accum_secs).max(0.0);
        let elapsed_ms = (adj_secs * 1000.0).round() as u64;
        self.control.elapsed_ms.store(elapsed_ms, Ordering::Release);

        if self.max_duration_ms > 0 && elapsed_ms >= self.max_duration_ms {
            self.stop_reason = RecordingStopReason::MaxDuration;
            self.control.stop_requested.store(true, Ordering::Release);
            return;
        }
        if self.last_disk_check.elapsed() >= DISK_CHECK_INTERVAL {
            self.last_disk_check = Instant::now();
            if let Some(free) = PlatformScreenRecording.free_disk_bytes(&self.parent_dir)
                && free < self.min_free_disk_bytes
            {
                self.stop_reason = RecordingStopReason::LowDiskSpace;
                self.control.stop_requested.store(true, Ordering::Release);
                return;
            }
            let part_len = fs::metadata(&self.part_path).map(|m| m.len()).unwrap_or(0);
            self.control
                .bytes_written
                .store(part_len, Ordering::Release);
        }

        if matches!(kind, SampleKind::MicAudio) && self.control.mic_muted.load(Ordering::Acquire) {
            return;
        }

        let input = match kind {
            SampleKind::Video => &self.video_input.0,
            SampleKind::SystemAudio => {
                let Some(i) = self.sys_audio_input.as_ref() else {
                    return;
                };
                &i.0
            }
            SampleKind::MicAudio => {
                let Some(i) = self.mic_audio_input.as_ref() else {
                    return;
                };
                &i.0
            }
        };

        // SAFETY: Checks readiness and appends sample retimed to paused-adjusted session origin.
        unsafe {
            if !input.isReadyForMoreMediaData() {
                if matches!(kind, SampleKind::Video) {
                    self.control.dropped_frames.fetch_add(1, Ordering::Relaxed);
                }
                return;
            }
            let new_pts = CMTime::with_seconds(adj_secs, 600);
            let timing = CMSampleTimingInfo {
                duration: sample.duration(),
                presentation_time_stamp: new_pts,
                decode_time_stamp: kCMTimeInvalid,
            };
            let mut copy_ptr: *mut CMSampleBuffer = std::ptr::null_mut();
            let status = CMSampleBuffer::create_copy_with_new_timing(
                None,
                sample,
                1,
                &timing,
                std::ptr::NonNull::from(&mut copy_ptr),
            );
            let appended = if status == 0 && !copy_ptr.is_null() {
                let retained = objc2_core_foundation::CFRetained::from_raw(
                    std::ptr::NonNull::new_unchecked(copy_ptr),
                );
                input.appendSampleBuffer(&retained)
            } else {
                false
            };
            if appended && matches!(kind, SampleKind::Video) {
                self.frames_written = self.frames_written.saturating_add(1);
                self.control
                    .frames_written
                    .store(self.frames_written, Ordering::Release);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum SampleKind {
    Video,
    SystemAudio,
    MicAudio,
}

struct DelegateIvars {
    state: Arc<Mutex<WriterState>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SniparkRecorderDelegate"]
    #[ivars = DelegateIvars]
    struct RecorderDelegate;

    unsafe impl NSObjectProtocol for RecorderDelegate {}

    unsafe impl SCStreamOutput for RecorderDelegate {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn stream_did_output_sample_buffer(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            output_type: SCStreamOutputType,
        ) {
            let kind = if output_type == SCStreamOutputType::Screen {
                SampleKind::Video
            } else if output_type == SCStreamOutputType::Audio {
                SampleKind::SystemAudio
            } else {
                return;
            };
            if let Ok(mut st) = self.ivars().state.lock() {
                st.append_sample(sample_buffer, kind);
            }
        }
    }

    unsafe impl AVCaptureAudioDataOutputSampleBufferDelegate for RecorderDelegate {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        unsafe fn capture_output_did_output_sample_buffer(
            &self,
            _output: &objc2_av_foundation::AVCaptureOutput,
            sample_buffer: &CMSampleBuffer,
            _connection: &objc2_av_foundation::AVCaptureConnection,
        ) {
            if let Ok(mut st) = self.ivars().state.lock() {
                st.append_sample(sample_buffer, SampleKind::MicAudio);
            }
        }
    }
);

impl RecorderDelegate {
    fn new(state: Arc<Mutex<WriterState>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(DelegateIvars { state });
        // SAFETY: Initializes NSObject subclass with valid DelegateIvars.
        unsafe { msg_send![super(this), init] }
    }
}

struct MacosMp4Session {
    output_path: PathBuf,
    part_path: PathBuf,
    width: u32,
    height: u32,
    control: Arc<RecordingControl>,
    stream: Option<SendObj<Retained<SCStream>>>,
    mic_session: Option<SendObj<Retained<AVCaptureSession>>>,
    _delegate: SendObj<Retained<RecorderDelegate>>,
    _queue: SendObj<DispatchRetained<DispatchQueue>>,
    state: Arc<Mutex<WriterState>>,
}

impl MacosMp4Session {
    fn stop_sources(&mut self) {
        if let Some(mic) = self.mic_session.take() {
            // SAFETY: Stops active AVCaptureSession cleanly.
            unsafe { mic.0.stopRunning() };
        }
        if let Some(stream) = self.stream.take() {
            let (tx, rx) = mpsc::sync_channel::<()>(1);
            let block = RcBlock::new(move |_err: *mut NSError| {
                let _ = tx.send(());
            });
            // SAFETY: Stops SCStream capture and waits briefly for pending callbacks to drain.
            unsafe { stream.0.stopCaptureWithCompletionHandler(Some(&block)) };
            let _ = rx.recv_timeout(Duration::from_secs(3));
        }
    }
}

impl Mp4RecordingSession for MacosMp4Session {
    fn finish(&mut self) -> Result<RecordingSummary, String> {
        self.control.stop_requested.store(true, Ordering::Release);
        self.control.set_phase(RecordingPhase::Finalizing);
        self.stop_sources();

        let (writer, frames_written, stop_reason) = {
            let mut st = self
                .state
                .lock()
                .map_err(|_| "writer state poisoned".to_string())?;
            st.finished = true;
            if !st.session_started || st.frames_written == 0 {
                unsafe { st.writer.0.cancelWriting() };
                let _ = fs::remove_file(&self.part_path);
                return Err("no video frames captured".into());
            }
            // SAFETY: Marks all configured inputs finished before AVAssetWriter finalization.
            unsafe {
                st.video_input.0.markAsFinished();
                if let Some(s) = st.sys_audio_input.as_ref() {
                    s.0.markAsFinished();
                }
                if let Some(m) = st.mic_audio_input.as_ref() {
                    m.0.markAsFinished();
                }
            }
            (
                SendObj(st.writer.0.clone()),
                st.frames_written,
                st.stop_reason,
            )
        };

        let (fin_tx, fin_rx) = mpsc::sync_channel::<()>(1);
        let fin_block = RcBlock::new(move || {
            let _ = fin_tx.send(());
        });
        // SAFETY: Finalizes MP4 container index asynchronously on AVAssetWriter.
        unsafe { writer.0.finishWritingWithCompletionHandler(&fin_block) };
        let _ = fin_rx.recv_timeout(Duration::from_secs(10));

        let status = unsafe { writer.0.status() };
        if status != AVAssetWriterStatus::Completed {
            let err_msg = unsafe {
                writer
                    .0
                    .error()
                    .map(|e| e.localizedDescription().to_string())
                    .unwrap_or_else(|| "AVAssetWriter failed to finalize".into())
            };
            let _ = fs::remove_file(&self.part_path);
            return Err(err_msg);
        }

        if self.output_path.exists() {
            let _ = fs::remove_file(&self.output_path);
        }
        fs::rename(&self.part_path, &self.output_path)
            .map_err(|e| format!("publish mp4 file failed: {e}"))?;
        let bytes = fs::metadata(&self.output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        let duration_ms = self.control.elapsed_ms.load(Ordering::Acquire);
        let dropped = self.control.dropped_frames.load(Ordering::Acquire);

        Ok(RecordingSummary {
            output_path: self.output_path.clone(),
            format: RecordingFormat::Mp4,
            width: self.width,
            height: self.height,
            duration_ms,
            bytes,
            frames: frames_written,
            dropped_frames: dropped,
            stop_reason,
        })
    }

    fn cancel(&mut self) {
        self.control.cancel_requested.store(true, Ordering::Release);
        self.stop_sources();
        if let Ok(mut st) = self.state.lock() {
            st.finished = true;
            // SAFETY: Cancels active AVAssetWriter and discards temp output.
            unsafe { st.writer.0.cancelWriting() };
        }
        let _ = fs::remove_file(&self.part_path);
    }
}

impl Drop for MacosMp4Session {
    fn drop(&mut self) {
        if self.stream.is_some() || self.mic_session.is_some() {
            self.cancel();
        }
    }
}

fn build_asset_writer(
    part_path: &Path,
    width: u32,
    height: u32,
    bitrate: u32,
    enable_sys_audio: bool,
    enable_mic: bool,
) -> Result<
    (
        Retained<AVAssetWriter>,
        Retained<AVAssetWriterInput>,
        Option<Retained<AVAssetWriterInput>>,
        Option<Retained<AVAssetWriterInput>>,
    ),
    String,
> {
    // SAFETY: Configures AVAssetWriter with H.264 video and optional AAC audio tracks.
    unsafe {
        let ns_path = NSString::from_str(&part_path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);
        let file_type = AVFileTypeMPEG4.ok_or_else(|| "AVFileTypeMPEG4 unavailable".to_string())?;
        let writer =
            AVAssetWriter::initWithURL_fileType_error(AVAssetWriter::alloc(), &url, file_type)
                .map_err(|e| format!("AVAssetWriter init failed: {e}"))?;

        let v_media = AVMediaTypeVideo.ok_or_else(|| "AVMediaTypeVideo unavailable".to_string())?;
        let k_codec = AVVideoCodecKey.ok_or_else(|| "AVVideoCodecKey unavailable".to_string())?;
        let v_h264 =
            AVVideoCodecTypeH264.ok_or_else(|| "AVVideoCodecTypeH264 unavailable".to_string())?;
        let k_width = AVVideoWidthKey.ok_or_else(|| "AVVideoWidthKey unavailable".to_string())?;
        let k_height =
            AVVideoHeightKey.ok_or_else(|| "AVVideoHeightKey unavailable".to_string())?;
        let k_comp = AVVideoCompressionPropertiesKey
            .ok_or_else(|| "AVVideoCompressionPropertiesKey unavailable".to_string())?;
        let k_bitrate = AVVideoAverageBitRateKey
            .ok_or_else(|| "AVVideoAverageBitRateKey unavailable".to_string())?;

        let n_bitrate = NSNumber::numberWithUnsignedInt(bitrate);
        let n_width = NSNumber::numberWithUnsignedInt(width);
        let n_height = NSNumber::numberWithUnsignedInt(height);
        let comp_props: Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
            NSDictionary::from_slices(&[k_bitrate], &[n_bitrate.as_ref()]);
        let video_settings: Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
            NSDictionary::from_slices(
                &[k_codec, k_width, k_height, k_comp],
                &[
                    v_h264.as_ref(),
                    n_width.as_ref(),
                    n_height.as_ref(),
                    comp_props.as_ref(),
                ],
            );
        let video_input = AVAssetWriterInput::initWithMediaType_outputSettings(
            AVAssetWriterInput::alloc(),
            v_media,
            Some(&video_settings),
        );
        video_input.setExpectsMediaDataInRealTime(true);
        if !writer.canAddInput(&video_input) {
            return Err("AVAssetWriter rejected video input".into());
        }
        writer.addInput(&video_input);

        let make_audio_input = || -> Option<Retained<AVAssetWriterInput>> {
            let a_media = AVMediaTypeAudio?;
            let k_fmt = NSString::from_str("AVFormatIDKey");
            let k_rate = NSString::from_str("AVSampleRateKey");
            let k_ch = NSString::from_str("AVNumberOfChannelsKey");
            let k_br = NSString::from_str("AVEncoderBitRateKey");
            let n_fmt = NSNumber::numberWithUnsignedInt(AUDIO_FORMAT_AAC);
            let n_rate = NSNumber::numberWithLongLong(AUDIO_SAMPLE_RATE);
            let n_ch = NSNumber::numberWithLongLong(AUDIO_CHANNELS);
            let n_br = NSNumber::numberWithUnsignedInt(128_000);
            let settings: Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
                NSDictionary::from_slices(
                    &[&*k_fmt, &*k_rate, &*k_ch, &*k_br],
                    &[
                        n_fmt.as_ref(),
                        n_rate.as_ref(),
                        n_ch.as_ref(),
                        n_br.as_ref(),
                    ],
                );
            let input = AVAssetWriterInput::initWithMediaType_outputSettings(
                AVAssetWriterInput::alloc(),
                a_media,
                Some(&settings),
            );
            input.setExpectsMediaDataInRealTime(true);
            if writer.canAddInput(&input) {
                writer.addInput(&input);
                Some(input)
            } else {
                None
            }
        };

        let sys_in = enable_sys_audio.then(make_audio_input).flatten();
        let mic_in = enable_mic.then(make_audio_input).flatten();

        Ok((writer, video_input, sys_in, mic_in))
    }
}

fn start_mic_capture_session(
    delegate: &RecorderDelegate,
    queue: &DispatchQueue,
) -> Option<Retained<AVCaptureSession>> {
    // SAFETY: Configures AVCaptureSession for default microphone (compatible with macOS 13+).
    unsafe {
        let a_media = AVMediaTypeAudio?;
        let device = AVCaptureDevice::defaultDeviceWithMediaType(a_media)?;
        let input =
            AVCaptureDeviceInput::initWithDevice_error(AVCaptureDeviceInput::alloc(), &device)
                .ok()?;
        let output = AVCaptureAudioDataOutput::new();
        let session = AVCaptureSession::new();
        session.beginConfiguration();
        let ok_in = session.canAddInput(&input);
        let ok_out = session.canAddOutput(&output);
        if ok_in && ok_out {
            session.addInput(&input);
            session.addOutput(&output);
            let proto = ProtocolObject::from_ref(delegate);
            output.setSampleBufferDelegate_queue(Some(proto), Some(queue));
        }
        session.commitConfiguration();
        if ok_in && ok_out {
            session.startRunning();
            Some(session)
        } else {
            None
        }
    }
}

fn part_path_for(output_path: &Path) -> PathBuf {
    let mut name = output_path.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}
