use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use image::RgbaImage;
use image::imageops::{FilterType, resize};
use snipark_capture::{
    ClickRipple, Mp4RecordingSession, PermissionState, PixelBuffer, PixelRect, RecordingControl,
    RecordingPhase, RecordingSessionConfig, RecordingStopReason, RecordingSummary,
    ScreenRecordingPort, composite_ripples_and_cursor, compute_output_dimensions,
    estimate_mp4_bitrate_bps,
};
use snipark_domain::RecordingFormat;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient,
    IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture,
    eConsole, eRender,
};
use windows::Win32::Media::MediaFoundation::{
    IMFSinkWriter, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_TRANSCODE_CONTAINERTYPE, MF_VERSION,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Audio,
    MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup, MFTranscodeContainerType_MPEG4,
    MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows::core::{Interface, PCWSTR};

use crate::win_common::GdiDibCapture;

const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u16 = 2;
const AUDIO_BITS_PER_SAMPLE: u16 = 16;
const AUDIO_BLOCK_ALIGN: u16 = AUDIO_CHANNELS * (AUDIO_BITS_PER_SAMPLE / 8);
const AUDIO_AVG_BYTES_PER_SEC: u32 = AUDIO_SAMPLE_RATE * (AUDIO_BLOCK_ALIGN as u32);
const DISK_CHECK_INTERVAL: Duration = Duration::from_secs(1);

pub struct PlatformScreenRecording;

impl ScreenRecordingPort for PlatformScreenRecording {
    fn supports_mp4(&self) -> bool {
        true
    }

    fn mic_permission_state(&self) -> PermissionState {
        // Windows grants standard Win32 desktop apps WASAPI mic access per OS Privacy toggle;
        // errors are surfaced immediately if disabled in Windows Settings.
        PermissionState::Granted
    }

    fn request_mic_permission(&self) -> bool {
        true
    }

    fn open_mic_settings(&self) {
        let target: Vec<u16> = OsString::from("ms-settings:privacy-microphone")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let op: Vec<u16> = OsString::from("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: Invokes standard Windows shell URI handler for microphone privacy settings.
        unsafe {
            let _ = windows::Win32::UI::Shell::ShellExecuteW(
                None,
                PCWSTR(op.as_ptr()),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            );
        }
    }

    fn left_mouse_button_down(&self) -> bool {
        // SAFETY: Read-only Win32 key state check for click-highlight ripple timing.
        unsafe { (GetAsyncKeyState(i32::from(VK_LBUTTON.0)) as u16 & 0x8000) != 0 }
    }

    fn free_disk_bytes(&self, dir: &Path) -> Option<u64> {
        let probe = if dir.exists() {
            dir
        } else {
            dir.parent().unwrap_or(dir)
        };
        let wide: Vec<u16> = probe
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_avail = 0u64;
        // SAFETY: Read-only disk free space query using NUL-terminated UTF-16 path.
        let ok = unsafe {
            GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free_avail), None, None)
        };
        ok.is_ok().then_some(free_avail)
    }

    fn start_mp4_recording(
        &self,
        config: RecordingSessionConfig,
        control: Arc<RecordingControl>,
    ) -> Result<Box<dyn Mp4RecordingSession>, String> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let (done_tx, done_rx) = mpsc::sync_channel::<Result<RecordingSummary, String>>(1);
        let ctrl_thread = control.clone();

        let worker = std::thread::Builder::new()
            .name("snipark-mp4-rec".into())
            .spawn(move || {
                let res = run_windows_mp4_session(config, ctrl_thread, ready_tx);
                let _ = done_tx.send(res);
            })
            .map_err(|e| format!("spawn mp4 recorder thread failed: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Box::new(WindowsMp4Session {
                control,
                done_rx,
                worker: Some(worker),
            })),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                control.cancel_requested.store(true, Ordering::Release);
                let _ = worker.join();
                Err("MP4 recorder startup timed out".into())
            }
        }
    }
}

struct WindowsMp4Session {
    control: Arc<RecordingControl>,
    done_rx: mpsc::Receiver<Result<RecordingSummary, String>>,
    worker: Option<JoinHandle<()>>,
}

impl Mp4RecordingSession for WindowsMp4Session {
    fn finish(&mut self) -> Result<RecordingSummary, String> {
        self.control.stop_requested.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.done_rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| "MP4 finalize timed out".to_string())?
    }

    fn cancel(&mut self) {
        self.control.cancel_requested.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
    (u64::from(hi) << 32) | u64::from(lo)
}

fn part_path_for(output_path: &Path) -> PathBuf {
    let parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = output_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("recording");
    match output_path.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => parent.join(format!("{stem}.part.{ext}")),
        _ => parent.join(format!("{stem}.part.mp4")),
    }
}

