use snipark_domain::{DisplayWorkArea, Point, Rect};

/// Detected input capability of the focused target control captured before Snipark opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetInputKind {
    /// Rich-text editors, chat inputs, documents, or unknown targets: preserve native image/file formats.
    #[default]
    RichOrUnknown,
    /// File managers & desktop surfaces (Explorer, Finder): accept files and image files via drop.
    FileManager,
    /// Strictly plain-text inputs (terminals, Notepad, Win32 Edit, URL/search bars):
    /// automatically convert image/file pastes into local filesystem paths.
    PlainTextOnly,
}

/// Snapshot of the target external window captured BEFORE Snipark opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetWindowContext {
    pub window_token: u64,
    pub process_id: u32,
    pub app_name: Option<String>,
    /// Focused child control handle (e.g. Win32 `GUITHREADINFO::hwndFocus`) if available.
    pub focus_child_token: Option<u64>,
    /// Classified input capability of the focused target control.
    pub input_kind: TargetInputKind,
}

#[derive(Debug, Clone)]
pub struct ClipboardWritePayload {
    pub plain_text: Option<String>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub image_png: Option<Vec<u8>>,
    pub file_paths: Option<Vec<String>>,
    pub operation_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardWriteReceipt {
    pub operation_token: String,
    pub sequence_number: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteResult {
    Pasted,
    CopiedOnlyFallback(String),
    WriteFailed(String),
}

/// Narrow platform boundary trait implemented by `snipark-platform`.
pub trait PlatformClipboardBridge: Send + Sync {
    fn write_clipboard(
        &self,
        payload: &ClipboardWritePayload,
        plain_only: bool,
    ) -> Result<ClipboardWriteReceipt, String>;

    /// Restores focus to `expected_target` if valid and sends OS paste shortcut;
    /// if target changed, closed, elevated, or permission is denied, returns `CopiedOnlyFallback`.
    fn paste_into_target(&self, expected_target: Option<&TargetWindowContext>) -> PasteResult;

    /// Restores OS foreground focus cleanly back to `expected_target` when dismissing Snipark
    /// via keyboard (`Esc`, toggle hotkey, etc.) without injecting any paste keystroke.
    fn restore_target_focus(&self, expected_target: Option<&TargetWindowContext>) -> bool;

    fn capture_target_context(&self) -> Option<TargetWindowContext>;

    /// Performs deeper OS control inspection (e.g. Windows UIA) ONLY right before pasting
    /// rich media/files when the fast open-time check returned `RichOrUnknown`, keeping panel
    /// open latency at zero COM/UIA overhead.
    fn refine_target_input_kind(&self, target: &TargetWindowContext) -> TargetInputKind {
        target.input_kind
    }

    fn current_displays(&self) -> Vec<DisplayWorkArea>;

    fn caret_or_cursor_anchor(&self) -> (Option<Rect>, Option<Point>);

    fn apply_launch_at_login(&self, enabled: bool) -> Result<(), String>;
}

/// Deterministic test/headless bridge.
#[derive(Debug, Default)]
pub struct NoopPlatformBridge;

impl PlatformClipboardBridge for NoopPlatformBridge {
    fn write_clipboard(
        &self,
        payload: &ClipboardWritePayload,
        _plain_only: bool,
    ) -> Result<ClipboardWriteReceipt, String> {
        Ok(ClipboardWriteReceipt {
            operation_token: payload.operation_token.clone(),
            sequence_number: None,
        })
    }

    fn paste_into_target(&self, expected_target: Option<&TargetWindowContext>) -> PasteResult {
        if expected_target.is_some() {
            PasteResult::Pasted
        } else {
            PasteResult::CopiedOnlyFallback("no verified target window".into())
        }
    }

    fn restore_target_focus(&self, expected_target: Option<&TargetWindowContext>) -> bool {
        expected_target.is_some()
    }

    fn capture_target_context(&self) -> Option<TargetWindowContext> {
        None
    }

    fn current_displays(&self) -> Vec<DisplayWorkArea> {
        vec![DisplayWorkArea {
            id: "primary".into(),
            work_area: Rect::new(0.0, 0.0, 1920.0, 1080.0),
            scale_factor: 1.0,
            is_primary: true,
        }]
    }

    fn caret_or_cursor_anchor(&self) -> (Option<Rect>, Option<Point>) {
        (None, Some(Point { x: 960.0, y: 540.0 }))
    }

    fn apply_launch_at_login(&self, _enabled: bool) -> Result<(), String> {
        Ok(())
    }
}
