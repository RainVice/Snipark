use std::borrow::Cow;

use gpui::{AssetSource, Hsla, Result, SharedString, Svg, prelude::*, px, svg};

/// Crisp 16×16 vector icons (1.5px rounded stroke) embedded directly in memory.
/// Rendered via GPUI's native `usvg` alpha-mask pipeline and tinted with `text_color`,
/// ensuring razor-sharp HiDPI rendering across 1×–3× displays with zero disk I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    // Top bar & chrome
    Search,
    Close,
    Filter,
    ChevronDown,
    ChevronUp,
    ChevronLeft,
    ChevronRight,
    Pin,
    PinFilled,
    Settings,
    Check,
    Plus,
    Trash,

    // Content & category types
    FileText,
    Code,
    Link,
    Image,
    File,

    // Entry & preview badges/actions
    Star,
    StarFilled,
    Lock,
    ShieldAlert,
    Sparkles,
    Copy,
    ArrowLeft,
    Refresh,
    Pause,
    Play,
    AlertTriangle,
    Globe,
    Clipboard,

    // Settings sidebar tabs & controls
    Sliders,
    AppWindow,
    Eye,
    EyeOff,
    Tag,
    Clock,
    Shield,
    Keyboard,
    Languages,
    HardDrive,

    // Capture, annotation & pin toolbar
    Crop,
    MousePointer,
    Square,
    Circle,
    ArrowUpRight,
    Minus,
    Pencil,
    Highlighter,
    TypeTool,
    GridMosaic,
    SquareSolid,
    Hash,
    Undo,
    Redo,
    Save,
    ScanText,
    ScrollVertical,
    ScrollHorizontal,
    ArrowsVertical,
    GripDots,
    MouseScroll,
    Lightbulb,
    Polyline,
    Droplet,
    Eraser,
    Maximize,
    CornerRadius,
    AspectRatio,
    DropShadow,
    Video,
    Mic,
    MicOff,
    Volume2,
    VolumeX,
    StopSquare,
    FolderOpen,
    ExternalLink,
    Download,
    MousePointerClick,
}

