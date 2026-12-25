use std::sync::Arc;

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, ObjectFit,
    Render, RenderImage, Window, WindowControlArea, canvas, div, img, point, prelude::*, px, rgb,
    rgba,
};
use snipark_capture::{ScrollDirection, ScrollPreviewFrame};
use snipark_domain::ResolvedLocale;
use snipark_i18n::{TextKey, t};

use crate::capture::controller::{CaptureCoordinator, ScrollFinishAction};
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::{bgra_to_render_image, drop_render_image, replace_render_image};
use crate::shared::icons::{Icon, icon};

struct ScrollTooltip(&'static str);

impl Render for ScrollTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(rgba(0x111827EE))
            .border_1()
            .border_color(rgba(0xFFFFFF22))
            .text_size(px(11.0))
            .text_color(rgb(0xF9FAFB))
            .child(self.0)
    }
}

/// Transparent, click-through, capture-excluded border frame positioned around the active
/// scrolling-screenshot capture rectangle so user mouse wheel events pass straight through to the
/// target application while the capture region stays clearly visible (PixPin blue frame).
pub struct ScrollFrameView;

impl Render for ScrollFrameView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .border_2()
            .border_color(rgb(0x3B82F6))
            .rounded(px(2.0))
    }
}

/// Pure, chrome-free, capture-excluded live preview strip shown beside (Vertical) or below/above
/// (Horizontal) the scrolling capture area.
///
/// Matches PixPin's live preview: crisp blue outer border (`#3B82F6`), dynamic growth along the
/// scroll axis, and a bright green current-viewport rectangle (`#22C55E`) overlaid directly on
/// top of the stitched preview showing the exact slice currently inside the capture frame
/// (tracking both forward and reverse scrolling live!).
pub struct ScrollPreviewView {
    coordinator: Entity<CaptureCoordinator>,
    focus_handle: FocusHandle,
    preview_img: Option<Arc<RenderImage>>,
    viewport_start_frac: f32,
    viewport_end_frac: f32,
    direction: ScrollDirection,
}

impl ScrollPreviewView {
    pub fn new(coordinator: Entity<CaptureCoordinator>, cx: &mut Context<Self>) -> Self {
        Self {
            coordinator,
            focus_handle: cx.focus_handle(),
            preview_img: None,
            viewport_start_frac: 0.0,
            viewport_end_frac: 1.0,
            direction: ScrollDirection::Vertical,
        }
    }

    pub fn update_preview(
        &mut self,
        frame: ScrollPreviewFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = bgra_to_render_image(
            frame.image.width,
            frame.image.height,
            frame.image.to_bgra8(),
        );
        replace_render_image(&mut self.preview_img, next, Some(window), cx);
        self.viewport_start_frac = frame.viewport_start_frac.clamp(0.0, 1.0);
        self.viewport_end_frac = frame.viewport_end_frac.clamp(self.viewport_start_frac, 1.0);
        self.direction = frame.direction;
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
                coord.update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Copy));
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
        let vp_start = self.viewport_start_frac;
        let vp_end = self.viewport_end_frac;
        let dir = self.direction;

        let mut root = div()
            .id("scroll-preview-root")
            .relative()
            .size_full()
            .bg(rgb(0x090D16))
            .border_2()
            .border_color(rgb(0x3B82F6))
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
                    .overflow_hidden()
                    .child(img(prev).size_full().object_fit(ObjectFit::Fill)),
            );
        }

        // Bright green current-viewport rectangle overlay matching PixPin!
        root = root.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let w = bounds.size.width.as_f32();
                    let h = bounds.size.height.as_f32();
                    if w < 4.0 || h < 4.0 {
                        return;
                    }
                    let ox = bounds.origin.x.as_f32();
                    let oy = bounds.origin.y.as_f32();
                    let vp_rect = match dir {
                        ScrollDirection::Vertical => {
                            let y0 = oy + h * vp_start;
                            let vh = (h * (vp_end - vp_start)).max(8.0).min(h);
                            Bounds::new(
                                point(px(ox), px(y0.min(oy + h - vh))),
                                gpui::size(px(w), px(vh)),
                            )
                        }
                        ScrollDirection::Horizontal => {
                            let x0 = ox + w * vp_start;
                            let vw = (w * (vp_end - vp_start)).max(8.0).min(w);
                            Bounds::new(
                                point(px(x0.min(ox + w - vw)), px(oy)),
                                gpui::size(px(vw), px(h)),
                            )
                        }
                    };
                    window.paint_quad(gpui::quad(
                        vp_rect,
                        px(0.0),
                        gpui::transparent_black(),
                        gpui::Edges::all(px(2.5)),
                        rgb(0x22C55E),
                        gpui::BorderStyle::Solid,
                    ));
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        );

        root
    }
}