/// Computes monitor-local `(crop_x, crop_y, width, height)` if `region` fits completely inside
/// `monitor_rect`. Returns `None` when the region spans multiple monitors or is empty so the
/// caller falls back cleanly to multi-monitor GDI virtual-screen capture.
fn compute_single_monitor_crop(
    region: PixelRect,
    monitor_rect: (i32, i32, i32, i32),
) -> Option<(u32, u32, u32, u32)> {
    if region.width == 0 || region.height == 0 {
        return None;
    }
    let reg_right = region.x.checked_add(i32::try_from(region.width).ok()?)?;
    let reg_bottom = region.y.checked_add(i32::try_from(region.height).ok()?)?;
    let (mon_l, mon_t, mon_r, mon_b) = monitor_rect;
    if region.x < mon_l || region.y < mon_t || reg_right > mon_r || reg_bottom > mon_b {
        return None;
    }
    let crop_x = u32::try_from(region.x - mon_l).ok()?;
    let crop_y = u32::try_from(region.y - mon_t).ok()?;
    Some((crop_x, crop_y, region.width, region.height))
}

/// Hardware-accelerated Windows Graphics Capture (WGC) + Direct3D 11 region capturer.
/// Uses GPU-side `CopySubresourceRegion` into a region-sized `D3D11_USAGE_STAGING` texture so
/// CPU readback transfers ONLY the selected recording area (zero full-monitor CPU copy) and
/// reuses the last captured frame automatically while the desktop is static.
struct WgcRegionCapturer {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    _item: GraphicsCaptureItem,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    staging_tex: ID3D11Texture2D,
    pool_size: SizeInt32,
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
    native_cursor_active: bool,
    last_frame_bgra: Vec<u8>,
}

impl WgcRegionCapturer {
    fn open(region: PixelRect, record_cursor: bool) -> Result<Self, String> {
        let supported = GraphicsCaptureSession::IsSupported().unwrap_or(false);
        if !supported {
            return Err("Windows.Graphics.Capture is not supported on this OS".into());
        }

        let reg_w_i32 = i32::try_from(region.width).map_err(|_| "invalid region width")?;
        let reg_h_i32 = i32::try_from(region.height).map_err(|_| "invalid region height")?;
        let query_rc = RECT {
            left: region.x,
            top: region.y,
            right: region.x.saturating_add(reg_w_i32),
            bottom: region.y.saturating_add(reg_h_i32),
        };

        // SAFETY: Read-only Win32 monitor lookup for physical recording bounds.
        let (hmonitor, mon_rect) = unsafe {
            let hmon = MonitorFromRect(&query_rc, MONITOR_DEFAULTTONULL);
            if hmon.is_invalid() {
                return Err("recording region does not intersect any display".into());
            }
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
                return Err("GetMonitorInfoW failed".into());
            }
            (
                hmon,
                (
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcMonitor.right,
                    mi.rcMonitor.bottom,
                ),
            )
        };

        let Some((crop_x, crop_y, crop_w, crop_h)) = compute_single_monitor_crop(region, mon_rect)
        else {
            return Err("recording region spans multiple monitors; falling back to GDI".into());
        };

