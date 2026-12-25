use std::sync::Arc;

use gpui::{
    AnimationExt, App, Bounds, Context, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent,
    MouseButton, ObjectFit, Render, RenderImage, SharedString, SpringAnimation, Window,
    WindowControlArea, canvas, div, img, point, prelude::*, px, rgb, rgba,
};
use raw_window_handle::HasWindowHandle;
use snipark_capture::{PixelBuffer, ScrollDirection, ScrollPreviewFrame};
use snipark_domain::{GlassEngine, GlassSettings, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t};
use snipark_platform::position_floating_window;

use crate::capture::controller::{CaptureCoordinator, ScrollFinishAction};
use crate::shared::config_store::{DismissPanel, resolve_adaptive_panel_dark};
use crate::shared::event_wake::{bgra_to_render_image, drop_render_image, replace_render_image};
use crate::shared::glass_controls::GlassControlPalette;
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{SPRING_POPOVER_ENTER, synthesize_dock_glass_surface};
use crate::shared::theme::ThemeTokens;

/// Soft floating drop-shadow padding around the Liquid Glass scroll toolbar & dropdown.
pub const SCROLL_TOOLBAR_GLASS_PAD: f32 = 12.0;

/// Inner pill height matching the main capture Liquid Glass dock (`44px`).
pub const SCROLL_TOOLBAR_PILL_H: f32 = 44.0;

/// Extra logical window height reserved temporarily while the real Direction Dropdown list is open.
const SCROLL_DIR_MENU_EXTRA_H: f32 = 104.0;

/// Computes a guaranteed-unclipped logical pill `(width, height)` for `ScrollToolbarView`
/// tailored to `locale` (accounting for 5-digit `9999 × 99999` dimensions, direction pill,
/// Auto-Scroll pill, 6 action icons, circular Copy button, and generous breathing margin).
pub fn compute_scroll_toolbar_pill_size(locale: ResolvedLocale) -> (f32, f32) {
    let w = match locale {
        ResolvedLocale::ZhCn => 616.0,
        ResolvedLocale::EnUs => 658.0,
    };
    (w, SCROLL_TOOLBAR_PILL_H)
}

struct ScrollTooltip(&'static str);

impl Render for ScrollTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(7.0))
            .bg(rgba(0x111827F2))
            .border_1()
            .border_color(rgba(0xFFFFFF26))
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
/// scroll axis, and a bright green current-viewport rectangle (`#22C55E`) overlaid flush inside
/// the preview showing the exact slice currently inside the capture frame (tracking forward and
/// reverse scrolling smoothly with zero jumping).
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

        // Bright green current-viewport rectangle overlay flush inside the blue outer border.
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
            .inset(px(2.0)),
        );

        root
    }
}

/// Unified Liquid Glass horizontal floating toolbar anchored directly below the scrolling capture
/// frame. Reuses the exact same Settings-grade frosted Liquid Glass surface engine and
/// `GlassControlPalette` as the main screenshot dock (ZERO hard vertical dividers, pure-icon
/// circular monochrome Copy button, generous unclipped width budget, and Liquid Glass Direction
/// Dropdown list).
pub struct ScrollToolbarView {
    coordinator: Entity<CaptureCoordinator>,
    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    glass: GlassSettings,
    focus_handle: FocusHandle,
    scroll_auto: bool,
    direction: ScrollDirection,
    total_width: u32,
    total_height: u32,
    dir_menu_open: bool,
    expand_upward: bool,
    /// Outer transparent window rect (includes `SCROLL_TOOLBAR_GLASS_PAD` on all 4 sides).
    anchor_win_rect: Rect,
    display_logical: Rect,
    scale_factor: f32,
    backdrop: Option<Arc<PixelBuffer>>,
    pill_glass_img: Option<Arc<RenderImage>>,
    pill_glass_key: Option<(i32, i32, bool, GlassSettings)>,
    pill_is_dark: bool,
    dropdown_glass_img: Option<Arc<RenderImage>>,
    dropdown_glass_key: Option<(i32, i32, bool, GlassSettings)>,
}

