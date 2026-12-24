use std::sync::Arc;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, ObjectFit, Render,
    RenderImage, Window, WindowControlArea, div, img, prelude::*, px, rgb, rgba,
};
use snipark_capture::PixelBuffer;
use snipark_domain::ResolvedLocale;
use snipark_i18n::{TextKey, t};

use crate::capture::controller::CaptureCoordinator;
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::{bgra_to_render_image, drop_render_image, replace_render_image};
use crate::shared::icons::{Icon, icon};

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

/// Pure, chrome-free, capture-excluded live preview strip shown beside the scrolling capture area.
/// Dynamically grows taller as new frames stitch (clamping at display height without squishing width)
/// and contains ONLY the preview image — no status paragraphs or embedded action buttons.
pub struct ScrollPreviewView {
    coordinator: Entity<CaptureCoordinator>,
    focus_handle: FocusHandle,
    preview_img: Option<Arc<RenderImage>>,
}

impl ScrollPreviewView {
    pub fn new(coordinator: Entity<CaptureCoordinator>, cx: &mut Context<Self>) -> Self {
        Self {
            coordinator,
            focus_handle: cx.focus_handle(),
            preview_img: None,
        }
    }

    pub fn update_preview(
        &mut self,
        preview: PixelBuffer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = bgra_to_render_image(preview.width, preview.height, preview.to_bgra8());
        replace_render_image(&mut self.preview_img, next, Some(window), cx);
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

impl Drop for ScrollPreviewView {
    fn drop(&mut self) {
        self.preview_img = None;
    }
}

impl Focusable for ScrollPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ScrollPreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .id("scroll-preview-root")
            .size_full()
            .rounded(px(8.0))
            .bg(rgb(0x090D16))
            .border_1()
            .border_color(rgba(0xFFFFFF2E))
            .p(px(2.0))
            .overflow_hidden()
            .window_control_area(WindowControlArea::Drag)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .on_key_down(cx.listener(Self::handle_key_down));

        #[cfg(target_os = "macos")]
        {
            root = root.on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            });
        }

        if let Some(prev) = self.preview_img.clone() {
            root = root.child(
                div()
                    .size_full()
                    .rounded(px(6.0))
                    .overflow_hidden()
                    .child(img(prev).size_full().object_fit(ObjectFit::Fill)),
            );
        }
        root
    }
}

/// Separate horizontal screenshot-style floating toolbar anchored directly below the scrolling
/// capture frame (styled identically to `CaptureOverlayView`'s floating toolbar).
pub struct ScrollToolbarView {
    coordinator: Entity<CaptureCoordinator>,
    locale: ResolvedLocale,
    focus_handle: FocusHandle,
    scroll_auto: bool,
}

impl ScrollToolbarView {
    pub fn new(
        coordinator: Entity<CaptureCoordinator>,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            coordinator,
            locale,
            focus_handle: cx.focus_handle(),
            scroll_auto: false,
        }
    }

    pub fn set_auto_running(&mut self, running: bool, cx: &mut Context<Self>) {
        if self.scroll_auto != running {
            self.scroll_auto = running;
            cx.notify();
        }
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

impl Focusable for ScrollToolbarView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ScrollToolbarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let auto_running = self.scroll_auto;

        let bar = div()
            .id("scroll-toolbar-root")
            .size_full()
            .rounded(px(10.0))
            .bg(rgba(0x141923EA))
            .border_1()
            .border_color(rgba(0xFFFFFF26))
            .px(px(6.0))
            .py(px(5.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(5.0))
            .window_control_area(WindowControlArea::Drag)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .on_key_down(cx.listener(Self::handle_key_down));

        #[cfg(target_os = "macos")]
        let bar = bar.on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        });

        let auto_btn = div()
            .id("scroll-tb-auto")
            .h(px(26.0))
            .px(px(9.0))
            .rounded(px(6.0))
            .bg(if auto_running {
                rgb(0xDC2626)
            } else {
                rgb(0x2563EB)
            })
            .hover(|s| {
                s.bg(if auto_running {
                    rgb(0xB91C1C)
                } else {
                    rgb(0x1D4ED8)
                })
            })
            .flex()
            .items_center()
            .gap(px(5.0))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|v, _, _, cx| {
                v.scroll_auto = !v.scroll_auto;
                let enabled = v.scroll_auto;
                v.coordinator.update(cx, |c, _| c.set_scroll_auto(enabled));
                cx.notify();
            }))
            .child(icon(Icon::ScrollVertical, 13.0, rgb(0xFFFFFF).into()))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(0xFFFFFF))
                    .child(if auto_running {
                        t(self.locale, TextKey::CaptureScrollStop)
                    } else {
                        t(self.locale, TextKey::CaptureScrollAuto)
                    }),
            );

        let right_actions = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("scroll-tb-cancel")
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(rgba(0xFFFFFF22)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.coordinator.update(cx, |c, _| c.cancel_scroll_capture());
                    }))
                    .child(icon(Icon::Close, 14.0, rgb(0xF87171).into())),
            )
            .child(
                div()
                    .id("scroll-tb-done")
                    .h(px(26.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .bg(rgb(0x16A34A))
                    .hover(|s| s.bg(rgb(0x15803D)))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.coordinator.update(cx, |c, _| c.stop_scroll_capture());
                    }))
                    .child(icon(Icon::Check, 13.0, rgb(0xFFFFFF).into()))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(0xFFFFFF))
                            .child(t(self.locale, TextKey::CaptureScrollDone)),
                    ),
            );

        bar.child(auto_btn)
            .child(div().w(px(1.0)).h(px(16.0)).bg(rgba(0xFFFFFF22)))
            .child(right_actions)
    }
}