        // SAFETY: Creates hardware D3D11 device + WinRT interop device + WGC monitor capture
        // session strictly on the dedicated MTA/WinRT recording worker thread.
        unsafe {
            let mut device_opt: Option<ID3D11Device> = None;
            let mut context_opt: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device_opt),
                None,
                Some(&mut context_opt),
            )
            .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;
            let device = device_opt.ok_or_else(|| "D3D11CreateDevice returned null device")?;
            let context = context_opt.ok_or_else(|| "D3D11CreateDevice returned null context")?;

            let dxgi_device: IDXGIDevice = device
                .cast()
                .map_err(|e| format!("cast IDXGIDevice failed: {e}"))?;
            let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
                .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice failed: {e}"))?;
            let winrt_device: IDirect3DDevice = inspectable
                .cast()
                .map_err(|e| format!("cast IDirect3DDevice failed: {e}"))?;

            let interop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .map_err(|e| format!("IGraphicsCaptureItemInterop factory failed: {e}"))?;
            let item: GraphicsCaptureItem = interop
                .CreateForMonitor(hmonitor)
                .map_err(|e| format!("CreateForMonitor failed: {e}"))?;
            let item_size = item
                .Size()
                .map_err(|e| format!("GraphicsCaptureItem::Size failed: {e}"))?;
            if item_size.Width <= 0 || item_size.Height <= 0 {
                return Err("GraphicsCaptureItem returned empty dimensions".into());
            }

            let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                item_size,
            )
            .map_err(|e| format!("Direct3D11CaptureFramePool::CreateFreeThreaded failed: {e}"))?;
            let session = frame_pool
                .CreateCaptureSession(&item)
                .map_err(|e| format!("CreateCaptureSession failed: {e}"))?;

            // Suppress Windows yellow capture border when supported (Win10 2104+ / Win11).
            let _ = session.SetIsBorderRequired(false);

            // Configure native OS cursor capture (Win10 2004+ / Win11). If the user explicitly
            // hid the cursor but the OS lacks `SetIsCursorCaptureEnabled`, fall back to GDI so
            // cursor hiding still behaves accurately.
            let native_cursor_active = session.SetIsCursorCaptureEnabled(record_cursor).is_ok();
            if !record_cursor && !native_cursor_active {
                let _ = session.Close();
                let _ = frame_pool.Close();
                return Err("OS does not support hiding cursor in WGC; falling back to GDI".into());
            }

            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: crop_w,
                Height: crop_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging_opt: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))
                .map_err(|e| format!("CreateTexture2D staging failed: {e}"))?;
            let staging_tex =
                staging_opt.ok_or_else(|| "CreateTexture2D returned null staging texture")?;

            session
                .StartCapture()
                .map_err(|e| format!("GraphicsCaptureSession::StartCapture failed: {e}"))?;

            Ok(Self {
                _device: device,
                context,
                winrt_device,
                _item: item,
                frame_pool,
                session,
                staging_tex,
                pool_size: item_size,
                crop_x,
                crop_y,
                crop_w,
                crop_h,
                native_cursor_active,
                last_frame_bgra: Vec::new(),
            })
        }
    }

    /// Reads the latest DWM frame via GPU region copy (`CopySubresourceRegion`), or reuses the
    /// previous frame when the desktop has not changed. Returns `Ok(None)` only before the very
    /// first WGC frame arrives so the caller can briefly fall back to GDI on tick 0.
    fn capture_region_bgra(&mut self) -> Result<Option<&[u8]>, String> {
        let mut latest_frame = None;
        loop {
            match self.frame_pool.TryGetNextFrame() {
                Ok(frame) => {
                    if let Some(prev) = latest_frame.replace(frame) {
                        let _ = prev.Close();
                    }
                }
                Err(err) if err.code().0 == 0 => break,
                Err(err) => return Err(format!("TryGetNextFrame failed: {err}")),
            }
        }

        let Some(frame) = latest_frame else {
            return if self.last_frame_bgra.is_empty() {
                Ok(None)
            } else {
                Ok(Some(&self.last_frame_bgra))
            };
        };

        let copy_res: Result<(), String> = (|| {
            if let Ok(content_size) = frame.ContentSize()
                && content_size.Width > 0
                && content_size.Height > 0
                && (content_size.Width != self.pool_size.Width
                    || content_size.Height != self.pool_size.Height)
            {
                let _ = self.frame_pool.Recreate(
                    &self.winrt_device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    2,
                    content_size,
                );
                self.pool_size = content_size;
            }

            let surface = frame
                .Surface()
                .map_err(|e| format!("Direct3D11CaptureFrame::Surface failed: {e}"))?;
            let access: IDirect3DDxgiInterfaceAccess = surface
                .cast()
                .map_err(|e| format!("cast IDirect3DDxgiInterfaceAccess failed: {e}"))?;

            // SAFETY: Copies ONLY the cropped recording rectangle on GPU into our region-sized
            // CPU-readable staging texture, maps it, copies row-by-row honoring `RowPitch`, and
            // immediately unmaps before releasing the WGC frame.
            unsafe {
                let src_tex: ID3D11Texture2D = access
                    .GetInterface()
                    .map_err(|e| format!("GetInterface ID3D11Texture2D failed: {e}"))?;
                let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                src_tex.GetDesc(&mut src_desc);
                if self.crop_x >= src_desc.Width || self.crop_y >= src_desc.Height {
                    return Err("WGC capture surface smaller than crop origin".into());
                }
                let copy_w = self.crop_w.min(src_desc.Width - self.crop_x);
                let copy_h = self.crop_h.min(src_desc.Height - self.crop_y);
                if copy_w == 0 || copy_h == 0 {
                    return Err("WGC crop region became empty".into());
                }

                let crop_box = D3D11_BOX {
                    left: self.crop_x,
                    top: self.crop_y,
                    front: 0,
                    right: self.crop_x + copy_w,
                    bottom: self.crop_y + copy_h,
                    back: 1,
                };
                self.context.CopySubresourceRegion(
                    &self.staging_tex,
                    0,
                    0,
                    0,
                    0,
                    &src_tex,
                    0,
                    Some(&crop_box),
                );

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&self.staging_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| format!("ID3D11DeviceContext::Map failed: {e}"))?;
                if mapped.pData.is_null() {
                    self.context.Unmap(&self.staging_tex, 0);
                    return Err("D3D11 Map returned null data pointer".into());
                }

                let dst_stride = (self.crop_w as usize) * 4;
                let total_bytes = dst_stride * (self.crop_h as usize);
                if self.last_frame_bgra.len() != total_bytes {
                    self.last_frame_bgra.resize(total_bytes, 0);
                }
                let copy_row_bytes = (copy_w as usize) * 4;
                let src_pitch = mapped.RowPitch as usize;
                let src_base = mapped.pData.cast::<u8>();
                for y in 0..(copy_h as usize) {
                    let src_row =
                        std::slice::from_raw_parts(src_base.add(y * src_pitch), copy_row_bytes);
                    let dst_off = y * dst_stride;
                    self.last_frame_bgra[dst_off..dst_off + copy_row_bytes]
                        .copy_from_slice(src_row);
                }

                self.context.Unmap(&self.staging_tex, 0);
            }
            Ok(())
        })();

        let _ = frame.Close();
        copy_res?;
        Ok(Some(&self.last_frame_bgra))
    }
}