impl ScrollToolbarView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        coordinator: Entity<CaptureCoordinator>,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        glass: GlassSettings,
        init_w: u32,
        init_h: u32,
        win_rect: Rect,
        display_logical: Rect,
        scale_factor: f32,
        backdrop: Option<Arc<PixelBuffer>>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            coordinator,
            locale,
            theme_mode,
            glass,
            focus_handle: cx.focus_handle(),
            scroll_auto: false,
            direction: ScrollDirection::Vertical,
            total_width: init_w,
            total_height: init_h,
            dir_menu_open: false,
            expand_upward: false,
            anchor_win_rect: win_rect,
            display_logical,
            scale_factor,
            backdrop,
            pill_glass_img: None,
            pill_glass_key: None,
            pill_is_dark: true,
            dropdown_glass_img: None,
            dropdown_glass_key: None,
        }
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        drop_render_image(&mut self.pill_glass_img, Some(window), cx);
        drop_render_image(&mut self.dropdown_glass_img, Some(window), cx);
        self.pill_glass_key = None;
        self.dropdown_glass_key = None;
        self.backdrop = None;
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

    fn resolve_pill_glass(
        &mut self,
        pill_w: f32,
        pill_h: f32,
        os_dark: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> (Option<Arc<RenderImage>>, bool) {
        let fallback_luma = self.backdrop.as_ref().map(|b| sample_avg_luma(b));
        let is_dark = resolve_adaptive_panel_dark(self.theme_mode, fallback_luma, os_dark, None);
        self.pill_is_dark = is_dark;

        if self.glass.engine == GlassEngine::Solid {
            if self.pill_glass_img.is_some() {
                drop_render_image(&mut self.pill_glass_img, Some(window), cx);
                self.pill_glass_key = None;
            }
            return (None, is_dark);
        }

        let key = (
            pill_w.round() as i32,
            pill_h.round() as i32,
            is_dark,
            self.glass.clamped(),
        );
        if self.pill_glass_key == Some(key) && self.pill_glass_img.is_some() {
            return (self.pill_glass_img.clone(), is_dark);
        }

        let src_buf = self
            .backdrop
            .clone()
            .unwrap_or_else(|| Arc::new(synthetic_fallback_backdrop(is_dark)));
        let region = Rect::new(0.0, 0.0, src_buf.width as f32, src_buf.height as f32);
        let next = synthesize_dock_glass_surface(
            &src_buf.rgba,
            src_buf.width,
            src_buf.height,
            region,
            pill_w,
            pill_h,
            pill_h * 0.5,
            SCROLL_TOOLBAR_GLASS_PAD,
            is_dark,
            &self.glass,
        )
        .map(|(img, _)| img);

        replace_render_image(&mut self.pill_glass_img, next.clone(), Some(window), cx);
        self.pill_glass_key = next.is_some().then_some(key);
        (next, is_dark)
    }

    fn resolve_dropdown_glass(
        &mut self,
        dd_w: f32,
        dd_h: f32,
        is_dark: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        if self.glass.engine == GlassEngine::Solid {
            if self.dropdown_glass_img.is_some() {
                drop_render_image(&mut self.dropdown_glass_img, Some(window), cx);
                self.dropdown_glass_key = None;
            }
            return None;
        }
        let key = (
            dd_w.round() as i32,
            dd_h.round() as i32,
            is_dark,
            self.glass.clamped(),
        );
        if self.dropdown_glass_key == Some(key) && self.dropdown_glass_img.is_some() {
            return self.dropdown_glass_img.clone();
        }
        let src_buf = self
            .backdrop
            .clone()
            .unwrap_or_else(|| Arc::new(synthetic_fallback_backdrop(is_dark)));
        let region = Rect::new(0.0, 0.0, src_buf.width as f32, src_buf.height as f32);
        let next = synthesize_dock_glass_surface(
            &src_buf.rgba,
            src_buf.width,
            src_buf.height,
            region,
            dd_w,
            dd_h,
            14.0,
            SCROLL_TOOLBAR_GLASS_PAD,
            is_dark,
            &self.glass,
        )
        .map(|(img, _)| img);
        replace_render_image(&mut self.dropdown_glass_img, next.clone(), Some(window), cx);
        self.dropdown_glass_key = next.is_some().then_some(key);
        next
    }

    fn set_dir_menu_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.dir_menu_open == open {
            return;
        }
        let win_w = self.anchor_win_rect.size.width;
        let win_h = self.anchor_win_rect.size.height;

        if open {
            let wb = window.bounds();
            let cur_x = wb.origin.x.as_f32();
            let cur_y = wb.origin.y.as_f32();
            let cur_rect = Rect::new(cur_x, cur_y, win_w, win_h);
            self.anchor_win_rect = cur_rect;
            let expand_up = cfg!(target_os = "windows")
                && cur_rect.bottom() + SCROLL_DIR_MENU_EXTRA_H
                    > self.display_logical.bottom() - 8.0
                && cur_rect.top() - SCROLL_DIR_MENU_EXTRA_H >= self.display_logical.top() + 4.0;
            self.expand_upward = expand_up;
            self.dir_menu_open = true;

            let expanded = if expand_up {
                Rect::new(
                    cur_rect.origin.x,
                    cur_rect.origin.y - SCROLL_DIR_MENU_EXTRA_H,
                    win_w,
                    win_h + SCROLL_DIR_MENU_EXTRA_H,
                )
            } else {
                Rect::new(
                    cur_rect.origin.x,
                    cur_rect.origin.y,
                    win_w,
                    win_h + SCROLL_DIR_MENU_EXTRA_H,
                )
            };
            self.apply_window_rect(window, expanded, cx);
        } else {
            self.dir_menu_open = false;
            let restore = self.anchor_win_rect;
            self.apply_window_rect(window, restore, cx);
        }
        cx.notify();
    }

    fn apply_window_rect(&self, window: &mut Window, rect: Rect, cx: &mut Context<Self>) {
        if cfg!(target_os = "windows") {
            if let Ok(raw) = HasWindowHandle::window_handle(window) {
                position_floating_window(raw.as_raw(), rect, self.scale_factor);
            }
        } else {
            window.resize(gpui::size(px(rect.size.width), px(rect.size.height)));
        }
        window.bounds_changed(cx);
    }

    fn select_direction(
        &mut self,
        next: ScrollDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.direction != next;
        self.set_dir_menu_open(false, window, cx);
        if changed {
            self.direction = next;
            self.scroll_auto = false;
            self.coordinator
                .update(cx, |c, _| c.set_scroll_direction(next));
            cx.notify();
        }
    }

    fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dir_menu_open {
            self.set_dir_menu_open(false, window, cx);
            return;
        }
        let coord = self.coordinator.clone();
        coord.update(cx, |c, _| c.cancel_scroll_capture());
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.to_ascii_lowercase().as_str() {
            "escape" => {
                if self.dir_menu_open {
                    self.set_dir_menu_open(false, window, cx);
                } else {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, _| c.cancel_scroll_capture());
                }
            }
            "enter" | "return" => {
                if self.dir_menu_open {
                    self.set_dir_menu_open(false, window, cx);
                } else {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Copy));
                }
            }
            _ => {}
        }
    }
}

