use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnimationExt, App, Bounds, Context, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent,
    MouseButton, ObjectFit, Render, RenderImage, SharedString, SpringAnimation, Window, canvas,
    div, img, point, prelude::*, px, rgb, rgba,
};
use snipark_capture::{PixelBuffer, ScrollDirection, ScrollPreviewFrame};
use snipark_domain::{GlassEngine, GlassSettings, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t};
use snipark_platform::{
    is_macos, is_windows, native_window_logical_origin, position_floating_window,
    prefers_reduced_motion,
};

use crate::capture::controller::{CaptureCoordinator, ScrollFinishAction};
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::bgra_to_render_image;
use crate::shared::glass_controls::{
    CachedDockGlass, DockSurfaceRequest, GlassControlPalette, resolve_dock_glass_surface,
    synthetic_fallback_backdrop,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{SPRING_POPOVER_ENTER, spring_for_motion};
use crate::shared::theme::ThemeTokens;
use crate::shared::ui_kit::{
    attach_window_drag, drop_render_image, raw_window_handle_of, replace_render_image,
    simple_tooltip, simple_tooltip_with_shortcut,
};

/// Soft floating drop-shadow padding around the Liquid Glass scroll toolbar & dropdown.
pub const SCROLL_TOOLBAR_GLASS_PAD: f32 = 12.0;

/// Inner pill height matching the main capture Liquid Glass dock (`44px`).
pub const SCROLL_TOOLBAR_PILL_H: f32 = 44.0;

/// Extra logical window height reserved temporarily while the real Direction Dropdown list is open.
const SCROLL_DIR_MENU_EXTRA_H: f32 = 104.0;

/// Live status surfaced on the scrolling capture HUD so users immediately see readiness,
/// auto-scroll end detection, stalled scroll hints, or safety budget limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollStatusNotice {
    Ready,
    AutoStopped,
    Stalled,
    BudgetHit,
}

impl ScrollStatusNotice {
    pub fn label_key(self) -> TextKey {
        match self {
            Self::Ready => TextKey::CaptureScrollStatusReady,
            Self::AutoStopped => TextKey::CaptureScrollStatusAutoStopped,
            Self::Stalled => TextKey::CaptureScrollStatusStalled,
            Self::BudgetHit => TextKey::CaptureScrollBudgetHit,
        }
    }
}

/// Configuration bundle for constructing [`ScrollToolbarView`] without `too_many_arguments`.
pub struct ScrollToolbarConfig {
    pub coordinator: Entity<CaptureCoordinator>,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
    pub init_w: u32,
    pub init_h: u32,
    pub win_rect: Rect,
    pub display_logical: Rect,
    pub scale_factor: f32,
    pub backdrop: Option<Arc<PixelBuffer>>,
}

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
/// scroll axis, bright green current-viewport rectangle (`#22C55E`) overlaid flush inside the
/// preview, and a subtle status pill on initial ready / auto-stopped / stalled / budget states.
pub struct ScrollPreviewView {
    coordinator: Entity<CaptureCoordinator>,
    locale: ResolvedLocale,
    focus_handle: FocusHandle,
    preview_img: Option<Arc<RenderImage>>,
    viewport_start_frac: f32,
    viewport_end_frac: f32,
    direction: ScrollDirection,
    status_notice: Option<ScrollStatusNotice>,
}