impl Drop for WgcRegionCapturer {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}

struct FramePostProcess<'a> {
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
    region_origin: (i32, i32),
    cursor_phys: Option<(i32, i32)>,
    draw_cursor: bool,
    ripples: &'a [ClickRipple],
    elapsed_ms: u64,
}

fn prepare_mp4_frame_bgra(bgra_src: &[u8], spec: FramePostProcess<'_>) -> Vec<u8> {
    if !spec.draw_cursor
        && spec.ripples.is_empty()
        && spec.src_w == spec.out_w
        && spec.src_h == spec.out_h
    {
        return bgra_src.to_vec();
    }

    let mut rgba = vec![0u8; bgra_src.len()];
    for (dst, src) in rgba
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(bgra_src.as_chunks::<4>().0.iter())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }

    if let Ok(mut buf) = PixelBuffer::new(spec.src_w, spec.src_h, rgba) {
        composite_ripples_and_cursor(
            &mut buf,
            spec.region_origin,
            spec.cursor_phys,
            spec.draw_cursor,
            spec.ripples,
            spec.elapsed_ms,
        );
        let scaled = if buf.width != spec.out_w || buf.height != spec.out_h {
            if let Some(src_img) = RgbaImage::from_raw(buf.width, buf.height, buf.rgba) {
                resize(&src_img, spec.out_w, spec.out_h, FilterType::Triangle).into_raw()
            } else {
                Vec::new()
            }
        } else {
            buf.rgba
        };
        let mut out_bgra = vec![0u8; scaled.len()];
        for (dst, src) in out_bgra
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(scaled.as_chunks::<4>().0.iter())
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        out_bgra
    } else {
        bgra_src.to_vec()
    }
}

