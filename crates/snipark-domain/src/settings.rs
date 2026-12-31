use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageSetting {
    #[default]
    System,
    ZhCn,
    EnUs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedLocale {
    ZhCn,
    #[default]
    EnUs,
}

impl ResolvedLocale {
    pub fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum PanelPlacementMode {
    #[default]
    CaretFirst,
    MouseCursor,
    ScreenCenter,
    RememberLast,
    Fixed {
        x: f32,
        y: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewDisplayMode {
    #[default]
    FloatingBubble,
    Embedded,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionLimits {
    /// Days to keep unprotected history (`None` = unlimited). Default: 30 days.
    pub retention_days: Option<u32>,
    /// Maximum unprotected entry count (`None` = unlimited). Default: 1000.
    pub max_entries: Option<u32>,
    /// Maximum total storage bytes (`None` = unlimited). Default: 1 GiB.
    pub max_total_bytes: Option<u64>,
    /// Circuit breaker max size for a single text payload. Default: 5 MiB.
    pub max_text_bytes: u64,
    /// Circuit breaker max size for a single image payload. Default: 30 MiB.
    pub max_image_bytes: u64,
}

impl Default for RetentionLimits {
    fn default() -> Self {
        Self {
            retention_days: Some(30),
            max_entries: Some(1000),
            max_total_bytes: Some(1024 * 1024 * 1024),
            max_text_bytes: 5 * 1024 * 1024,
            max_image_bytes: 30 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PrivacySettings {
    /// D07: Default false — capture everything and tag `is_sensitive` for downstream gates.
    pub skip_sensitive_content: bool,
    pub app_blacklist: Vec<String>,
    pub hide_preview_content: bool,
    pub paused_until: Option<DateTime<Utc>>,
    pub paused_indefinitely: bool,
}

impl PrivacySettings {
    pub fn is_paused_at(&self, now: DateTime<Utc>) -> bool {
        if self.paused_indefinitely {
            return true;
        }
        self.paused_until.is_some_and(|until| until > now)
    }

    pub fn is_app_blacklisted(&self, app_key: &str, display_name: &str) -> bool {
        let key_lower = app_key.to_lowercase();
        let name_lower = display_name.to_lowercase();
        self.app_blacklist.iter().any(|entry| {
            let needle = entry.trim().to_lowercase();
            !needle.is_empty() && (key_lower == needle || name_lower == needle)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationTargetLanguage {
    #[default]
    FollowUi,
    ZhCn,
    EnUs,
    JaJp,
    KoKr,
}

impl TranslationTargetLanguage {
    pub const ALL: [Self; 5] = [
        Self::FollowUi,
        Self::ZhCn,
        Self::EnUs,
        Self::JaJp,
        Self::KoKr,
    ];

    pub fn resolve_name(self, ui_locale: ResolvedLocale) -> &'static str {
        match self {
            Self::FollowUi => match ui_locale {
                ResolvedLocale::ZhCn => "Simplified Chinese",
                ResolvedLocale::EnUs => "English",
            },
            Self::ZhCn => "Simplified Chinese",
            Self::EnUs => "English",
            Self::JaJp => "Japanese",
            Self::KoKr => "Korean",
        }
    }

    pub fn code(self, ui_locale: ResolvedLocale) -> &'static str {
        match self {
            Self::FollowUi => ui_locale.code(),
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
            Self::JaJp => "ja-JP",
            Self::KoKr => "ko-KR",
        }
    }
}

/// Built-in free, keyless machine translation providers (zero API key required).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationProvider {
    #[default]
    Bing,
    Google,
    MyMemory,
}

impl TranslationProvider {
    pub const ALL: [Self; 3] = [Self::Bing, Self::Google, Self::MyMemory];

    /// Hostname disclosed in the one-time external transmission consent prompt.
    pub fn display_domain(self) -> &'static str {
        match self {
            Self::Bing => "bing.com",
            Self::Google => "clients5.google.com / translate.googleapis.com",
            Self::MyMemory => "api.mymemory.translated.net",
        }
    }
}

fn deserialize_provider_or_default<'de, D>(deserializer: D) -> Result<TranslationProvider, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(match raw.as_deref() {
        Some("bing") => TranslationProvider::Bing,
        Some("google") => TranslationProvider::Google,
        Some("my_memory") => TranslationProvider::MyMemory,
        _ => TranslationProvider::default(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslationSettings {
    pub enabled: bool,
    pub offline_only: bool,
    #[serde(deserialize_with = "deserialize_provider_or_default")]
    pub provider: TranslationProvider,
    pub target_language: TranslationTargetLanguage,
    pub timeout_secs: u64,
    pub consent_accepted: bool,
    pub require_sensitive_confirm: bool,
}

impl Default for TranslationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            offline_only: false,
            provider: TranslationProvider::Bing,
            target_language: TranslationTargetLanguage::FollowUi,
            timeout_secs: 15,
            consent_accepted: false,
            require_sensitive_confirm: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlassEngine {
    #[default]
    LiquidGl,
    AppleMeniscus,
    Solid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlassSettings {
    pub engine: GlassEngine,
    /// Edge bevel refraction intensity (`0..=100`, default `74`).
    pub refraction: u8,
    /// Bevel width percentage of shortest edge (`8..=42`, default `22`).
    pub bevel_width: u8,
    /// Interior BlurFill + YCC dynamic-range legibility strength (`0..=100`, default `76`).
    pub core_legibility: u8,
    /// Edge RGB chromatic dispersion intensity (`0..=100`, default `65`).
    pub dispersion: u8,
    /// Windows screenshot/recording compatibility mode (`false` = default real-time 20 FPS
    /// penetration via `WDA_EXCLUDEFROMCAPTURE`; `true` = `WDA_NONE` snapshot mode so PixPin/OBS
    /// can capture Snipark windows cleanly).
    #[serde(default)]
    pub allow_screen_capture: bool,
}

impl Default for GlassSettings {
    fn default() -> Self {
        Self {
            engine: GlassEngine::LiquidGl,
            refraction: 74,
            bevel_width: 22,
            core_legibility: 76,
            dispersion: 65,
            allow_screen_capture: false,
        }
    }
}

impl GlassSettings {
    pub fn clamped(mut self) -> Self {
        self.refraction = self.refraction.min(100);
        self.bevel_width = self.bevel_width.clamp(8, 42);
        self.core_legibility = self.core_legibility.min(100);
        self.dispersion = self.dispersion.min(100);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureSaveFormat {
    #[default]
    Png,
    Bmp,
    Tiff,
}

impl CaptureSaveFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Bmp => "image/bmp",
            Self::Tiff => "image/tiff",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrEngineChoice {
    #[default]
    System,
    PpOcrV6Tiny,
    PpOcrV6Small,
    PpOcrV6Medium,
}

impl OcrEngineChoice {
    pub const ALL: [Self; 4] = [
        Self::System,
        Self::PpOcrV6Tiny,
        Self::PpOcrV6Small,
        Self::PpOcrV6Medium,
    ];

    pub const fn is_downloadable(self) -> bool {
        !matches!(self, Self::System)
    }

    pub const fn model_id(self) -> Option<&'static str> {
        match self {
            Self::System => None,
            Self::PpOcrV6Tiny => Some("ppocrv6-tiny"),
            Self::PpOcrV6Small => Some("ppocrv6-small"),
            Self::PpOcrV6Medium => Some("ppocrv6-medium"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingFormat {
    #[default]
    Mp4,
    Gif,
}

impl RecordingFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Gif => "GIF",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingScale {
    Half,
    #[default]
    Logical,
    Native,
}

impl RecordingScale {
    pub const fn factor(self, display_scale: f32) -> f32 {
        let ds = if display_scale.is_finite() && display_scale > 0.0 {
            display_scale
        } else {
            1.0
        };
        match self {
            Self::Half => 0.5 / ds,
            Self::Logical => 1.0 / ds,
            Self::Native => 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mp4Quality {
    Low,
    #[default]
    Standard,
    High,
}

impl Mp4Quality {
    /// Target H.264 bits-per-pixel-frame multiplier for bitrate derivation.
    pub const fn bits_per_pixel_factor(self) -> f32 {
        match self {
            Self::Low => 0.07,
            Self::Standard => 0.14,
            Self::High => 0.24,
        }
    }
}

pub const GIF_FPS_OPTIONS: [u32; 5] = [5, 10, 15, 20, 24];
pub const MP4_FPS_OPTIONS: [u32; 4] = [15, 24, 30, 60];
pub const GIF_MAX_EDGE_OPTIONS: [u32; 4] = [720, 1080, 1280, 0];
pub const GIF_MAX_SECS_OPTIONS: [u32; 5] = [30, 60, 180, 300, 0];
pub const GIF_MAX_MB_OPTIONS: [u32; 5] = [20, 50, 100, 200, 0];
pub const MP4_MAX_SECS_OPTIONS: [u32; 4] = [300, 900, 1800, 0];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSettings {
    pub format: RecordingFormat,
    pub gif_fps: u32,
    pub gif_scale: RecordingScale,
    /// `0` means unlimited edge size.
    pub gif_max_edge: u32,
    /// `0` means unlimited duration.
    pub gif_max_secs: u32,
    /// `0` means unlimited output file size guard.
    pub gif_max_mb: u32,
    pub mp4_fps: u32,
    pub mp4_scale: RecordingScale,
    pub mp4_quality: Mp4Quality,
    /// `0` means unlimited duration.
    pub mp4_max_secs: u32,
    pub record_cursor: bool,
    pub click_highlight: bool,
    pub countdown_3s: bool,
    pub record_mic: bool,
    pub record_system_audio: bool,
    pub save_dir: Option<String>,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            format: RecordingFormat::Mp4,
            gif_fps: 15,
            gif_scale: RecordingScale::Logical,
            gif_max_edge: 1280,
            gif_max_secs: 60,
            gif_max_mb: 50,
            mp4_fps: 30,
            mp4_scale: RecordingScale::Logical,
            mp4_quality: Mp4Quality::Standard,
            mp4_max_secs: 1800,
            record_cursor: true,
            click_highlight: true,
            countdown_3s: true,
            record_mic: false,
            record_system_audio: false,
            save_dir: None,
        }
    }
}

impl RecordingSettings {
    pub fn clamped(mut self) -> Self {
        if !GIF_FPS_OPTIONS.contains(&self.gif_fps) {
            self.gif_fps = 15;
        }
        if !MP4_FPS_OPTIONS.contains(&self.mp4_fps) {
            self.mp4_fps = 30;
        }
        if !GIF_MAX_EDGE_OPTIONS.contains(&self.gif_max_edge) {
            self.gif_max_edge = 1280;
        }
        if !GIF_MAX_SECS_OPTIONS.contains(&self.gif_max_secs) {
            self.gif_max_secs = 60;
        }
        if !GIF_MAX_MB_OPTIONS.contains(&self.gif_max_mb) {
            self.gif_max_mb = 50;
        }
        if !MP4_MAX_SECS_OPTIONS.contains(&self.mp4_max_secs) {
            self.mp4_max_secs = 1800;
        }
        if self
            .save_dir
            .as_deref()
            .is_some_and(|s| s.trim().is_empty())
        {
            self.save_dir = None;
        }
        self
    }

    pub fn active_fps(&self) -> u32 {
        match self.format {
            RecordingFormat::Mp4 => self.mp4_fps,
            RecordingFormat::Gif => self.gif_fps,
        }
    }

    pub fn active_scale(&self) -> RecordingScale {
        match self.format {
            RecordingFormat::Mp4 => self.mp4_scale,
            RecordingFormat::Gif => self.gif_scale,
        }
    }

    pub fn active_max_secs(&self) -> u32 {
        match self.format {
            RecordingFormat::Mp4 => self.mp4_max_secs,
            RecordingFormat::Gif => self.gif_max_secs,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureSettings {
    pub default_save_dir: Option<String>,
    pub save_format: CaptureSaveFormat,
    pub show_magnifier: bool,
    pub exclude_snipark_windows: bool,
    pub copy_closes_overlay: bool,
    pub pin_double_click_closes: bool,
    pub ocr_auto_copy: bool,
    pub auto_ocr_background: bool,
    #[serde(default)]
    pub ocr_engine: OcrEngineChoice,
    #[serde(default)]
    pub record: RecordingSettings,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            default_save_dir: None,
            save_format: CaptureSaveFormat::Png,
            show_magnifier: true,
            exclude_snipark_windows: true,
            copy_closes_overlay: true,
            pin_double_click_closes: true,
            ocr_auto_copy: false,
            auto_ocr_background: false,
            ocr_engine: OcrEngineChoice::System,
            record: RecordingSettings::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSettings {
    /// Optional human-readable device name advertised on LAN discovery.
    #[serde(default)]
    pub device_display_name: String,
    /// M5 LAN sync master switch (strictly default OFF).
    #[serde(default)]
    pub lan_enabled: bool,
    /// Bound TCP port for LAN sync (`0` = OS ephemeral port advertised via mDNS).
    #[serde(default)]
    pub lan_port: u16,
    /// Whether enabling LAN sync initially backfills existing history (default OFF = from now on).
    #[serde(default)]
    pub lan_include_existing: bool,
    /// Auto-connect to already-authorized LAN peers when LAN sync is enabled.
    #[serde(default = "default_true")]
    pub lan_auto_connect: bool,
    /// Whether user explicitly chose "from now on" vs "include existing" on first LAN enable.
    #[serde(default)]
    pub lan_history_choice_made: bool,
    /// D07 / 11-sync: `is_sensitive` entries never leave device unless explicitly opted in.
    #[serde(default)]
    pub sync_sensitive_items: bool,
    /// File path references stay local by default.
    #[serde(default)]
    pub sync_file_refs: bool,
    /// Optional cross-device file transfer (explicit confirmation per file, default OFF).
    #[serde(default)]
    pub file_transfer_enabled: bool,
    /// Maximum single file size in MiB for cross-device file transfer (default 100 MiB).
    #[serde(default = "default_file_transfer_max_mb")]
    pub file_transfer_max_mb: u32,
    /// Optional directory where confirmed incoming files are saved.
    #[serde(default)]
    pub file_transfer_save_dir: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_file_transfer_max_mb() -> u32 {
    100
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            device_display_name: String::new(),
            lan_enabled: false,
            lan_port: 0,
            lan_include_existing: false,
            lan_auto_connect: true,
            lan_history_choice_made: false,
            sync_sensitive_items: false,
            sync_file_refs: false,
            file_transfer_enabled: false,
            file_transfer_max_mb: default_file_transfer_max_mb(),
            file_transfer_save_dir: None,
        }
    }
}

impl SyncSettings {
    pub fn clamped(mut self) -> Self {
        self.device_display_name = self.device_display_name.trim().chars().take(64).collect();
        self.file_transfer_max_mb = self.file_transfer_max_mb.clamp(1, 2048);
        self.file_transfer_save_dir = self
            .file_transfer_save_dir
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty());
        self
    }

    pub fn is_any_channel_enabled(&self) -> bool {
        self.lan_enabled
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    pub language: LanguageSetting,
    pub theme: ThemeMode,
    #[serde(default)]
    pub glass: GlassSettings,
    #[serde(default)]
    pub capture: CaptureSettings,
    #[serde(default)]
    pub sync: SyncSettings,
    pub launch_at_login: bool,
    pub remember_last_category: bool,
    pub last_category_id: Option<String>,
    pub deduplicate: bool,
    pub placement: PanelPlacementMode,
    pub preview_mode: PreviewDisplayMode,
    pub panel_width: f32,
    pub panel_height: f32,
    pub preview_width: f32,
    pub row_height: f32,
    pub pinned_window: bool,
    pub last_window_pos: Option<(f32, f32)>,
    pub onboarding_completed: bool,
    #[serde(default = "default_true")]
    pub show_frequent_phrases: bool,
    #[serde(default = "default_true")]
    pub show_local_stats: bool,
    pub retention: RetentionLimits,
    pub privacy: PrivacySettings,
    pub translation: TranslationSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: LanguageSetting::System,
            theme: ThemeMode::System,
            glass: GlassSettings::default(),
            capture: CaptureSettings::default(),
            sync: SyncSettings::default(),
            launch_at_login: false,
            remember_last_category: false,
            last_category_id: None,
            deduplicate: true,
            placement: PanelPlacementMode::CaretFirst,
            preview_mode: PreviewDisplayMode::FloatingBubble,
            panel_width: 480.0,
            panel_height: 440.0,
            preview_width: 328.0,
            row_height: 48.0,
            pinned_window: false,
            last_window_pos: None,
            onboarding_completed: false,
            show_frequent_phrases: true,
            show_local_stats: true,
            retention: RetentionLimits::default(),
            privacy: PrivacySettings::default(),
            translation: TranslationSettings::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_capture_settings_json_defaults_ocr_and_record() {
        let legacy = r#"{
            "default_save_dir": null,
            "save_format": "png",
            "show_magnifier": true,
            "exclude_snipark_windows": true,
            "copy_closes_overlay": true,
            "pin_double_click_closes": true,
            "ocr_auto_copy": false,
            "auto_ocr_background": false
        }"#;
        let parsed: CaptureSettings = match serde_json::from_str(legacy) {
            Ok(v) => v,
            Err(err) => panic!("failed to parse legacy capture settings: {err}"),
        };
        assert_eq!(parsed.ocr_engine, OcrEngineChoice::System);
        assert_eq!(parsed.record.format, RecordingFormat::Mp4);
        assert_eq!(parsed.record.gif_fps, 15);
        assert_eq!(parsed.record.mp4_fps, 30);
        assert_eq!(parsed.record.gif_max_secs, 60);
        assert_eq!(parsed.record.gif_max_mb, 50);
    }

    #[test]
    fn recording_settings_clamped_normalizes_invalid_values() {
        let bad = RecordingSettings {
            gif_fps: 99,
            mp4_fps: 120,
            gif_max_edge: 42,
            gif_max_secs: 7,
            gif_max_mb: 3,
            mp4_max_secs: 11,
            save_dir: Some("   ".into()),
            ..RecordingSettings::default()
        }
        .clamped();
        assert_eq!(bad.gif_fps, 15);
        assert_eq!(bad.mp4_fps, 30);
        assert_eq!(bad.gif_max_edge, 1280);
        assert_eq!(bad.gif_max_secs, 60);
        assert_eq!(bad.gif_max_mb, 50);
        assert_eq!(bad.mp4_max_secs, 1800);
        assert_eq!(bad.save_dir, None);
    }

    #[test]
    fn removed_translation_provider_falls_back_to_bing_default() {
        let json = r#"{"enabled":true,"offline_only":false,"provider":"bilibili","target_language":"en_us","timeout_secs":15,"consent_accepted":true,"require_sensitive_confirm":true}"#;
        let parsed: TranslationSettings = serde_json::from_str(json).expect("deserialize");
        assert_eq!(parsed.provider, TranslationProvider::Bing);
        assert_eq!(parsed.target_language, TranslationTargetLanguage::EnUs);
    }
}
