use snipark_application::{
    ClipboardWritePayload, ClipboardWriteReceipt, PasteResult, PlatformClipboardBridge,
    TargetWindowContext,
};
use snipark_domain::{DisplayWorkArea, Point, Rect};

/// Lightweight headless/Linux bridge for CI and local testing (production targets are Windows & macOS).
#[derive(Debug, Default)]
pub struct LinuxPlatformBridge;

impl PlatformClipboardBridge for LinuxPlatformBridge {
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

    fn paste_into_target(&self, _expected_target: Option<&TargetWindowContext>) -> PasteResult {
        PasteResult::CopiedOnlyFallback("manual paste on linux".into())
    }

    fn restore_target_focus(&self, _expected_target: Option<&TargetWindowContext>) -> bool {
        false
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