/// PixPin-style separate horizontal floating toolbar anchored directly below the scrolling capture
/// frame: drag grip + live `W × H` dimensions + axis indicator + `纵向/横向` toggle + Auto-Scroll
/// toggle + Reset + Edit + OCR + Pin + Save + Cancel + Copy!
pub struct ScrollToolbarView {
    coordinator: Entity<CaptureCoordinator>,
    locale: ResolvedLocale,
    focus_handle: FocusHandle,
    scroll_auto: bool,
    direction: ScrollDirection,
    total_width: u32,
    total_height: u32,
}

impl ScrollToolbarView {
    pub fn new(
        coordinator: Entity<CaptureCoordinator>,
        locale: ResolvedLocale,
        init_w: u32,
        init_h: u32,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            coordinator,
            locale,
            focus_handle: cx.focus_handle(),
            scroll_auto: false,
            direction: ScrollDirection::Vertical,
            total_width: init_w,
            total_height: init_h,
        }
    }

    pub fn sync_status(
        &mut self,
        total_width: u32,
        total_height: u32,
        direction: ScrollDirection,
        auto_running: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = self.total_width != total_width
            || self.total_height != total_height
            || self.direction != direction
            || self.scroll_auto != auto_running;
        if changed {
            self.total_width = total_width;
            self.total_height = total_height;
            self.direction = direction;
            self.scroll_auto = auto_running;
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
                coord.update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Copy));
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
        let dir = self.direction;
        let locale = self.locale;

        let bar = div()
            .id("scroll-toolbar-root")
            .size_full()
            .rounded(px(10.0))
            .bg(rgba(0x141923F0))
            .border_1()
            .border_color(rgba(0xFFFFFF2A))
            .px(px(8.0))
            .py(px(4.0))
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

        let icon_btn = |id: &'static str, ic: Icon, tint: u32, tip_key: TextKey| {
            div()
                .id(id)
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(rgba(0xFFFFFF22)))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .tooltip(move |_w, cx| {
                    let lbl = t(locale, tip_key);
                    cx.new(|_| ScrollTooltip(lbl)).into()
                })
                .child(icon(ic, 14.5, rgb(tint).into()))
        };

        // Left: Drag grip + live dimensions (`W x H`) + direction axis icon + Vertical/Horizontal toggle
        let left_group = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(icon(Icon::GripDots, 13.0, rgba(0xFFFFFF66).into()))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(0xE5E7EB))
                    .child(format!("{} × {}", self.total_width, self.total_height)),
            )
            .child(icon(
                match dir {
                    ScrollDirection::Vertical => Icon::ArrowsVertical,
                    ScrollDirection::Horizontal => Icon::ScrollHorizontal,
                },
                13.5,
                rgb(0x60A5FA).into(),
            ))
            .child(
                div()
                    .id("scroll-tb-dir")
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(rgba(0xFFFFFF18))
                    .hover(|s| s.bg(rgba(0xFFFFFF28)))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|v, _, _, cx| {
                        let next = match v.direction {
                            ScrollDirection::Vertical => ScrollDirection::Horizontal,
                            ScrollDirection::Horizontal => ScrollDirection::Vertical,
                        };
                        v.direction = next;
                        v.scroll_auto = false;
                        v.coordinator
                            .update(cx, |c, _| c.set_scroll_direction(next));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(0xF9FAFB))
                            .child(match dir {
                                ScrollDirection::Vertical => {
                                    t(locale, TextKey::CaptureScrollVertical)
                                }
                                ScrollDirection::Horizontal => {
                                    t(locale, TextKey::CaptureScrollHorizontal)
                                }
                            }),
                    )
                    .child(icon(Icon::ChevronDown, 11.0, rgb(0x9CA3AF).into())),
            );

        // Middle + Right: Auto-Scroll toggle, Reset, Edit, OCR, Pin, Save, Cancel, Copy (matching PixPin!)
        let actions = div()
            .flex()
            .items_center()
            .gap(px(3.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("scroll-tb-auto")
                    .h(px(28.0))
                    .px(px(8.0))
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
                    .gap(px(4.0))
                    .cursor_pointer()
                    .tooltip(move |_w, cx| {
                        let lbl = if auto_running {
                            t(locale, TextKey::CaptureScrollStop)
                        } else {
                            t(locale, TextKey::CaptureScrollAuto)
                        };
                        cx.new(|_| ScrollTooltip(lbl)).into()
                    })
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.scroll_auto = !v.scroll_auto;
                        let enabled = v.scroll_auto;
                        v.coordinator.update(cx, |c, _| c.set_scroll_auto(enabled));
                        cx.notify();
                    }))
                    .child(icon(Icon::MouseScroll, 14.0, rgb(0xFFFFFF).into()))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(0xFFFFFF))
                            .child(if auto_running {
                                t(locale, TextKey::CaptureScrollStop)
                            } else {
                                t(locale, TextKey::CaptureScrollAuto)
                            }),
                    ),
            )
            .child(
                icon_btn(
                    "scroll-tb-reset",
                    Icon::Refresh,
                    0xE5E7EB,
                    TextKey::CaptureScrollReset,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.scroll_auto = false;
                    v.coordinator.update(cx, |c, _| c.reset_scroll_capture());
                    cx.notify();
                })),
            )
            .child(div().w(px(1.0)).h(px(16.0)).bg(rgba(0xFFFFFF22)))
            .child(
                icon_btn(
                    "scroll-tb-edit",
                    Icon::Pencil,
                    0xE5E7EB,
                    TextKey::CaptureScrollEdit,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.coordinator
                        .update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Edit));
                })),
            )
            .child(
                icon_btn(
                    "scroll-tb-ocr",
                    Icon::ScanText,
                    0xE5E7EB,
                    TextKey::CaptureActionOcr,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.coordinator
                        .update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Ocr));
                })),
            )
            .child(
                icon_btn(
                    "scroll-tb-pin",
                    Icon::Pin,
                    0xE5E7EB,
                    TextKey::CaptureActionPin,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.coordinator
                        .update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Pin));
                })),
            )
            .child(
                icon_btn(
                    "scroll-tb-save",
                    Icon::Save,
                    0xE5E7EB,
                    TextKey::CaptureActionSave,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.coordinator
                        .update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Save));
                })),
            )
            .child(
                icon_btn(
                    "scroll-tb-cancel",
                    Icon::Close,
                    0xF87171,
                    TextKey::CaptureActionCancel,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.coordinator.update(cx, |c, _| c.cancel_scroll_capture());
                })),
            )
            .child(
                div()
                    .id("scroll-tb-copy")
                    .h(px(28.0))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .bg(rgb(0x16A34A))
                    .hover(|s| s.bg(rgb(0x15803D)))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .tooltip(move |_w, cx| {
                        let lbl = t(locale, TextKey::CaptureActionCopy);
                        cx.new(|_| ScrollTooltip(lbl)).into()
                    })
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.coordinator
                            .update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Copy));
                    }))
                    .child(icon(Icon::Copy, 13.5, rgb(0xFFFFFF).into())),
            );

        bar.child(left_group).child(actions)
    }
}