impl Drop for ScrollToolbarView {
    fn drop(&mut self) {
        self.pill_glass_img = None;
        self.dropdown_glass_img = None;
        self.backdrop = None;
    }
}

impl Focusable for ScrollToolbarView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ScrollToolbarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let auto_running = self.scroll_auto;
        let dir = self.direction;
        let locale = self.locale;
        let menu_open = self.dir_menu_open;
        let expand_up = self.expand_upward;
        let pad = SCROLL_TOOLBAR_GLASS_PAD;
        let pill_w = (self.anchor_win_rect.size.width - pad * 2.0).max(320.0);
        let pill_h = (self.anchor_win_rect.size.height - pad * 2.0).max(SCROLL_TOOLBAR_PILL_H);
        let os_dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let is_glass = self.glass.engine != GlassEngine::Solid;
        let (pill_glass, is_dark) = self.resolve_pill_glass(pill_w, pill_h, os_dark, window, cx);
        let pal = GlassControlPalette::resolve(is_dark, is_glass);
        let theme = if is_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };

        let hover_bg = pal.hover_bg;
        let ink_primary = pal.ink_primary;
        let ink_muted = pal.ink_muted;
        let cancel_tint: Hsla = if is_dark {
            rgb(0xFCA5A5).into()
        } else {
            rgb(0xDC2626).into()
        };
        let copy_circle_bg: Hsla = if is_dark {
            rgb(0xF8FAFC).into()
        } else {
            rgb(0x0F172A).into()
        };
        let copy_circle_hover: Hsla = if is_dark {
            rgb(0xE2E8F0).into()
        } else {
            rgb(0x1E293B).into()
        };
        let copy_icon_ink: Hsla = if is_dark {
            rgb(0x0F172A).into()
        } else {
            rgb(0xF8FAFC).into()
        };

        let icon_btn = |id: &'static str, ic: Icon, tint: Hsla, tip_key: TextKey| {
            div()
                .id(id)
                .flex_shrink_0()
                .w(px(30.0))
                .h(px(30.0))
                .rounded_full()
                .hover(move |s| s.bg(hover_bg))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .tooltip(move |_w, cx| {
                    let lbl = t(locale, tip_key);
                    cx.new(|_| ScrollTooltip(lbl)).into()
                })
                .child(icon(ic, 14.5, tint))
        };

        // Left: Drag grip + live tabular dimensions (`W × H`) + Liquid Glass Direction Dropdown pill
        let left_group = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(icon(Icon::GripDots, 13.0, ink_muted))
            .child(
                div()
                    .flex_shrink_0()
                    .min_w(px(74.0))
                    .whitespace_nowrap()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(ink_primary)
                    .child(format!("{} × {}", self.total_width, self.total_height)),
            )
            .child(
                div()
                    .id("scroll-tb-dir")
                    .flex_shrink_0()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded_full()
                    .bg(if menu_open {
                        pal.active_btn_bg
                    } else {
                        pal.track_bg
                    })
                    .when(menu_open, |el| {
                        el.border_1()
                            .border_color(pal.active_btn_rim)
                            .shadow(pal.control_shadow.clone())
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|v, _, window, cx| {
                        let next_open = !v.dir_menu_open;
                        v.set_dir_menu_open(next_open, window, cx);
                    }))
                    .child(icon(
                        match dir {
                            ScrollDirection::Vertical => Icon::ArrowsVertical,
                            ScrollDirection::Horizontal => Icon::ScrollHorizontal,
                        },
                        13.0,
                        pal.slider_fill_bg,
                    ))
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(ink_primary)
                            .child(match dir {
                                ScrollDirection::Vertical => {
                                    t(locale, TextKey::CaptureScrollVertical)
                                }
                                ScrollDirection::Horizontal => {
                                    t(locale, TextKey::CaptureScrollHorizontal)
                                }
                            }),
                    )
                    .child(icon(
                        if menu_open {
                            Icon::ChevronUp
                        } else {
                            Icon::ChevronDown
                        },
                        10.0,
                        ink_muted,
                    )),
            );

        // Middle + Right: Auto-Scroll pill, Reset, Edit, OCR, Pin, Save, Cancel, Circular Copy
        // ZERO hard vertical dividers — clean spatial rhythm matching the main Liquid Glass dock!
        let actions = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(3.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("scroll-tb-auto")
                    .flex_shrink_0()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded_full()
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
                    .shadow(pal.control_shadow.clone())
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .tooltip(move |_w, cx| {
                        let lbl = if auto_running {
                            t(locale, TextKey::CaptureScrollStop)
                        } else {
                            t(locale, TextKey::CaptureScrollAuto)
                        };
                        cx.new(|_| ScrollTooltip(lbl)).into()
                    })
                    .on_click(cx.listener(|v, _, window, cx| {
                        if v.dir_menu_open {
                            v.set_dir_menu_open(false, window, cx);
                        }
                        v.scroll_auto = !v.scroll_auto;
                        let enabled = v.scroll_auto;
                        v.coordinator.update(cx, |c, _| c.set_scroll_auto(enabled));
                        cx.notify();
                    }))
                    .child(icon(Icon::MouseScroll, 13.5, rgb(0xFFFFFF).into()))
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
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
                    ink_primary,
                    TextKey::CaptureScrollReset,
                )
                .on_click(cx.listener(|v, _, window, cx| {
                    if v.dir_menu_open {
                        v.set_dir_menu_open(false, window, cx);
                    }
                    v.scroll_auto = false;
                    v.coordinator.update(cx, |c, _| c.reset_scroll_capture());
                    cx.notify();
                })),
            )
            .child(div().w(px(4.0)).flex_shrink_0())
            .child(
                icon_btn(
                    "scroll-tb-edit",
                    Icon::Pencil,
                    ink_primary,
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
                    ink_primary,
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
                    ink_primary,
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
                    ink_primary,
                    TextKey::CaptureActionSave,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.coordinator
                        .update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Save));
                })),
            )
            .child(div().w(px(4.0)).flex_shrink_0())
            .child(
                icon_btn(
                    "scroll-tb-cancel",
                    Icon::Close,
                    cancel_tint,
                    TextKey::CaptureActionCancel,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.coordinator.update(cx, |c, _| c.cancel_scroll_capture());
                })),
            )
            .child(
                div()
                    .id("scroll-tb-copy")
                    .flex_shrink_0()
                    .ml(px(3.0))
                    .w(px(32.0))
                    .h(px(32.0))
                    .rounded_full()
                    .bg(copy_circle_bg)
                    .hover(move |s| s.bg(copy_circle_hover))
                    .shadow(pal.control_shadow.clone())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(move |_w, cx| {
                        let lbl = t(locale, TextKey::CaptureActionCopy);
                        cx.new(|_| ScrollTooltip(lbl)).into()
                    })
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.coordinator
                            .update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Copy));
                    }))
                    .child(icon(Icon::Copy, 15.0, copy_icon_ink)),
            );

        let mut bar = div()
            .id("scroll-toolbar-pill")
            .absolute()
            .left(px(pad))
            .w(px(pill_w))
            .h(px(pill_h))
            .rounded_full()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        bar = if menu_open && expand_up {
            bar.bottom(px(pad))
        } else {
            bar.top(px(pad))
        };

        if !menu_open {
            bar = bar.window_control_area(WindowControlArea::Drag);
            #[cfg(target_os = "macos")]
            {
                bar = bar.on_mouse_down(MouseButton::Left, |_, window, _| {
                    window.start_window_move();
                });
            }
        }

        if let Some(glass_img) = pill_glass {
            bar = bar.child(
                div()
                    .absolute()
                    .left(px(-pad))
                    .top(px(-pad))
                    .w(px(pill_w + pad * 2.0))
                    .h(px(pill_h + pad * 2.0))
                    .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
            );
        } else {
            bar = bar
                .bg(theme.solid_card_bg)
                .border_1()
                .border_color(theme.border)
                .shadow(theme.popover_shadow());
        }

        bar = bar.child(
            div()
                .relative()
                .size_full()
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(left_group)
                .child(actions),
        );

        let mut host = div()
            .id("scroll-toolbar-root")
            .relative()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .on_key_down(cx.listener(Self::handle_key_down));

        if menu_open {
            host = host.on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, window, cx| {
                    v.set_dir_menu_open(false, window, cx);
                }),
            );
        }

        host = host.child(bar);

        // Real Liquid Glass floating dropdown list for Vertical / Horizontal selection!
        if menu_open {
            let dd_w = 176.0f32;
            let dd_h = 80.0f32;
            let dd_glass = self.resolve_dropdown_glass(dd_w, dd_h, is_dark, window, cx);
            let mut dropdown = div()
                .id("scroll-dir-dropdown")
                .absolute()
                .left(px(pad + 94.0))
                .w(px(dd_w))
                .h(px(dd_h))
                .rounded(px(14.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

            let dd_y_anchor = pad + pill_h + 8.0;
            dropdown = if expand_up {
                dropdown.bottom(px(dd_y_anchor))
            } else {
                dropdown.top(px(dd_y_anchor))
            };

            if let Some(gimg) = dd_glass {
                dropdown = dropdown.child(
                    div()
                        .absolute()
                        .left(px(-pad))
                        .top(px(-pad))
                        .w(px(dd_w + pad * 2.0))
                        .h(px(dd_h + pad * 2.0))
                        .child(img(gimg).size_full().object_fit(ObjectFit::Fill)),
                );
            } else {
                dropdown = dropdown
                    .bg(theme.solid_card_bg)
                    .border_1()
                    .border_color(theme.border)
                    .shadow(theme.popover_shadow());
            }

            let mut dd_list = div()
                .relative()
                .size_full()
                .p(px(5.0))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.0));

            for &(opt_dir, ic, label_key, row_id) in &[
                (
                    ScrollDirection::Vertical,
                    Icon::ArrowsVertical,
                    TextKey::CaptureScrollVerticalFull,
                    "scroll-dir-opt-v",
                ),
                (
                    ScrollDirection::Horizontal,
                    Icon::ScrollHorizontal,
                    TextKey::CaptureScrollHorizontalFull,
                    "scroll-dir-opt-h",
                ),
            ] {
                let selected = dir == opt_dir;
                let active_bg = pal.active_btn_bg;
                dd_list = dd_list.child(
                    div()
                        .id(row_id)
                        .h(px(33.0))
                        .px(px(10.0))
                        .rounded(px(9.0))
                        .bg(if selected {
                            active_bg
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(move |s| s.bg(if selected { active_bg } else { hover_bg }))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |v, _, window, cx| {
                            v.select_direction(opt_dir, window, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(icon(
                                    ic,
                                    13.5,
                                    if selected {
                                        pal.slider_fill_bg
                                    } else {
                                        ink_muted
                                    },
                                ))
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_size(px(12.0))
                                        .font_weight(if selected {
                                            gpui::FontWeight::SEMIBOLD
                                        } else {
                                            gpui::FontWeight::NORMAL
                                        })
                                        .text_color(ink_primary)
                                        .child(t(locale, label_key)),
                                ),
                        )
                        .when(selected, |el| {
                            el.child(icon(Icon::Check, 13.0, pal.slider_fill_bg))
                        }),
                );
            }

            let animated_dd = dropdown.child(dd_list).with_spring(
                SharedString::from("scroll-dir-dd-open"),
                SpringAnimation::new(SPRING_POPOVER_ENTER).to(1.0).from(0.0),
                move |el, p| el.opacity((p * 1.6).clamp(0.0, 1.0)),
            );
            host = host.child(animated_dd);
        }

        host
    }
}

fn sample_avg_luma(buf: &PixelBuffer) -> f32 {
    if buf.width == 0 || buf.height == 0 || buf.rgba.len() < 4 {
        return 0.2;
    }
    let step_x = (buf.width / 12).max(1);
    let step_y = (buf.height / 12).max(1);
    let mut sum = 0.0f32;
    let mut count = 0u32;
    let mut y = 0;
    while y < buf.height {
        let mut x = 0;
        while x < buf.width {
            let idx = (y as usize * buf.width as usize + x as usize) * 4;
            let r = buf.rgba[idx] as f32 / 255.0;
            let g = buf.rgba[idx + 1] as f32 / 255.0;
            let b = buf.rgba[idx + 2] as f32 / 255.0;
            sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
            count += 1;
            x += step_x;
        }
        y += step_y;
    }
    if count == 0 { 0.2 } else { sum / count as f32 }
}

fn synthetic_fallback_backdrop(is_dark: bool) -> PixelBuffer {
    if is_dark {
        PixelBuffer::solid(64, 32, 22, 28, 42, 255)
    } else {
        PixelBuffer::solid(64, 32, 236, 241, 249, 255)
    }
}