struct WasapiCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl WasapiCapture {
    fn open(loopback: bool) -> Result<Self, String> {
        // SAFETY: Opens default shared-mode WASAPI endpoint with AUTOCONVERTPCM to 48kHz stereo S16LE.
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;
            let flow = if loopback { eRender } else { eCapture };
            let device = enumerator
                .GetDefaultAudioEndpoint(flow, eConsole)
                .map_err(|e| format!("GetDefaultAudioEndpoint failed: {e}"))?;
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioClient failed: {e}"))?;

            let wfx = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: AUDIO_CHANNELS,
                nSamplesPerSec: AUDIO_SAMPLE_RATE,
                nAvgBytesPerSec: AUDIO_AVG_BYTES_PER_SEC,
                nBlockAlign: AUDIO_BLOCK_ALIGN,
                wBitsPerSample: AUDIO_BITS_PER_SAMPLE,
                cbSize: 0,
            };
            let mut flags =
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if loopback {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            // 200ms shared buffer (in 100ns units)
            let buffer_duration_hns = 2_000_000i64;
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    buffer_duration_hns,
                    0,
                    &wfx,
                    None,
                )
                .map_err(|e| format!("IAudioClient::Initialize failed: {e}"))?;
            let capture: IAudioCaptureClient = client
                .GetService()
                .map_err(|e| format!("GetService IAudioCaptureClient failed: {e}"))?;
            client
                .Start()
                .map_err(|e| format!("IAudioClient::Start failed: {e}"))?;
            Ok(Self { client, capture })
        }
    }

    fn drain_pcm(&self, mute: bool) -> Vec<i16> {
        let mut out = Vec::new();
        // SAFETY: Reads queued PCM packets from active started IAudioCaptureClient and immediately releases.
        unsafe {
            loop {
                let Ok(packet_len) = self.capture.GetNextPacketSize() else {
                    break;
                };
                if packet_len == 0 {
                    break;
                }
                let mut data_ptr = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                if self
                    .capture
                    .GetBuffer(&mut data_ptr, &mut frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                let samples = (frames as usize) * usize::from(AUDIO_CHANNELS);
                if mute
                    || (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                    || data_ptr.is_null()
                {
                    out.resize(out.len() + samples, 0i16);
                } else {
                    let byte_len = samples * 2;
                    let bytes = std::slice::from_raw_parts(data_ptr, byte_len);
                    out.reserve(samples);
                    for pair in bytes.as_chunks::<2>().0 {
                        out.push(i16::from_le_bytes([pair[0], pair[1]]));
                    }
                }
                let _ = self.capture.ReleaseBuffer(frames);
            }
        }
        out
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        // SAFETY: Stops active WASAPI stream before releasing COM interface.
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

struct ComMfGuard {
    mf_started: bool,
    com_started: bool,
    ro_started: bool,
}

impl Drop for ComMfGuard {
    fn drop(&mut self) {
        // SAFETY: Paired with successful MFStartup / CoInitializeEx / RoInitialize on this worker thread.
        unsafe {
            if self.mf_started {
                let _ = MFShutdown();
            }
            if self.com_started {
                CoUninitialize();
            }
            if self.ro_started {
                RoUninitialize();
            }
        }
    }
}

fn run_windows_mp4_session(
    config: RecordingSessionConfig,
    control: Arc<RecordingControl>,
    ready_tx: mpsc::SyncSender<Result<(), String>>,
) -> Result<RecordingSummary, String> {
    if let Some(parent) = config.output_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create recording dir failed: {e}"))?;
    }
    let part_path = part_path_for(&config.output_path);
    let _ = fs::remove_file(&part_path);

    // SAFETY: Initializes WinRT MTA (which also initializes COM MTA for WASAPI/MF) strictly on
    // this dedicated worker thread, falling back to CoInitializeEx if WinRT init is unavailable.
    let ro_ok = unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() };
    let com_ok = if ro_ok {
        false
    } else {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() }
    };
    let mf_ok = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() };
    let _guard = ComMfGuard {
        mf_started: mf_ok,
        com_started: com_ok,
        ro_started: ro_ok,
    };
    if !mf_ok {
        let err = "MFStartup failed".to_string();
        let _ = ready_tx.send(Err(err.clone()));
        return Err(err);
    }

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

    let enable_audio = config.record_mic || config.record_system_audio;
    let init_writer = |hw: bool| -> Result<(IMFSinkWriter, u32, Option<u32>), String> {
        let _ = fs::remove_file(&part_path);
        let (writer, video_stream, audio_stream) =
            setup_sink_writer(&part_path, out_w, out_h, fps, bitrate, enable_audio, hw)?;
        // SAFETY: Begins Media Foundation SinkWriter session after streams & input types are configured.
        unsafe { writer.BeginWriting() }
            .map_err(|e| format!("IMFSinkWriter::BeginWriting failed: {e}"))?;
        Ok((writer, video_stream, audio_stream))
    };

    let (writer, video_stream, audio_stream) = match init_writer(true) {
        Ok(v) => v,
        Err(hw_err) => {
            eprintln!("snipark: MF hardware SinkWriter failed ({hw_err}); retrying software MFT");
            match init_writer(false) {
                Ok(v) => v,
                Err(sw_err) => {
                    let _ = fs::remove_file(&part_path);
                    let err = format!("{sw_err} (hw: {hw_err})");
                    let _ = ready_tx.send(Err(err.clone()));
                    return Err(err);
                }
            }
        }
    };

    let mut wgc_cap = if ro_ok {
        match WgcRegionCapturer::open(config.region, config.record_cursor) {
            Ok(cap) => Some(cap),
            Err(err) => {
                eprintln!("snipark: WGC+D3D11 init skipped ({err}); using GDI capture fallback");
                None
            }
        }
    } else {
        None
    };

    let mic_cap = if config.record_mic && audio_stream.is_some() {
        match WasapiCapture::open(false) {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("snipark: WASAPI mic open skipped: {e}");
                None
            }
        }
    } else {
        None
    };
    let sys_cap = if config.record_system_audio && audio_stream.is_some() {
        match WasapiCapture::open(true) {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("snipark: WASAPI loopback open skipped: {e}");
                None
            }
        }
    } else {
        None
    };

    let _ = ready_tx.send(Ok(()));
    control.set_phase(RecordingPhase::Recording);

    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    let frame_dur_hns = (10_000_000i64 / i64::from(fps)).max(10_000);
    let mut start_instant = Instant::now();
    let mut paused_accum = Duration::ZERO;
    let mut pause_started: Option<Instant> = None;
    let mut next_tick = Instant::now();
    let mut last_disk_check = Instant::now();
    let mut audio_cursor_hns = 0i64;
    let mut frames_written = 0u64;
    let mut prev_lbtn = false;
    let mut ripples: Vec<ClickRipple> = Vec::new();
    let mut stop_reason = RecordingStopReason::Completed;

    let disk_probe = PlatformScreenRecording;
    let parent_dir = config
        .output_path
        .parent()
        .unwrap_or_else(|| Path::new("."));

    loop {
        if control.cancel_requested.load(Ordering::Acquire) {
            stop_reason = RecordingStopReason::Cancelled;
            break;
        }
        if control.stop_requested.load(Ordering::Acquire) {
            break;
        }

        let is_paused = control.paused.load(Ordering::Acquire);
        if is_paused {
            if pause_started.is_none() {
                pause_started = Some(Instant::now());
            }
            // Drain audio buffers while paused so stale audio never bursts on resume.
            if let Some(m) = mic_cap.as_ref() {
                let _ = m.drain_pcm(true);
            }
            if let Some(s) = sys_cap.as_ref() {
                let _ = s.drain_pcm(true);
            }
            std::thread::sleep(Duration::from_millis(25));
            next_tick = Instant::now();
            continue;
        } else if let Some(ps) = pause_started.take() {
            paused_accum += ps.elapsed();
            next_tick = Instant::now();
            if frames_written == 0 {
                start_instant = Instant::now();
                paused_accum = Duration::ZERO;
            }
        }

        let active_elapsed = start_instant.elapsed().saturating_sub(paused_accum);
        let elapsed_ms = active_elapsed.as_millis() as u64;
        control.elapsed_ms.store(elapsed_ms, Ordering::Release);

        if config.max_duration_ms > 0 && elapsed_ms >= config.max_duration_ms {
            stop_reason = RecordingStopReason::MaxDuration;
            break;
        }

        if last_disk_check.elapsed() >= DISK_CHECK_INTERVAL {
            last_disk_check = Instant::now();
            if let Some(free) = disk_probe.free_disk_bytes(parent_dir)
                && free < config.min_free_disk_bytes
            {
                stop_reason = RecordingStopReason::LowDiskSpace;
                break;
            }
            let part_len = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
            control.bytes_written.store(part_len, Ordering::Release);
        }

        let cursor_phys = query_cursor_phys();
        let lbtn = disk_probe.left_mouse_button_down();
        if config.click_highlight
            && lbtn
            && !prev_lbtn
            && let Some((cx, cy)) = cursor_phys
        {
            ripples.push(ClickRipple {
                phys_x: cx,
                phys_y: cy,
                start_ms: elapsed_ms,
            });
        }
        prev_lbtn = lbtn;
        ripples.retain(|r| elapsed_ms.saturating_sub(r.start_ms) <= 450);

        let mut prepared_frame: Option<Vec<u8>> = None;
        if let Some(wgc) = wgc_cap.as_mut() {
            let draw_cursor = config.record_cursor && !wgc.native_cursor_active;
            match wgc.capture_region_bgra() {
                Ok(Some(bgra_src)) => {
                    prepared_frame = Some(prepare_mp4_frame_bgra(
                        bgra_src,
                        FramePostProcess {
                            src_w: config.region.width,
                            src_h: config.region.height,
                            out_w,
                            out_h,
                            region_origin: (config.region.x, config.region.y),
                            cursor_phys,
                            draw_cursor,
                            ripples: &ripples,
                            elapsed_ms,
                        },
                    ));
                }
                Ok(None) => {
                    // First WGC frame not yet posted by DWM; use GDI for this tick.
                }
                Err(err) => {
                    eprintln!("snipark: WGC frame read failed ({err}); falling back to GDI");
                    wgc_cap = None;
                }
            }
        }

        if prepared_frame.is_none()
            && let Some(cap) = GdiDibCapture::capture(
                config.region.x,
                config.region.y,
                config.region.width as i32,
                config.region.height as i32,
            )
            && let Some(bgra_src) = cap.pixels()
        {
            prepared_frame = Some(prepare_mp4_frame_bgra(
                bgra_src,
                FramePostProcess {
                    src_w: cap.width as u32,
                    src_h: cap.height as u32,
                    out_w,
                    out_h,
                    region_origin: (config.region.x, config.region.y),
                    cursor_phys,
                    draw_cursor: config.record_cursor,
                    ripples: &ripples,
                    elapsed_ms,
                },
            ));
        }

        if let Some(frame_bgra) = prepared_frame {
            let sample_time_hns = (active_elapsed.as_nanos() / 100) as i64;
            if write_bgra_video_sample(
                &writer,
                video_stream,
                &frame_bgra,
                out_w,
                out_h,
                sample_time_hns,
                frame_dur_hns,
            )
            .is_ok()
            {
                frames_written = frames_written.saturating_add(1);
                control
                    .frames_written
                    .store(frames_written, Ordering::Release);
            } else {
                control.dropped_frames.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            control.dropped_frames.fetch_add(1, Ordering::Relaxed);
        }

        if let Some(a_stream) = audio_stream {
            let mute_mic = control.mic_muted.load(Ordering::Acquire);
            let mic_pcm = mic_cap
                .as_ref()
                .map(|m| m.drain_pcm(mute_mic))
                .unwrap_or_default();
            let sys_pcm = sys_cap
                .as_ref()
                .map(|s| s.drain_pcm(false))
                .unwrap_or_default();
            let max_len = mic_pcm.len().max(sys_pcm.len());
            if max_len > 0 {
                let mut mixed = Vec::with_capacity(max_len * 2);
                for i in 0..max_len {
                    let s1 = mic_pcm.get(i).copied().unwrap_or(0);
                    let s2 = sys_pcm.get(i).copied().unwrap_or(0);
                    mixed.extend_from_slice(&s1.saturating_add(s2).to_le_bytes());
                }
                let frames = max_len / usize::from(AUDIO_CHANNELS);
                let dur_hns = ((frames as i64) * 10_000_000) / i64::from(AUDIO_SAMPLE_RATE);
                if write_pcm_audio_sample(&writer, a_stream, &mixed, audio_cursor_hns, dur_hns)
                    .is_ok()
                {
                    audio_cursor_hns = audio_cursor_hns.saturating_add(dur_hns);
                }
            }
        }

        next_tick += frame_interval;
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        } else if now.duration_since(next_tick) > frame_interval * 3 {
            next_tick = now;
        }
    }

    drop(wgc_cap);
    drop(mic_cap);
    drop(sys_cap);

    if stop_reason == RecordingStopReason::Cancelled {
        drop(writer);
        let _ = fs::remove_file(&part_path);
        return Err("cancelled".into());
    }

    if frames_written == 0 {
        drop(writer);
        let _ = fs::remove_file(&part_path);
        return Err("no video frames captured".into());
    }

    control.set_phase(RecordingPhase::Finalizing);
    // SAFETY: Finalizes MP4 container index (moov atom) before releasing writer.
    let fin_res = unsafe { writer.Finalize() };
    drop(writer);
    if let Err(e) = fin_res {
        let _ = fs::remove_file(&part_path);
        return Err(format!("IMFSinkWriter::Finalize failed: {e}"));
    }

    if config.output_path.exists() {
        let _ = fs::remove_file(&config.output_path);
    }
    fs::rename(&part_path, &config.output_path)
        .map_err(|e| format!("publish mp4 file failed: {e}"))?;
    let bytes = fs::metadata(&config.output_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let duration_ms = control.elapsed_ms.load(Ordering::Acquire);
    let dropped = control.dropped_frames.load(Ordering::Acquire);

    Ok(RecordingSummary {
        output_path: config.output_path,
        format: RecordingFormat::Mp4,
        width: out_w,
        height: out_h,
        duration_ms,
        bytes,
        frames: frames_written,
        dropped_frames: dropped,
        stop_reason,
    })
}

