use std::sync::Arc;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, ObjectFit, Render,
    RenderImage, Window, WindowControlArea, div, img, prelude::*, px, rgb, rgba,
};
use snipark_capture::PixelBuffer;
use snipark_domain::{ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t, t_args};

use crate::capture::controller::CaptureCoordinator;
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::{bgra_to_render_image, drop_render_image, replace_render_image};

/// Transparent, click-through, capture-excluded border frame positioned around the active
/// scrolling-screenshot capture rectangle so user mouse wheel events pass straight through to the
/// target application while the capture region stays clearly visible.
pub struct ScrollFrameView;

impl Render for ScrollFrameView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .border_2()
            .border_color(rgb(0x38BDF8))
            .rounded(px(3.0))
    }
}

/// Compact, draggable, capture-excluded floating HUD shown beside the scrolling capture area.
/// Displays live frame count, stitched height, thumbnail strip, Auto-Scroll toggle, Done, and Cancel.
pub struct ScrollHudView {
    coordinator: Entity<CaptureCoordinator>,
    locale: ResolvedLocale,
    _theme_mode: ThemeMode,
    focus_handle: FocusHandle,

    scroll_auto: bool,
    frames: u32,
    total_height: u32,
    budget_hit: bool,
    preview_img: Option<Arc<RenderImage>>,
}

impl ScrollHudView {
    pub fn new(
        coordinator: Entity<CaptureCoordinator>,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        initial_height: u32,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            coordinator,
            locale,
            _theme_mode: theme_mode,
            focus_handle: cx.focus_handle(),
            scroll_auto: false,
            frames: 1,
            total_height: initial_height,
            budget_hit: false,
            preview_img: None,
        }
    }

    pub fn update_progress(
        &mut self,
        frames: u32,
        total_height: u32,
        preview: Option<PixelBuffer>,
        budget_hit: bool,
        auto_running: bool,
        cx: &mut Context<Self>,
    ) {
        self.frames = frames;
        self.total_height = total_height;
        self.budget_hit = budget_hit;
        self.scroll_auto = auto_running;
        if let Some(prev) = preview {
            let next = bgra_to_render_image(prev.width, prev.height, prev.to_bgra8());
            replace_render_image(&mut self.preview_img, next, None, cx);
        }
        cx.notify();
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        drop_render_image(&mut self.preview_img, Some(window), cx);
    }

    fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let coord = self.coordinator.clone();
        coord.update(cx, |c, _| c.cancel_scroll_capture());
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.to_ascii_lowercase().as_str() {
            "escape" => {
                let coord = self.coordinator.clone();
                coord.update(cx, |c, _| c.cancel_scroll_capture());
            }
            "enter" | "return" => {
                let coord = self.coordinator.clone();
                coord.update(cx, |c, _| c.stop_scroll_capture());
            }
            _ => {}
        }
    }
}

impl Drop for ScrollHudView {
    fn drop(&mut self) {
        self.preview_img = None;
    }
}

impl Focusable for ScrollHudView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ScrollHudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status_txt = if self.budget_hit {
            t(self.locale, TextKey::CaptureScrollBudgetHit).to_string()
        } else {
            t_args(
                self.locale,
                TextKey::CaptureScrollFrames,
                &[
                    ("count", &self.frames.to_string()),
                    ("height", &self.total_height.to_string()),
                ],
            )
        };

        let header = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .window_control_area(WindowControlArea::Drag)
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(0xF9FAFB))
                    .child(status_txt),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(0x9CA3AF))
                    .child(t(self.locale, TextKey::CaptureScrollHint)),
            );
        #[cfg(target_os = "macos")]
        let header = header.on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        });

        let mut root = div()
            .id("scroll-hud-root")
            .size_full()
            .rounded(px(10.0))
            .bg(rgba(0x111827F0))
            .border_1()
            .border_color(rgba(0xFFFFFF28))
            .p(px(10.0))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(8.0))
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(header);

        let mut preview_box = div()
            .w_full()
            .flex_1()
            .min_h(px(140.0))
            .rounded(px(6.0))
            .overflow_hidden()
            .bg(rgb(0x090D16))
            .border_1()
            .border_color(rgba(0xFFFFFF14))
            .flex()
            .items_center()
            .justify_center();
        if let Some(prev) = self.preview_img.clone() {
            preview_box = preview_box.child(img(prev).size_full().object_fit(ObjectFit::Contain));
        }
        root = root.child(preview_box);

        let auto_running = self.scroll_auto;
        let controls = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(6.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("scroll-hud-auto")
                    .flex_1()
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(if auto_running {
                        rgb(0xDC2626)
                    } else {
                        rgb(0x2563EB)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(0xFFFFFF))
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.scroll_auto = !v.scroll_auto;
                        let enabled = v.scroll_auto;
                        v.coordinator.update(cx, |c, _| c.set_scroll_auto(enabled));
                        cx.notify();
                    }))
                    .child(if auto_running {
                        t(self.locale, TextKey::CaptureScrollStop)
                    } else {
                        t(self.locale, TextKey::CaptureScrollAuto)
                    }),
            )
            .child(
                div()
                    .id("scroll-hud-done")
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(rgb(0x16A34A))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(0xFFFFFF))
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.coordinator.update(cx, |c, _| c.stop_scroll_capture());
                    }))
                    .child(t(self.locale, TextKey::CaptureScrollDone)),
            )
            .child(
                div()
                    .id("scroll-hud-cancel")
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(rgba(0xFFFFFF18))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .text_color(rgb(0xE5E7EB))
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.coordinator.update(cx, |c, _| c.cancel_scroll_capture());
                    }))
                    .child(t(self.locale, TextKey::CaptureActionCancel)),
            );

        root.child(controls)
    }
}
