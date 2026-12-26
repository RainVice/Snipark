use snipark_application::{
    ClipboardWritePayload, ClipboardWriteReceipt, NoopPlatformBridge, PasteResult,
    PlatformClipboardBridge, TargetWindowContext,
};
use snipark_domain::{DisplayWorkArea, Point, Rect};

/// Lightweight headless/Linux bridge for CI and local testing (production targets are Windows & macOS).
#[derive(Debug, Default)]
pub struct LinuxPlatformBridge(NoopPlatformBridge);

impl PlatformClipboardBridge for LinuxPlatformBridge {
    fn write_clipboard(
        &self,
        payload: &ClipboardWritePayload,
        plain_only: bool,
    ) -> Result<ClipboardWriteReceipt, String> {
        self.0.write_clipboard(payload, plain_only)
    }

    fn paste_into_target(&self, _expected_target: Option<&TargetWindowContext>) -> PasteResult {
        PasteResult::CopiedOnlyFallback("manual paste on linux".into())
    }

    fn restore_target_focus(&self, _expected_target: Option<&TargetWindowContext>) -> bool {
        false
    }

    fn capture_target_context(&self) -> Option<TargetWindowContext> {
        self.0.capture_target_context()
    }

    fn current_displays(&self) -> Vec<DisplayWorkArea> {
        self.0.current_displays()
    }

    fn caret_or_cursor_anchor(&self) -> (Option<Rect>, Option<Point>) {
        self.0.caret_or_cursor_anchor()
    }

    fn apply_launch_at_login(&self, enabled: bool) -> Result<(), String> {
        self.0.apply_launch_at_login(enabled)
    }
}