impl ScrollPreviewView {
    pub fn new(
        coordinator: Entity<CaptureCoordinator>,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            coordinator,
            locale,
            focus_handle: cx.focus_handle(),
            preview_img: None,
            viewport_start_frac: 0.0,
            viewport_end_frac: 1.0,
            direction: ScrollDirection::Vertical,
            status_notice: Some(ScrollStatusNotice::Ready),
        }
    }

    pub fn update_preview(
        &mut self,
        frame: ScrollPreviewFrame,
        status_notice: Option<ScrollStatusNotice>,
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
        self.status_notice = status_notice;
        cx.notify();
    }

    pub fn set_status_notice(
        &mut self,
        status_notice: Option<ScrollStatusNotice>,
        cx: &mut Context<Self>,
    ) {
        if self.status_notice != status_notice {
            self.status_notice = status_notice;
            cx.notify();
        }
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
                cx.stop_propagation();
                let coord = self.coordinator.clone();
                coord.update(cx, |c, _| c.cancel_scroll_capture());
            }
            "enter" | "return" => {
                cx.stop_propagation();
                let coord = self.coordinator.clone();
                coord.update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Copy));
            }
            "space" | " " => {
                cx.stop_propagation();
                let coord = self.coordinator.clone();
                coord.update(cx, |c, _| c.toggle_scroll_auto());
            }
            "r" if !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.platform => {
                cx.stop_propagation();
                let coord = self.coordinator.clone();
                coord.update(cx, |c, _| c.reset_scroll_capture());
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
        let locale = self.locale;
        let notice = self.status_notice;

        let mut root = attach_window_drag(
            div()
                .id("scroll-preview-root")
                .relative()
                .size_full()
                .bg(rgb(0x090D16))
                .border_2()
                .border_color(rgb(0x3B82F6))
                .overflow_hidden(),
        )
        .track_focus(&self.focus_handle)
        .on_action(cx.listener(Self::handle_dismiss_action))
        .on_key_down(cx.listener(Self::handle_key_down));

        if let Some(prev) = self.preview_img.clone() {
            root = root.child(
                div()
                    .size_full()
                    .overflow_hidden()
                    .child(img(prev).size_full().object_fit(ObjectFit::Fill)),
            );
        } else {
            root = root.child(
                div()
                    .size_full()
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(icon(Icon::MouseScroll, 20.0, rgb(0x60A5FA).into()))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(0xE2E8F0))
                            .child(t(locale, TextKey::CaptureScrollStatusReady)),
                    ),
            );
        }

        // Bright green current-viewport rectangle overlay flush inside the blue outer border.
        if self.preview_img.is_some() {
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
        }

        // Compact floating bottom status pill when stalled / auto-stopped / budget reached / ready.
        if let Some(st) = notice
            && self.preview_img.is_some()
        {
            let accent = match st {
                ScrollStatusNotice::Ready => rgb(0x60A5FA),
                ScrollStatusNotice::AutoStopped => rgb(0x22C55E),
                ScrollStatusNotice::Stalled => rgb(0xFBBF24),
                ScrollStatusNotice::BudgetHit => rgb(0xF87171),
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(6.0))
                    .right(px(6.0))
                    .bottom(px(6.0))
                    .px(px(8.0))
                    .py(px(4.5))
                    .rounded(px(8.0))
                    .bg(rgba(0x0F172AE0))
                    .border_1()
                    .border_color(rgba(0xFFFFFF26))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(6.0))
                            .rounded_full()
                            .bg(accent),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .text_color(rgb(0xF1F5F9))
                            .child(t(locale, st.label_key())),
                    ),
            );
        }

        root
    }
}

/// Unified Liquid Glass horizontal floating toolbar anchored directly below the scrolling capture
/// frame. Reuses the exact same Settings-grade frosted Liquid Glass surface engine and
/// `GlassControlPalette` as the main screenshot dock (ZERO hard vertical dividers, pure-icon
/// circular monochrome Copy button, generous unclipped width budget, measured Direction Dropdown,
/// keyboard navigation, and macOS/Windows top-left-anchored resizing).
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
    status_notice: Option<ScrollStatusNotice>,
    dir_menu_open: bool,
    dir_menu_index: usize,
    expand_upward: bool,
    /// Measured left X coordinate of the direction selector pill inside the toolbar host.
    dir_btn_left_x: Rc<Cell<f32>>,
    /// Outer transparent window rect (includes `SCROLL_TOOLBAR_GLASS_PAD` on all 4 sides).
    anchor_win_rect: Rect,
    display_logical: Rect,
    scale_factor: f32,
    backdrop: Option<Arc<PixelBuffer>>,
    pill_glass: CachedDockGlass,
    dropdown_glass: CachedDockGlass,
}