fn setup_sink_writer(
    part_path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
    enable_audio: bool,
    hardware_transforms: bool,
) -> Result<(IMFSinkWriter, u32, Option<u32>), String> {
    let wide_url: Vec<u16> = part_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Configures Media Foundation H.264 (+ optional AAC) MP4 SinkWriter for `part_path`.
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2).map_err(|e| format!("MFCreateAttributes failed: {e}"))?;
        let attrs = attrs.ok_or_else(|| "MFCreateAttributes returned null".to_string())?;
        attrs
            .SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)
            .map_err(|e| format!("Set MF_TRANSCODE_CONTAINERTYPE failed: {e}"))?;
        let _ = attrs.SetUINT32(
            &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
            u32::from(hardware_transforms),
        );

        let writer = MFCreateSinkWriterFromURL(PCWSTR(wide_url.as_ptr()), None, &attrs)
            .map_err(|e| format!("MFCreateSinkWriterFromURL failed: {e}"))?;

        let video_out =
            MFCreateMediaType().map_err(|e| format!("MFCreateMediaType failed: {e}"))?;
        video_out
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| e.to_string())?;
        video_out
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
            .map_err(|e| e.to_string())?;
        video_out
            .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
            .map_err(|e| e.to_string())?;
        video_out
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| e.to_string())?;
        video_out
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
            .map_err(|e| e.to_string())?;
        video_out
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
            .map_err(|e| e.to_string())?;
        video_out
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
            .map_err(|e| e.to_string())?;
        let video_stream = writer
            .AddStream(&video_out)
            .map_err(|e| format!("AddStream video failed: {e}"))?;

        let video_in = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType failed: {e}"))?;
        video_in
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| e.to_string())?;
        video_in
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| e.to_string())?;
        video_in
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| e.to_string())?;
        video_in
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
            .map_err(|e| e.to_string())?;
        video_in
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
            .map_err(|e| e.to_string())?;
        video_in
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
            .map_err(|e| e.to_string())?;
        writer
            .SetInputMediaType(video_stream, &video_in, None)
            .map_err(|e| format!("SetInputMediaType video failed: {e}"))?;

        let mut audio_stream = None;
        if enable_audio && let Ok(a_out) = MFCreateMediaType() {
            let configured = a_out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                && a_out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).is_ok()
                && a_out
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(AUDIO_CHANNELS))
                    .is_ok()
                && a_out
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
                    .is_ok()
                && a_out
                    .SetUINT32(
                        &MF_MT_AUDIO_BITS_PER_SAMPLE,
                        u32::from(AUDIO_BITS_PER_SAMPLE),
                    )
                    .is_ok()
                && a_out
                    .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)
                    .is_ok();
            if configured
                && let Ok(idx) = writer.AddStream(&a_out)
                && let Ok(a_in) = MFCreateMediaType()
            {
                let in_ok = a_in.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).is_ok()
                    && a_in.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).is_ok()
                    && a_in
                        .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(AUDIO_CHANNELS))
                        .is_ok()
                    && a_in
                        .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
                        .is_ok()
                    && a_in
                        .SetUINT32(
                            &MF_MT_AUDIO_BITS_PER_SAMPLE,
                            u32::from(AUDIO_BITS_PER_SAMPLE),
                        )
                        .is_ok()
                    && a_in
                        .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, u32::from(AUDIO_BLOCK_ALIGN))
                        .is_ok()
                    && a_in
                        .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_AVG_BYTES_PER_SEC)
                        .is_ok()
                    && a_in.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1).is_ok();
                if in_ok && writer.SetInputMediaType(idx, &a_in, None).is_ok() {
                    audio_stream = Some(idx);
                }
            }
        }

        Ok((writer, video_stream, audio_stream))
    }
}