impl Icon {
    pub const ALL: &'static [Self] = &[
        Self::Search,
        Self::Close,
        Self::Filter,
        Self::ChevronDown,
        Self::ChevronUp,
        Self::ChevronLeft,
        Self::ChevronRight,
        Self::Pin,
        Self::PinFilled,
        Self::Settings,
        Self::Check,
        Self::Plus,
        Self::Trash,
        Self::FileText,
        Self::Code,
        Self::Link,
        Self::Image,
        Self::File,
        Self::Star,
        Self::StarFilled,
        Self::Lock,
        Self::ShieldAlert,
        Self::Sparkles,
        Self::Copy,
        Self::ArrowLeft,
        Self::Refresh,
        Self::Pause,
        Self::Play,
        Self::AlertTriangle,
        Self::Globe,
        Self::Clipboard,
        Self::Sliders,
        Self::AppWindow,
        Self::Eye,
        Self::EyeOff,
        Self::Tag,
        Self::Clock,
        Self::Shield,
        Self::Keyboard,
        Self::Languages,
        Self::HardDrive,
        Self::Crop,
        Self::MousePointer,
        Self::Square,
        Self::Circle,
        Self::ArrowUpRight,
        Self::Minus,
        Self::Pencil,
        Self::Highlighter,
        Self::TypeTool,
        Self::GridMosaic,
        Self::SquareSolid,
        Self::Hash,
        Self::Undo,
        Self::Redo,
        Self::Save,
        Self::ScanText,
        Self::ScrollVertical,
        Self::ScrollHorizontal,
        Self::ArrowsVertical,
        Self::GripDots,
        Self::MouseScroll,
        Self::Lightbulb,
        Self::Polyline,
        Self::Droplet,
        Self::Eraser,
        Self::Maximize,
        Self::CornerRadius,
        Self::AspectRatio,
        Self::DropShadow,
        Self::Video,
        Self::Mic,
        Self::MicOff,
        Self::Volume2,
        Self::VolumeX,
        Self::StopSquare,
        Self::FolderOpen,
        Self::ExternalLink,
        Self::Download,
        Self::MousePointerClick,
    ];

    pub const fn asset_path(self) -> &'static str {
        match self {
            Self::Search => "icons/search.svg",
            Self::Close => "icons/close.svg",
            Self::Filter => "icons/filter.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::ChevronUp => "icons/chevron-up.svg",
            Self::ChevronLeft => "icons/chevron-left.svg",
            Self::ChevronRight => "icons/chevron-right.svg",
            Self::Pin => "icons/pin.svg",
            Self::PinFilled => "icons/pin-filled.svg",
            Self::Settings => "icons/settings.svg",
            Self::Check => "icons/check.svg",
            Self::Plus => "icons/plus.svg",
            Self::Trash => "icons/trash.svg",
            Self::FileText => "icons/file-text.svg",
            Self::Code => "icons/code.svg",
            Self::Link => "icons/link.svg",
            Self::Image => "icons/image.svg",
            Self::File => "icons/file.svg",
            Self::Star => "icons/star.svg",
            Self::StarFilled => "icons/star-filled.svg",
            Self::Lock => "icons/lock.svg",
            Self::ShieldAlert => "icons/shield-alert.svg",
            Self::Sparkles => "icons/sparkles.svg",
            Self::Copy => "icons/copy.svg",
            Self::ArrowLeft => "icons/arrow-left.svg",
            Self::Refresh => "icons/refresh.svg",
            Self::Pause => "icons/pause.svg",
            Self::Play => "icons/play.svg",
            Self::AlertTriangle => "icons/alert-triangle.svg",
            Self::Globe => "icons/globe.svg",
            Self::Clipboard => "icons/clipboard.svg",
            Self::Sliders => "icons/sliders.svg",
            Self::AppWindow => "icons/app-window.svg",
            Self::Eye => "icons/eye.svg",
            Self::EyeOff => "icons/eye-off.svg",
            Self::Tag => "icons/tag.svg",
            Self::Clock => "icons/clock.svg",
            Self::Shield => "icons/shield.svg",
            Self::Keyboard => "icons/keyboard.svg",
            Self::Languages => "icons/languages.svg",
            Self::HardDrive => "icons/hard-drive.svg",
            Self::Crop => "icons/crop.svg",
            Self::MousePointer => "icons/mouse-pointer.svg",
            Self::Square => "icons/square.svg",
            Self::Circle => "icons/circle.svg",
            Self::ArrowUpRight => "icons/arrow-up-right.svg",
            Self::Minus => "icons/minus.svg",
            Self::Pencil => "icons/pencil.svg",
            Self::Highlighter => "icons/highlighter.svg",
            Self::TypeTool => "icons/type-tool.svg",
            Self::GridMosaic => "icons/grid-mosaic.svg",
            Self::SquareSolid => "icons/square-solid.svg",
            Self::Hash => "icons/hash.svg",
            Self::Undo => "icons/undo.svg",
            Self::Redo => "icons/redo.svg",
            Self::Save => "icons/save.svg",
            Self::ScanText => "icons/scan-text.svg",
            Self::ScrollVertical => "icons/scroll-vertical.svg",
            Self::ScrollHorizontal => "icons/scroll-horizontal.svg",
            Self::ArrowsVertical => "icons/arrows-vertical.svg",
            Self::GripDots => "icons/grip-dots.svg",
            Self::MouseScroll => "icons/mouse-scroll.svg",
            Self::Lightbulb => "icons/lightbulb.svg",
            Self::Polyline => "icons/polyline.svg",
            Self::Droplet => "icons/droplet.svg",
            Self::Eraser => "icons/eraser.svg",
            Self::Maximize => "icons/maximize.svg",
            Self::CornerRadius => "icons/corner-radius.svg",
            Self::AspectRatio => "icons/aspect-ratio.svg",
            Self::DropShadow => "icons/drop-shadow.svg",
            Self::Video => "icons/video.svg",
            Self::Mic => "icons/mic.svg",
            Self::MicOff => "icons/mic-off.svg",
            Self::Volume2 => "icons/volume-2.svg",
            Self::VolumeX => "icons/volume-x.svg",
            Self::StopSquare => "icons/stop-square.svg",
            Self::FolderOpen => "icons/folder-open.svg",
            Self::ExternalLink => "icons/external-link.svg",
            Self::Download => "icons/download.svg",
            Self::MousePointerClick => "icons/mouse-pointer-click.svg",
        }
    }

    pub const fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Search => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="7.2" cy="7.2" r="4.7"/><path d="M13.8 13.8L10.6 10.6"/></svg>"##,
            Self::Close => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round"><path d="M4 4l8 8M12 4l-8 8"/></svg>"##,
            Self::Filter => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.2 3.2h11.6L9.4 8.4v4l-2.8 1.2V8.4L2.2 3.2z"/></svg>"##,
            Self::ChevronDown => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4.2 6.2L8 10l3.8-3.8"/></svg>"##,
            Self::ChevronUp => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4.2 9.8L8 6l3.8 3.8"/></svg>"##,
            Self::ChevronLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M9.8 4.2L6 8l3.8 3.8"/></svg>"##,
            Self::ChevronRight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6.2 4.2L10 8l-3.8 3.8"/></svg>"##,
            Self::Pin => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M9.6 2.6l3.8 3.8-1.1 1.1-1.3-.3-2.5 2.5.4 1.9-1.1 1.1-2.6-2.6L2.4 13.6l3.5-2.8-2.6-2.6 1.1-1.1 1.9.4 2.5-2.5-.3-1.3 1.1-1.1z"/></svg>"##,
            Self::PinFilled => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="#000" stroke="#000" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"><path d="M9.6 2.6l3.8 3.8-1.1 1.1-1.3-.3-2.5 2.5.4 1.9-1.1 1.1-2.6-2.6L2.4 13.6l3.5-2.8-2.6-2.6 1.1-1.1 1.9.4 2.5-2.5-.3-1.3 1.1-1.1z"/></svg>"##,
            Self::Settings => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="2.2"/><path d="M13 8a5 5 0 0 0-.1-.9l1.3-1-1.2-2.1-1.5.5a5 5 0 0 0-1.6-.9L9.6 2H7.2l-.3 1.6a5 5 0 0 0-1.6.9l-1.5-.5-1.2 2.1 1.3 1a5 5 0 0 0 0 1.8l-1.3 1 1.2 2.1 1.5-.5a5 5 0 0 0 1.6.9l.3 1.6h2.4l.3-1.6a5 5 0 0 0 1.6-.9l1.5.5 1.2-2.1-1.3-1c.1-.3.1-.6.1-.9z"/></svg>"##,
            Self::Check => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 8.4l3.1 3.2 6.5-6.8"/></svg>"##,
            Self::Plus => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round"><path d="M8 3.2v9.6M3.2 8h9.6"/></svg>"##,
            Self::Trash => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.8 4.4h10.4M6 4.4V3.1c0-.5.4-.9.9-.9h2.2c.5 0 .9.4.9.9v1.3M4.2 4.4l.6 8.3c.1.6.5 1.1 1.2 1.1h4c.7 0 1.1-.5 1.2-1.1l.6-8.3"/><path d="M6.7 7.1v4.2M9.3 7.1v4.2"/></svg>"##,
            Self::FileText => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M9.4 2.2H4.5c-.7 0-1.3.6-1.3 1.3v9c0 .7.6 1.3 1.3 1.3h7c.7 0 1.3-.6 1.3-1.3V5.6L9.4 2.2z"/><path d="M9.4 2.2v3.4h3.4M5.6 8.2h4.8M5.6 10.8h3.2"/></svg>"##,
            Self::Code => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"><path d="M5.4 4.4L2 8l3.4 3.6M10.6 4.4L14 8l-3.4 3.6M9.1 3.2L6.9 12.8"/></svg>"##,
            Self::Link => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.8 9.2a3.1 3.1 0 0 0 4.4 0l1.8-1.8a3.1 3.1 0 0 0-4.4-4.4L7.5 4.1"/><path d="M9.2 6.8a3.1 3.1 0 0 0-4.4 0L3 8.6A3.1 3.1 0 0 0 7.4 13l1.1-1.1"/></svg>"##,
            Self::Image => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="2.2" y="2.8" width="11.6" height="10.4" rx="1.8"/><circle cx="5.8" cy="6.2" r="1.1"/><path d="M13.8 10.4l-2.9-2.8-5.4 5.6"/></svg>"##,
            Self::File => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.2 4.6c0-.7.6-1.3 1.3-1.3h3l1.4 1.6h4.6c.7 0 1.3.6 1.3 1.3v5.4c0 .7-.6 1.3-1.3 1.3h-9c-.7 0-1.3-.6-1.3-1.3V4.6z"/></svg>"##,
            Self::Star => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2.1l1.8 3.7 4.1.6-3 2.9.7 4.1L8 11.4l-3.6 2 .7-4.1-3-2.9 4.1-.6L8 2.1z"/></svg>"##,
            Self::StarFilled => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="#000" stroke="#000" stroke-width="1.1" stroke-linejoin="round"><path d="M8 2.1l1.8 3.7 4.1.6-3 2.9.7 4.1L8 11.4l-3.6 2 .7-4.1-3-2.9 4.1-.6L8 2.1z"/></svg>"##,
            Self::Lock => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="3.4" y="7.2" width="9.2" height="6.4" rx="1.4"/><path d="M5.4 7.2V5.1a2.6 2.6 0 0 1 5.2 0v2.1"/></svg>"##,
            Self::ShieldAlert => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2L3 4.1v3.7c0 3.1 2.1 5.3 5 6.2 2.9-.9 5-3.1 5-6.2V4.1L8 2z"/><path d="M8 5.6v2.8M8 10.6h.01"/></svg>"##,
            Self::Sparkles => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M6.8 2.2l1.1 3.3 3.3 1.1-3.3 1.1-1.1 3.3-1.1-3.3-3.3-1.1 3.3-1.1 1.1-3.3z"/><path d="M12.2 9.4l.6 1.7 1.7.6-1.7.6-.6 1.7-.6-1.7-1.7-.6 1.7-.6.6-1.7z"/></svg>"##,
            Self::Copy => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="5.6" y="5.6" width="7.8" height="7.8" rx="1.4"/><path d="M3.9 10.4H3.6c-.7 0-1.3-.6-1.3-1.3V3.6c0-.7.6-1.3 1.3-1.3h5.5c.7 0 1.3.6 1.3 1.3v.3"/></svg>"##,
            Self::ArrowLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"><path d="M12.8 8H3.4M7.2 4.2L3.4 8l3.8 3.8"/></svg>"##,
            Self::Refresh => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.2 4.8A5.6 5.6 0 0 0 3.2 6M2.8 11.2a5.6 5.6 0 0 0 10-1.2"/><path d="M13.4 2.6v2.6h-2.6M2.6 13.4v-2.6h2.6"/></svg>"##,
            Self::Pause => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.65" stroke-linecap="round"><path d="M5.8 3.4v9.2M10.2 3.4v9.2"/></svg>"##,
            Self::Play => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="#000" stroke="#000" stroke-width="1.2" stroke-linejoin="round"><path d="M4.6 3.2l8 4.8-8 4.8V3.2z"/></svg>"##,
            Self::AlertTriangle => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M7.1 2.7L2.1 11.8c-.4.7.1 1.5.9 1.5h10c.8 0 1.3-.8.9-1.5L8.9 2.7c-.4-.7-1.4-.7-1.8 0z"/><path d="M8 6.2v3M8 11.2h.01"/></svg>"##,
            Self::Globe => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.6"/><path d="M2.4 8h11.2M8 2.4c1.6 1.6 2.3 3.6 2.3 5.6s-.7 4-2.3 5.6C6.4 12 5.7 10 5.7 8s.7-4 2.3-5.6z"/></svg>"##,
            Self::Clipboard => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="5.4" y="2" width="5.2" height="2.4" rx=".8"/><path d="M5.4 3.2H4.2c-.7 0-1.3.6-1.3 1.3v8c0 .7.6 1.3 1.3 1.3h7.6c.7 0 1.3-.6 1.3-1.3v-8c0-.7-.6-1.3-1.3-1.3h-1.2"/><path d="M5.6 7.8h4.8M5.6 10.4h3.4"/></svg>"##,
            Self::Sliders => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 4.4h3M8.5 4.4h5M2.5 8h7M12.5 8h1M2.5 11.6h4.2M9.7 11.6h3.8"/><circle cx="7" cy="4.4" r="1.4"/><circle cx="11" cy="8" r="1.4"/><circle cx="8.2" cy="11.6" r="1.4"/></svg>"##,
            Self::AppWindow => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="2.1" y="2.8" width="11.8" height="10.4" rx="1.8"/><path d="M2.1 6.2h11.8M4.6 4.5h.01M6.8 4.5h.01"/></svg>"##,
            Self::Eye => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M1.8 8s2.3-4.2 6.2-4.2S14.2 8 14.2 8s-2.3 4.2-6.2 4.2S1.8 8 1.8 8z"/><circle cx="8" cy="8" r="1.8"/></svg>"##,
            Self::EyeOff => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.2 2.2l11.6 11.6"/><path d="M6.6 6.7a1.8 1.8 0 0 0 2.7 2.4"/><path d="M4.3 4.5C2.8 5.6 1.8 8 1.8 8s2.3 4.2 6.2 4.2c1.2 0 2.3-.4 3.2-1"/><path d="M6.4 4c.5-.1 1-.2 1.6-.2 3.9 0 6.2 4.2 6.2 4.2s-.6 1.1-1.6 2.1"/></svg>"##,
            Self::Tag => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M7.8 2.4H3.6c-.7 0-1.2.5-1.2 1.2v4.2c0 .3.1.6.4.9l5 5c.5.5 1.3.5 1.8 0l3.7-3.7c.5-.5.5-1.3 0-1.8l-5-5a1.2 1.2 0 0 0-.5-.8z"/><circle cx="5.4" cy="5.4" r=".8" fill="#000"/></svg>"##,
            Self::Clock => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.6"/><path d="M8 4.8v3.4l2.4 1.4"/></svg>"##,
            Self::Shield => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2L3 4.1v3.7c0 3.1 2.1 5.3 5 6.2 2.9-.9 5-3.1 5-6.2V4.1L8 2z"/></svg>"##,
            Self::Keyboard => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><rect x="1.8" y="3.6" width="12.4" height="8.8" rx="1.6"/><path d="M4.5 6.4h.01M7 6.4h.01M9.5 6.4h.01M11.6 6.4h.01M4.5 8.6h.01M11.6 8.6h.01M6.4 10h3.2"/></svg>"##,
            Self::Languages => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M2.4 4.2h6.8M5.8 2.4v1.8M7.6 4.2c-.6 2.5-2.1 4.6-4.6 5.9M4.2 6.4c.8 1.3 2 2.5 3.6 3.3"/><path d="M8.6 13.6l2.5-6.4 2.5 6.4M9.4 11.4h3.4"/></svg>"##,
            Self::HardDrive => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.4 9.2l1.7-5.4c.2-.6.7-1 1.4-1h5c.7 0 1.2.4 1.4 1l1.7 5.4"/><rect x="2.2" y="9.2" width="11.6" height="4.2" rx="1.3"/><path d="M10.8 11.3h.01M8.6 11.3h.01"/></svg>"##,
            Self::Crop => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.2 1.8v10h10M1.8 4.2h10v10"/></svg>"##,
            Self::MousePointer => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 2.4l9.6 4.4-4.2 1.4-1.4 4.2-4-10z"/></svg>"##,
            Self::Square => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linejoin="round"><rect x="2.6" y="3.2" width="10.8" height="9.6" rx="1.2"/></svg>"##,
            Self::Circle => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5"><ellipse cx="8" cy="8" rx="5.5" ry="4.8"/></svg>"##,
            Self::ArrowUpRight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 12.8L12.6 3.4M6.2 3.4h6.4v6.4"/></svg>"##,
            Self::Minus => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.65" stroke-linecap="round"><path d="M2.6 8h10.8"/></svg>"##,
            Self::Pencil => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M11.2 2.4l2.4 2.4-8.2 8.2H3v-2.4l8.2-8.2z"/></svg>"##,
            Self::Highlighter => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M3 13h10M4.6 10.6l6.2-6.2 2.2 2.2-6.2 6.2H4.6v-2.2z"/></svg>"##,
            Self::TypeTool => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"><path d="M3 4.2V3h10v1.2M8 3v10M5.8 13h4.4"/></svg>"##,
            Self::GridMosaic => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="#000" stroke="#000" stroke-width="0.4"><rect x="2.2" y="2.2" width="3.5" height="3.5" rx=".4"/><rect x="6.2" y="6.2" width="3.5" height="3.5" rx=".4"/><rect x="10.2" y="2.2" width="3.5" height="3.5" rx=".4"/><rect x="2.2" y="10.2" width="3.5" height="3.5" rx=".4"/><rect x="10.2" y="10.2" width="3.5" height="3.5" rx=".4"/></svg>"##,
            Self::SquareSolid => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="#000"><rect x="2.5" y="3.2" width="11" height="9.6" rx="1.4"/></svg>"##,
            Self::Hash => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round"><path d="M2.6 5.8h10.8M2.6 10.2h10.8M6.2 2.4L4.8 13.6M11.2 2.4L9.8 13.6"/></svg>"##,
            Self::Undo => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.2 3.2L2.4 6l2.8 2.8"/><path d="M2.8 6h6.6a4 4 0 0 1 0 8H7"/></svg>"##,
            Self::Redo => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M10.8 3.2L13.6 6l-2.8 2.8"/><path d="M13.2 6H6.6a4 4 0 0 0 0 8H9"/></svg>"##,
            Self::Save => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.6 3.4c0-.7.5-1.2 1.2-1.2h7l2.6 2.6v7.8c0 .7-.5 1.2-1.2 1.2H3.8c-.7 0-1.2-.5-1.2-1.2V3.4z"/><path d="M5.2 2.2v3.2h4.6V2.2M5 13.8V9.4h6v4.4"/></svg>"##,
            Self::ScanText => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.2 5V3.4c0-.7.5-1.2 1.2-1.2H5M11 2.2h1.6c.7 0 1.2.5 1.2 1.2V5M13.8 11v1.6c0 .7-.5 1.2-1.2 1.2H11M5 13.8H3.4c-.7 0-1.2-.5-1.2-1.2V11"/><path d="M4.8 6h6.4M4.8 8.4h6.4M4.8 10.8h4"/></svg>"##,
            Self::ScrollVertical => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="3.4" y="2.2" width="9.2" height="11.6" rx="1.4"/><path d="M8 5.2v5.6M6 7l2-2 2 2M6 9l2 2 2-2"/></svg>"##,
            Self::ScrollHorizontal => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.8 8h10.4M5.4 5.4L2.8 8l2.6 2.6M10.6 5.4L13.2 8l-2.6 2.6"/></svg>"##,
            Self::ArrowsVertical => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2.8v10.4M5.4 5.4L8 2.8l2.6 2.6M5.4 10.6L8 13.2l2.6-2.6"/></svg>"##,
            Self::GripDots => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="#000"><circle cx="5.5" cy="4" r="1.1"/><circle cx="10.5" cy="4" r="1.1"/><circle cx="5.5" cy="8" r="1.1"/><circle cx="10.5" cy="8" r="1.1"/><circle cx="5.5" cy="12" r="1.1"/><circle cx="10.5" cy="12" r="1.1"/></svg>"##,
            Self::MouseScroll => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="4.2" y="2" width="7.6" height="12" rx="3.8"/><path d="M8 5v4.6M6.5 8.1L8 9.6l1.5-1.5"/></svg>"##,
            Self::Lightbulb => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M5.8 11.4c0-1.1-.8-1.9-1.4-2.8a4.2 4.2 0 1 1 7.2 0c-.6.9-1.4 1.7-1.4 2.8"/><path d="M6.2 13.6h3.6M6.6 11.4h2.8"/></svg>"##,
            Self::Polyline => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"><path d="M2.2 11.8L5.8 6.4l3.8 3.6 4.2-5.8"/></svg>"##,
            Self::Droplet => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2.2S3.6 7.3 3.6 10.1a4.4 4.4 0 0 0 8.8 0C12.4 7.3 8 2.2 8 2.2z"/></svg>"##,
            Self::Eraser => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M9.4 3L13.4 7l-5.6 5.6H4.2L2.4 10.8 9.4 3z"/><path d="M6.4 6l4 4M7.8 12.6h5.8"/></svg>"##,
            Self::Maximize => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.6 6V2.6H6M10 2.6h3.4V6M13.4 10v3.4H10M6 13.4H2.6V10"/></svg>"##,
            Self::CornerRadius => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.8 13.2V8.2A5.4 5.4 0 0 1 8.2 2.8h5"/><circle cx="8.2" cy="8.2" r="1.4"/></svg>"##,
            Self::AspectRatio => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="2.2" y="3.2" width="11.6" height="9.6" rx="1.5"/><path d="M5.2 10.2l5.6-4.4M8.4 5.8h2.4v2.4M7.6 10.2H5.2V7.8"/></svg>"##,
            Self::DropShadow => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="2.4" y="2.4" width="8.4" height="8.4" rx="1.6"/><path d="M10.8 5.4h1.4c.8 0 1.4.6 1.4 1.4v5.4c0 .8-.6 1.4-1.4 1.4H6.8c-.8 0-1.4-.6-1.4-1.4v-1.4" stroke-dasharray="2.1 1.6"/></svg>"##,
            Self::Video => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="1.8" y="4" width="9.2" height="8" rx="1.6"/><path d="M11 6.8l3.2-1.8v6L11 9.2"/></svg>"##,
            Self::Mic => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><rect x="5.8" y="2" width="4.4" height="7.6" rx="2.2"/><path d="M3.4 7.8a4.6 4.6 0 0 0 9.2 0M8 12.4v2M5.6 14.4h4.8"/></svg>"##,
            Self::MicOff => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.2 2.2l11.6 11.6M5.8 5.8v1.6a2.2 2.2 0 0 0 3.7 1.6M9.8 6.4V4.2a2.2 2.2 0 0 0-3.9-1.4M3.4 7.8a4.6 4.6 0 0 0 7.7 3.4M8 12.4v2M5.6 14.4h4.8"/></svg>"##,
            Self::Volume2 => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.4 6.2h2.4L8.2 3.4v9.2L4.8 9.8H2.4z"/><path d="M10.8 5.6a3.4 3.4 0 0 1 0 4.8M12.6 3.8a6 6 0 0 1 0 8.4"/></svg>"##,
            Self::VolumeX => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2.4 6.2h2.4L8.2 3.4v9.2L4.8 9.8H2.4z"/><path d="M10.8 6.2l3.4 3.6M14.2 6.2l-3.4 3.6"/></svg>"##,
            Self::StopSquare => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="#000"><rect x="3.8" y="3.8" width="8.4" height="8.4" rx="1.6"/></svg>"##,
            Self::FolderOpen => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12.2V4.4c0-.7.5-1.2 1.2-1.2h3l1.4 1.6h5.2c.7 0 1.2.5 1.2 1.2v.6"/><path d="M2 12.2l1.6-4.8h10.8l-1.6 4.8c-.2.5-.6.8-1.1.8H3.1c-.6 0-1.1-.4-1.1-.8z"/></svg>"##,
            Self::ExternalLink => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M9.4 2.6h4v4M13.4 2.6L7.4 8.6M12.2 9.4v3c0 .6-.5 1.1-1.1 1.1H3.7c-.6 0-1.1-.5-1.1-1.1V4.9c0-.6.5-1.1 1.1-1.1h3"/></svg>"##,
            Self::Download => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2.4v8.2M4.8 7.6L8 10.8l3.2-3.2M2.8 13.2h10.4"/></svg>"##,
            Self::MousePointerClick => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M6.4 6.4l2.4 7 1.2-2.8 2.8-1.2-6.4-3z"/><path d="M6.2 2.2v1.6M2.2 6.2h1.6M3.4 3.4l1.1 1.1M9.2 3.4l-1.1 1.1"/></svg>"##,
        }
    }
}