impl ScrollToolbarView {
    pub fn new(config: ScrollToolbarConfig, cx: &mut Context<Self>) -> Self {
        Self {
            coordinator: config.coordinator,
            locale: config.locale,
            theme_mode: config.theme_mode,
            glass: config.glass,
            focus_handle: cx.focus_handle(),
            scroll_auto: false,
            direction: ScrollDirection::Vertical,
            total_width: config.init_w,
            total_height: config.init_h,
            status_notice: Some(ScrollStatusNotice::Ready),
            dir_menu_open: false,
            dir_menu_index: 0,
            expand_upward: false,
            dir_btn_left_x: Rc::new(Cell::new(SCROLL_TOOLBAR_GLASS_PAD + 104.0)),
            anchor_win_rect: config.win_rect,
            display_logical: config.display_logical,
            scale_factor: config.scale_factor,
            backdrop: config.backdrop,
            pill_glass: CachedDockGlass::default(),
            dropdown_glass: CachedDockGlass::default(),
        }
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pill_glass.release(Some(window), cx);
        self.dropdown_glass.release(Some(window), cx);
        self.backdrop = None;
    }

    pub fn sync_status(
        &mut self,
        total_width: u32,
        total_height: u32,
        direction: ScrollDirection,
        auto_running: bool,
        status_notice: Option<ScrollStatusNotice>,
        cx: &mut Context<Self>,
    ) {
        let changed = self.total_width != total_width
            || self.total_height != total_height
            || self.direction != direction
            || self.scroll_auto != auto_running
            || self.status_notice != status_notice;
        if changed {
            self.total_width = total_width;
            self.total_height = total_height;
            self.direction = direction;
            self.scroll_auto = auto_running;
            self.status_notice = status_notice;
            self.dir_menu_index = match direction {
                ScrollDirection::Vertical => 0,
                ScrollDirection::Horizontal => 1,
            };
            cx.notify();
        }
    }