fn write_bgra_video_sample(
    writer: &IMFSinkWriter,
    stream_idx: u32,
    top_down_bgra: &[u8],
    width: u32,
    height: u32,
    sample_time_hns: i64,
    duration_hns: i64,
) -> Result<(), String> {
    let row_bytes = (width as usize) * 4;
    let total_bytes = row_bytes * (height as usize);
    if top_down_bgra.len() < total_bytes {
        return Err("video frame buffer too small".into());
    }
    // SAFETY: Allocates MF memory buffer, copies bottom-up RGB32 rows (universal MFT layout), and writes sample.
    unsafe {
        let buffer = MFCreateMemoryBuffer(total_bytes as u32).map_err(|e| e.to_string())?;
        let mut ptr = std::ptr::null_mut();
        buffer
            .Lock(&mut ptr, None, None)
            .map_err(|e| e.to_string())?;
        let dst = std::slice::from_raw_parts_mut(ptr, total_bytes);
        for y in 0..height as usize {
            let src_off = (height as usize - 1 - y) * row_bytes;
            let dst_off = y * row_bytes;
            dst[dst_off..dst_off + row_bytes]
                .copy_from_slice(&top_down_bgra[src_off..src_off + row_bytes]);
        }
        let _ = buffer.Unlock();
        buffer
            .SetCurrentLength(total_bytes as u32)
            .map_err(|e| e.to_string())?;
        let sample = MFCreateSample().map_err(|e| e.to_string())?;
        sample.AddBuffer(&buffer).map_err(|e| e.to_string())?;
        sample
            .SetSampleTime(sample_time_hns)
            .map_err(|e| e.to_string())?;
        sample
            .SetSampleDuration(duration_hns)
            .map_err(|e| e.to_string())?;
        writer
            .WriteSample(stream_idx, &sample)
            .map_err(|e| e.to_string())
    }
}