/// Renders a crisp, theme-tinted SVG icon at the given logical pixel size.
pub fn icon(kind: Icon, size_px: f32, color: Hsla) -> Svg {
    svg()
        .data(kind.svg_bytes())
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
}

/// In-memory GPUI `AssetSource` exposing all embedded Snipark vector icons.
/// Can optionally be passed to `gpui_platform::application().with_assets(SniparkAssets)`
/// while `icon(...)` also works directly via GPUI's built-in `svg().data(...)`.
pub struct SniparkAssets;

impl AssetSource for SniparkAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let found = Icon::ALL
            .iter()
            .find(|ic| ic.asset_path() == path)
            .map(|ic| Cow::Borrowed(ic.svg_bytes()));
        Ok(found)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let items = Icon::ALL
            .iter()
            .filter(|ic| path.is_empty() || ic.asset_path().starts_with(path))
            .map(|ic| SharedString::from(ic.asset_path()))
            .collect();
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_icons_have_valid_svg_markup_and_unique_paths() {
        let mut paths = std::collections::HashSet::new();
        for &ic in Icon::ALL {
            let p = ic.asset_path();
            assert!(paths.insert(p), "duplicate icon path: {p}");
            let s = std::str::from_utf8(ic.svg_bytes()).expect("valid utf8 svg");
            assert!(s.starts_with("<svg ") && s.ends_with("</svg>"));
            assert!(s.contains("viewBox=\"0 0 16 16\""));
        }
    }

    #[test]
    fn asset_source_loads_every_icon() {
        let assets = SniparkAssets;
        for &ic in Icon::ALL {
            let loaded = assets.load(ic.asset_path()).expect("load ok");
            assert!(loaded.is_some(), "missing asset {}", ic.asset_path());
        }
        assert_eq!(
            assets.list("icons/").expect("list ok").len(),
            Icon::ALL.len()
        );
    }
}