    fn resolve_surface(
        &mut self,
        use_dropdown: bool,
        dims: (f32, f32, f32),
        os_dark: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> (Option<Arc<RenderImage>>, bool) {
        let (w, h, corner_radius) = dims;
        let theme_mode = self.theme_mode;
        let glass = self.glass;
        let fallback_rgba;
        let (src_rgba, src_w, src_h): (&[u8], u32, u32) = if let Some(b) = self.backdrop.as_ref() {
            (&b.rgba, b.width, b.height)
        } else {
            let dark_hint = match theme_mode {
                ThemeMode::Light => false,
                ThemeMode::Dark => true,
                ThemeMode::System => os_dark,
            };
            fallback_rgba = synthetic_fallback_backdrop(64, 32, dark_hint);
            (&fallback_rgba, 64, 32)
        };
        let ui_rect = Rect::new(SCROLL_TOOLBAR_GLASS_PAD, SCROLL_TOOLBAR_GLASS_PAD, w, h);
        let image_rect = Rect::new(
            0.0,
            0.0,
            w + SCROLL_TOOLBAR_GLASS_PAD * 2.0,
            h + SCROLL_TOOLBAR_GLASS_PAD * 2.0,
        );
        let scale_x = src_w as f32 / image_rect.size.width.max(1.0);
        let scale_y = src_h as f32 / image_rect.size.height.max(1.0);
        let cache = if use_dropdown {
            &mut self.dropdown_glass
        } else {
            &mut self.pill_glass
        };
        resolve_dock_glass_surface(
            cache,
            DockSurfaceRequest {
                src_rgba,
                src_w,
                src_h,
                image_rect,
                scale_x,
                scale_y,
                ui_rect,
                corner_radius,
                shadow_pad: SCROLL_TOOLBAR_GLASS_PAD,
                theme_mode,
                os_dark,
                glass,
                scene_rev: 0,
            },
            Some(window),
            cx,
        )
    }

    fn set_dir_menu_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.dir_menu_open == open {
            return;
        }
        let win_w = self.anchor_win_rect.size.width;
        let win_h = self.anchor_win_rect.size.height;

        if open {
            let (cur_x, cur_y) = raw_window_handle_of(window)
                .and_then(native_window_logical_origin)
                .unwrap_or_else(|| {
                    let wb = window.bounds();
                    (wb.origin.x.as_f32(), wb.origin.y.as_f32())
                });
            let cur_rect = Rect::new(cur_x, cur_y, win_w, win_h);
            self.anchor_win_rect = cur_rect;
            let supports_reposition = is_windows() || is_macos();
            let expand_up = supports_reposition
                && cur_rect.bottom() + SCROLL_DIR_MENU_EXTRA_H
                    > self.display_logical.bottom() - 8.0
                && cur_rect.top() - SCROLL_DIR_MENU_EXTRA_H >= self.display_logical.top() + 4.0;
            self.expand_upward = expand_up;
            self.dir_menu_open = true;
            self.dir_menu_index = match self.direction {
                ScrollDirection::Vertical => 0,
                ScrollDirection::Horizontal => 1,
            };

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
        if is_windows() || is_macos() {
            if let Some(raw) = raw_window_handle_of(window) {
                position_floating_window(raw, rect, self.scale_factor);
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
                cx.stop_propagation();
                if self.dir_menu_open {
                    self.set_dir_menu_open(false, window, cx);
                } else {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, _| c.cancel_scroll_capture());
                }
            }
            "up" | "arrowup" if self.dir_menu_open => {
                cx.stop_propagation();
                self.dir_menu_index = 0;
                cx.notify();
            }
            "down" | "arrowdown" if self.dir_menu_open => {
                cx.stop_propagation();
                self.dir_menu_index = 1;
                cx.notify();
            }
            "enter" | "return" => {
                cx.stop_propagation();
                if self.dir_menu_open {
                    let chosen = if self.dir_menu_index == 0 {
                        ScrollDirection::Vertical
                    } else {
                        ScrollDirection::Horizontal
                    };
                    self.select_direction(chosen, window, cx);
                } else {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, _| c.finish_scroll_capture(ScrollFinishAction::Copy));
                }
            }
            "space" | " " => {
                cx.stop_propagation();
                if self.dir_menu_open {
                    self.set_dir_menu_open(false, window, cx);
                }
                self.scroll_auto = !self.scroll_auto;
                let enabled = self.scroll_auto;
                self.coordinator
                    .update(cx, |c, _| c.set_scroll_auto(enabled));
                cx.notify();
            }
            "r" if !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.platform => {
                cx.stop_propagation();
                if self.dir_menu_open {
                    self.set_dir_menu_open(false, window, cx);
                }
                self.scroll_auto = false;
                self.coordinator.update(cx, |c, _| c.reset_scroll_capture());
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Drop for ScrollToolbarView {
    fn drop(&mut self) {
        self.pill_glass.image = None;
        self.dropdown_glass.image = None;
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
        let (pill_glass, is_dark) =
            self.resolve_surface(false, (pill_w, pill_h, pill_h * 0.5), os_dark, window, cx);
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

        let icon_btn = |id: &'static str,
                        ic: Icon,
                        tint: Hsla,
                        tip_key: TextKey,
                        shortcut: Option<&'static str>| {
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
                    if let Some(sc) = shortcut {
                        simple_tooltip_with_shortcut(lbl, sc, theme, cx)
                    } else {
                        simple_tooltip(lbl, theme, cx)
                    }
                })
                .child(icon(ic, 14.5, tint))
        };

        let status_dot_color: Hsla = if auto_running {
            rgb(0x22C55E).into()
        } else {
            match self.status_notice {
                Some(ScrollStatusNotice::Stalled) => rgb(0xFBBF24).into(),
                Some(ScrollStatusNotice::BudgetHit) => rgb(0xF87171).into(),
                Some(ScrollStatusNotice::AutoStopped) => rgb(0x22C55E).into(),
                _ => pal.slider_fill_bg,
            }
        };
        let status_tip_key = self
            .status_notice
            .map(ScrollStatusNotice::label_key)
            .unwrap_or(TextKey::CaptureScrollHint);

        let dir_x_cell = self.dir_btn_left_x.clone();

        // Left: Drag grip + status dot & tabular dimensions (`W × H`) + Liquid Glass Direction Dropdown pill
        let left_group = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(icon(Icon::GripDots, 13.0, ink_muted))
            .child(
                div()
                    .id("scroll-tb-dims")
                    .flex_shrink_0()
                    .min_w(px(78.0))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .tooltip(move |_w, cx| simple_tooltip(t(locale, status_tip_key), theme, cx))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(6.0))
                            .rounded_full()
                            .bg(status_dot_color),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .font_family("monospace")
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(ink_primary)
                            .child(format!("{} × {}", self.total_width, self.total_height)),
                    ),
            )
            .child(
                div()
                    .id("scroll-tb-dir")
                    .relative()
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
                            .border_color(pal.pill_border)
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
                    // Measure exact left X of the direction pill so dropdown stays flush-aligned at 5-digit dims.
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, _, _| {
                                dir_x_cell.set(bounds.origin.x.as_f32());
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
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
                        theme.danger_solid
                    } else {
                        theme.accent_solid
                    })
                    .hover(|s| s.opacity(0.90))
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
                        simple_tooltip_with_shortcut(lbl, "Space", theme, cx)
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
                    .child(icon(Icon::MouseScroll, 13.5, theme.text_on_accent))
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_on_accent)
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
                    Some("R"),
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
                    None,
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
                    None,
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
                    None,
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
                    None,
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
                    Some("Esc"),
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
                        simple_tooltip_with_shortcut(
                            t(locale, TextKey::CaptureActionCopy),
                            "Enter",
                            theme,
                            cx,
                        )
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
            bar = attach_window_drag(bar);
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

        // Real Liquid Glass floating dropdown list anchored to the measured Direction pill X!
        if menu_open {
            let dd_w = 176.0f32;
            let dd_h = 80.0f32;
            let dd_x = self
                .dir_btn_left_x
                .get()
                .clamp(pad, (pad + pill_w - dd_w).max(pad));
            let (dd_glass, _) = self.resolve_surface(true, (dd_w, dd_h, 14.0), os_dark, window, cx);
            let mut dropdown = div()
                .id("scroll-dir-dropdown")
                .absolute()
                .left(px(dd_x))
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

            let highlighted_idx = self.dir_menu_index;
            for (row_idx, &(opt_dir, ic, label_key, row_id)) in [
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
            ]
            .iter()
            .enumerate()
            {
                let selected = dir == opt_dir;
                let highlighted = highlighted_idx == row_idx;
                let active_bg = pal.active_btn_bg;
                dd_list = dd_list.child(
                    div()
                        .id(row_id)
                        .h(px(33.0))
                        .px(px(10.0))
                        .rounded(px(9.0))
                        .bg(if selected || highlighted {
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

            let popover_spring = spring_for_motion(SPRING_POPOVER_ENTER, prefers_reduced_motion());
            let animated_dd = dropdown.child(dd_list).with_spring(
                SharedString::from("scroll-dir-dd-open"),
                SpringAnimation::new(popover_spring).to(1.0).from(0.0),
                move |el, p| el.opacity((p * 1.6).clamp(0.0, 1.0)),
            );
            host = host.child(animated_dd);
        }

        host
    }
}