fn write_pcm_audio_sample(
    writer: &IMFSinkWriter,
    stream_idx: u32,
    pcm_bytes: &[u8],
    sample_time_hns: i64,
    duration_hns: i64,
) -> Result<(), String> {
    if pcm_bytes.is_empty() {
        return Ok(());
    }
    // SAFETY: Copies interleaved S16LE PCM audio chunk into MF memory buffer and submits sample.
    unsafe {
        let buffer = MFCreateMemoryBuffer(pcm_bytes.len() as u32).map_err(|e| e.to_string())?;
        let mut ptr = std::ptr::null_mut();
        buffer
            .Lock(&mut ptr, None, None)
            .map_err(|e| e.to_string())?;
        std::ptr::copy_nonoverlapping(pcm_bytes.as_ptr(), ptr, pcm_bytes.len());
        let _ = buffer.Unlock();
        buffer
            .SetCurrentLength(pcm_bytes.len() as u32)
            .map_err(|e| e.to_string())?;
        let sample = MFCreateSample().map_err(|e| e.to_string())?;
        sample.AddBuffer(&buffer).map_err(|e| e.to_string())?;
        sample
            .SetSampleTime(sample_time_hns)
            .map_err(|e| e.to_string())?;
        sample
            .SetSampleDuration(duration_hns)
            .map_err(|e| e.to_string())?;
        writer
            .WriteSample(stream_idx, &sample)
            .map_err(|e| e.to_string())
    }
}

fn query_cursor_phys() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    // SAFETY: Read-only Win32 virtual-screen physical cursor query.
    unsafe { GetCursorPos(&mut pt) }
        .is_ok()
        .then_some((pt.x, pt.y))
}

#[cfg(test)]
mod tests {
    use super::{compute_single_monitor_crop, part_path_for};
    use snipark_capture::PixelRect;
    use std::path::Path;

    #[test]
    fn part_path_preserves_mp4_extension() {
        let out = Path::new("C:\\Videos\\Snipark-20261229.mp4");
        let part = part_path_for(out);
        assert_eq!(
            part.extension().and_then(|e| e.to_str()),
            Some("mp4"),
            "Media Foundation requires .mp4 extension on temp recording path"
        );
        assert_ne!(part, out);
        assert!(
            part.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".part.mp4"))
        );
    }

    #[test]
    fn single_monitor_crop_computes_local_offsets_and_rejects_cross_monitor() {
        // Primary monitor [0, 0, 1920, 1080]
        assert_eq!(
            compute_single_monitor_crop(PixelRect::new(100, 200, 640, 360), (0, 0, 1920, 1080)),
            Some((100, 200, 640, 360))
        );
        // Secondary left monitor [-1920, 0, 0, 1080]
        assert_eq!(
            compute_single_monitor_crop(PixelRect::new(-1800, 120, 800, 600), (-1920, 0, 0, 1080)),
            Some((120, 120, 800, 600))
        );
        // Spans right edge onto another monitor -> must return None to use GDI fallback
        assert_eq!(
            compute_single_monitor_crop(PixelRect::new(1800, 100, 300, 200), (0, 0, 1920, 1080)),
            None
        );
        // Empty region -> None
        assert_eq!(
            compute_single_monitor_crop(PixelRect::new(100, 100, 0, 200), (0, 0, 1920, 1080)),
            None
        );
    }
}
