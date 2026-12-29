use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui::{
    AnimationExt, App, Context, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent, MouseButton,
    ObjectFit, Render, RenderImage, SharedString, SpringAnimation, Window, canvas, div, img,
    prelude::*, px, rgb, rgba,
};
use snipark_capture::{
    PixelBuffer, RecordingControl, RecordingPhase, RecordingStopReason, RecordingSummary,
    format_bytes_human, format_duration_mmss,
};
use snipark_domain::{
    GIF_FPS_OPTIONS, GIF_MAX_EDGE_OPTIONS, GlassEngine, GlassSettings, MP4_FPS_OPTIONS, Mp4Quality,
    RecordingFormat, RecordingScale, RecordingSettings, Rect, ResolvedLocale, ThemeMode,
};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    is_macos, is_windows, native_window_logical_origin, position_floating_window,
    prefers_reduced_motion,
};

use crate::capture::controller::CaptureCoordinator;
use crate::capture::overlay_view::EDITOR_GLASS_PAD;
use crate::capture::scroll_hud_view::SCROLL_TOOLBAR_GLASS_PAD;
use crate::shared::config_store::DismissPanel;
use crate::shared::glass_controls::{
    CachedDockGlass, DockSurfaceRequest, GlassControlPalette, resolve_dock_glass_surface,
    synthetic_fallback_backdrop,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{SPRING_POPOVER_ENTER, spring_for_motion};
use crate::shared::theme::{RADIUS_BUBBLE, RADIUS_CARD, RADIUS_CHIP, ThemeTokens};
use crate::shared::ui_kit::{
    BannerTone, SolidButtonTone, attach_window_drag, format_keycap_label, raw_window_handle_of,
    simple_tooltip, simple_tooltip_with_shortcut, solid_button, status_banner, subtle_button,
};

pub const RECORD_TOOLBAR_PILL_H: f32 = 46.0;
const RECORD_MENU_ROW_H: f32 = 30.0;
const RECORD_MENU_PAD_Y: f32 = 5.0;
const RECORD_MENU_GAP: f32 = 2.0;
const RECORD_MENU_ANCHOR_GAP: f32 = 8.0;
const RESULT_CARD_W: f32 = 432.0;
const RESULT_CARD_H: f32 = 248.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordHudMenu {
    Fps,
    Scale,
    QualityOrEdge,
}

impl RecordHudMenu {
    fn slot(self) -> usize {
        match self {
            Self::Fps => 0,
            Self::Scale => 1,
            Self::QualityOrEdge => 2,
        }
    }
}

pub fn compute_record_toolbar_pill_size(
    locale: ResolvedLocale,
    phase: RecordingPhase,
) -> (f32, f32) {
    let w = match phase {
        RecordingPhase::Preparing => match locale {
            ResolvedLocale::ZhCn => 712.0,
            ResolvedLocale::EnUs => 740.0,
        },
        RecordingPhase::Countdown => 260.0,
        RecordingPhase::Recording | RecordingPhase::Paused => 360.0,
        RecordingPhase::Finalizing => 240.0,
        RecordingPhase::Finished | RecordingPhase::Failed => 260.0,
    };
    (w, RECORD_TOOLBAR_PILL_H)
}

pub fn compute_record_result_window_rect(mon_logical: Rect) -> Rect {
    let win_w = RESULT_CARD_W + EDITOR_GLASS_PAD * 2.0;
    let win_h = RESULT_CARD_H + EDITOR_GLASS_PAD * 2.0;
    let win_x = (mon_logical.left() + (mon_logical.size.width - win_w) * 0.5)
        .round()
        .max(mon_logical.left() + 8.0);
    let win_y = (mon_logical.top() + (mon_logical.size.height - win_h) * 0.5)
        .round()
        .max(mon_logical.top() + 8.0);
    Rect::new(win_x, win_y, win_w, win_h)
}

/// Transparent click-through, capture-excluded border frame marking the recording region.
pub struct RecordFrameView {
    control: Arc<RecordingControl>,
}

impl RecordFrameView {
    pub fn new(control: Arc<RecordingControl>) -> Self {
        Self { control }
    }
}

impl Render for RecordFrameView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let color = match self.control.phase() {
            RecordingPhase::Recording => rgb(0xEF4444),
            RecordingPhase::Paused => rgb(0xF59E0B),
            RecordingPhase::Countdown => rgb(0x0EA5E9),
            _ => rgb(0x3B82F6),
        };
        div()
            .size_full()
            .border_2()
            .border_color(color)
            .rounded(px(2.0))
    }
}

pub struct RecordToolbarConfig {
    pub coordinator: Entity<CaptureCoordinator>,
    pub control: Arc<RecordingControl>,
    pub initial_settings: RecordingSettings,
    pub anchor_win_rect: Rect,
    pub display_logical: Rect,
    pub scale_factor: f32,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
    pub backdrop: Option<Arc<PixelBuffer>>,
}

/// PixPin-inspired floating Liquid Glass recording HUD pill matching `ScrollToolbarView`.
pub struct RecordToolbarView {
    coordinator: Entity<CaptureCoordinator>,
    control: Arc<RecordingControl>,
    pub settings: RecordingSettings,
    anchor_win_rect: Rect,
    display_logical: Rect,
    scale_factor: f32,
    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    glass: GlassSettings,
    backdrop: Option<Arc<PixelBuffer>>,
    pill_glass: CachedDockGlass,
    dropdown_glass: CachedDockGlass,
    open_menu: Option<RecordHudMenu>,
    expand_upward: bool,
    menu_btn_left_x: [Rc<Cell<f32>>; 3],
    focus_handle: FocusHandle,
}

impl RecordToolbarView {
    pub fn new(cfg: RecordToolbarConfig, cx: &mut Context<Self>) -> Self {
        Self {
            coordinator: cfg.coordinator,
            control: cfg.control,
            settings: cfg.initial_settings,
            anchor_win_rect: cfg.anchor_win_rect,
            display_logical: cfg.display_logical,
            scale_factor: cfg.scale_factor,
            locale: cfg.locale,
            theme_mode: cfg.theme_mode,
            glass: cfg.glass,
            backdrop: cfg.backdrop,
            pill_glass: CachedDockGlass::default(),
            dropdown_glass: CachedDockGlass::default(),
            open_menu: None,
            expand_upward: false,
            menu_btn_left_x: [
                Rc::new(Cell::new(112.0)),
                Rc::new(Cell::new(192.0)),
                Rc::new(Cell::new(260.0)),
            ],
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn sync_anchor_rect(&mut self, next: Rect) {
        self.anchor_win_rect = next;
        self.open_menu = None;
        self.expand_upward = false;
        self.pill_glass.key = None;
        self.dropdown_glass.key = None;
    }

    pub fn sync_appearance(
        &mut self,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        glass: GlassSettings,
        cx: &mut Context<Self>,
    ) {
        self.locale = locale;
        self.theme_mode = theme_mode;
        self.glass = glass;
        self.pill_glass.key = None;
        self.dropdown_glass.key = None;
        cx.notify();
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pill_glass.release(Some(window), cx);
        self.dropdown_glass.release(Some(window), cx);
        self.backdrop = None;
    }

    fn resolve_surface(
        &mut self,
        is_dropdown: bool,
        (w, h, radius): (f32, f32, f32),
        os_dark: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> (Option<Arc<RenderImage>>, bool) {
        let fallback_rgba;
        let (src_rgba, src_w, src_h): (&[u8], u32, u32) = if let Some(b) = self.backdrop.as_deref()
        {
            (&b.rgba, b.width, b.height)
        } else {
            let dark_hint = match self.theme_mode {
                ThemeMode::Light => false,
                ThemeMode::Dark => true,
                ThemeMode::System => os_dark,
            };
            fallback_rgba = synthetic_fallback_backdrop(64, 64, dark_hint);
            (&fallback_rgba, 64, 64)
        };
        let win_w = w + SCROLL_TOOLBAR_GLASS_PAD * 2.0;
        let win_h = h + SCROLL_TOOLBAR_GLASS_PAD * 2.0;
        let cache = if is_dropdown {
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
                image_rect: Rect::new(0.0, 0.0, win_w, win_h),
                scale_x: src_w as f32 / win_w.max(1.0),
                scale_y: src_h as f32 / win_h.max(1.0),
                ui_rect: Rect::new(SCROLL_TOOLBAR_GLASS_PAD, SCROLL_TOOLBAR_GLASS_PAD, w, h),
                corner_radius: radius,
                shadow_pad: SCROLL_TOOLBAR_GLASS_PAD,
                theme_mode: self.theme_mode,
                os_dark,
                glass: self.glass.clamped(),
                scene_rev: 0,
            },
            Some(window),
            cx,
        )
    }

    fn menu_item_count(&self, menu: RecordHudMenu) -> usize {
        match (menu, self.settings.format) {
            (RecordHudMenu::Fps, RecordingFormat::Mp4) => MP4_FPS_OPTIONS.len(),
            (RecordHudMenu::Fps, RecordingFormat::Gif) => GIF_FPS_OPTIONS.len(),
            (RecordHudMenu::Scale, _) => 3,
            (RecordHudMenu::QualityOrEdge, RecordingFormat::Mp4) => 3,
            (RecordHudMenu::QualityOrEdge, RecordingFormat::Gif) => GIF_MAX_EDGE_OPTIONS.len(),
        }
    }

    fn menu_box_size(&self, menu: RecordHudMenu) -> (f32, f32) {
        let count = self.menu_item_count(menu).max(1) as f32;
        let h =
            RECORD_MENU_PAD_Y * 2.0 + count * RECORD_MENU_ROW_H + (count - 1.0) * RECORD_MENU_GAP;
        let w = match menu {
            RecordHudMenu::Fps => 116.0,
            RecordHudMenu::Scale => 118.0,
            RecordHudMenu::QualityOrEdge => 136.0,
        };
        (w, h)
    }

    fn set_open_menu(
        &mut self,
        next: Option<RecordHudMenu>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_menu == next {
            return;
        }
        let win_w = self.anchor_win_rect.size.width;
        let win_h = self.anchor_win_rect.size.height;

        if let Some(menu) = next {
            let (cur_x, cur_y) = raw_window_handle_of(window)
                .and_then(native_window_logical_origin)
                .unwrap_or_else(|| {
                    let wb = window.bounds();
                    (wb.origin.x.as_f32(), wb.origin.y.as_f32())
                });
            let cur_rect = if self.open_menu.is_none() {
                let r = Rect::new(cur_x, cur_y, win_w, win_h);
                self.anchor_win_rect = r;
                r
            } else {
                self.anchor_win_rect
            };
            let (_, dd_h) = self.menu_box_size(menu);
            let extra_h = dd_h + RECORD_MENU_ANCHOR_GAP + 6.0;
            let supports_reposition = is_windows() || is_macos();
            let expand_up = supports_reposition
                && cur_rect.bottom() + extra_h > self.display_logical.bottom() - 8.0
                && cur_rect.top() - extra_h >= self.display_logical.top() + 4.0;
            self.expand_upward = expand_up;
            self.open_menu = Some(menu);
            self.dropdown_glass.key = None;

            let expanded = if expand_up {
                Rect::new(
                    cur_rect.origin.x,
                    cur_rect.origin.y - extra_h,
                    win_w,
                    win_h + extra_h,
                )
            } else {
                Rect::new(cur_rect.origin.x, cur_rect.origin.y, win_w, win_h + extra_h)
            };
            self.apply_window_rect(window, expanded, cx);
        } else {
            self.open_menu = None;
            self.expand_upward = false;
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

    fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_menu.is_some() {
            self.set_open_menu(None, window, cx);
            return;
        }
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| c.cancel_recording(cx));
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let phase = self.control.phase();
        match ev.keystroke.key.to_ascii_lowercase().as_str() {
            "escape" => {
                cx.stop_propagation();
                if self.open_menu.is_some() {
                    self.set_open_menu(None, window, cx);
                } else {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.cancel_recording(cx));
                }
            }
            "enter" | "return" => {
                cx.stop_propagation();
                if self.open_menu.is_some() {
                    self.set_open_menu(None, window, cx);
                    return;
                }
                let coord = self.coordinator.clone();
                if phase == RecordingPhase::Preparing {
                    let s = self.settings.clone();
                    coord.update(cx, |c, cx| c.begin_active_recording(s, cx));
                } else if matches!(phase, RecordingPhase::Recording | RecordingPhase::Paused) {
                    coord.update(cx, |c, _| c.stop_recording());
                }
            }
            "space" | " "
                if matches!(phase, RecordingPhase::Recording | RecordingPhase::Paused) =>
            {
                cx.stop_propagation();
                self.control.toggle_pause();
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Focusable for RecordToolbarView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for RecordToolbarView {
    fn drop(&mut self) {
        self.pill_glass.image = None;
        self.dropdown_glass.image = None;
        self.backdrop = None;
    }
}

impl Render for RecordToolbarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let phase = self.control.phase();
        let pad = SCROLL_TOOLBAR_GLASS_PAD;
        let menu_open = self.open_menu;
        let expand_up = self.expand_upward;
        let pill_w = (self.anchor_win_rect.size.width - pad * 2.0).max(200.0);
        let pill_h = (self.anchor_win_rect.size.height - pad * 2.0).max(RECORD_TOOLBAR_PILL_H);
        let os_dark = ThemeTokens::is_dark_mode(ThemeMode::System, window.appearance());
        let glass = self.glass.clamped();
        let (glass_img, dock_dark) =
            self.resolve_surface(false, (pill_w, pill_h, pill_h * 0.5), os_dark, window, cx);
        let theme = if dock_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let is_glass = glass.engine != GlassEngine::Solid;
        let pal = GlassControlPalette::resolve(dock_dark, is_glass);
        let locale = self.locale;
        let hover_bg = pal.hover_bg;
        let cancel_tint: Hsla = if dock_dark {
            rgb(0xFCA5A5).into()
        } else {
            rgb(0xDC2626).into()
        };
        let rec_red: Hsla = rgb(0xEF4444).into();

        let mut pill = div()
            .id("rec-toolbar-pill")
            .absolute()
            .left(px(pad))
            .w(px(pill_w))
            .h(px(pill_h))
            .rounded_full()
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        pill = if menu_open.is_some() && expand_up {
            pill.bottom(px(pad))
        } else {
            pill.top(px(pad))
        };
        if menu_open.is_none() {
            pill = attach_window_drag(pill);
        }

        if let Some(img_arc) = glass_img {
            pill = pill.child(
                div()
                    .absolute()
                    .left(px(-pad))
                    .top(px(-pad))
                    .w(px(pill_w + pad * 2.0))
                    .h(px(pill_h + pad * 2.0))
                    .child(img(img_arc).size_full().object_fit(ObjectFit::Fill)),
            );
        } else {
            pill = pill
                .bg(theme.solid_card_bg)
                .border_1()
                .border_color(theme.border)
                .shadow(theme.popover_shadow());
        }

        let is_gif = self.settings.format == RecordingFormat::Gif;

        match phase {
            RecordingPhase::Preparing => {
                let btn_x_cells = self.menu_btn_left_x.clone();
                let dropdown_btn =
                    |id: &'static str, label: String, menu: RecordHudMenu, open: bool| {
                        let x_cell = btn_x_cells[menu.slot()].clone();
                        div()
                            .id(id)
                            .relative()
                            .h(px(26.0))
                            .px(px(8.0))
                            .rounded_full()
                            .bg(if open {
                                pal.active_btn_bg
                            } else {
                                pal.track_bg
                            })
                            .when(open, |el| el.border_1().border_color(pal.pill_border))
                            .hover(move |st| st.bg(hover_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(4.0))
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |v, _, window, cx| {
                                let next = if v.open_menu == Some(menu) {
                                    None
                                } else {
                                    Some(menu)
                                };
                                v.set_open_menu(next, window, cx);
                            }))
                            .child(
                                canvas(
                                    |_, _, _| (),
                                    move |bounds, _, _, _| {
                                        x_cell.set(bounds.origin.x.as_f32());
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .child(div().whitespace_nowrap().child(label))
                            .child(icon(
                                if open {
                                    Icon::ChevronUp
                                } else {
                                    Icon::ChevronDown
                                },
                                10.0,
                                pal.ink_muted,
                            ))
                    };

                let icon_toggle =
                    |id: &'static str, ic: Icon, on: bool, enabled: bool, tip: TextKey| {
                        div()
                            .id(id)
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded_full()
                            .bg(if on && enabled {
                                theme.accent.opacity(0.18)
                            } else {
                                gpui::transparent_black()
                            })
                            .opacity(if enabled { 1.0 } else { 0.36 })
                            .when(enabled, |el| {
                                el.cursor_pointer()
                                    .hover(move |st| st.bg(hover_bg))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(move |_w, cx| simple_tooltip(t(locale, tip), theme, cx))
                            .child(icon(
                                ic,
                                14.0,
                                if on && enabled {
                                    theme.accent
                                } else {
                                    pal.ink_primary
                                },
                            ))
                    };

                let scale_label = match self.settings.active_scale() {
                    RecordingScale::Half => t(locale, TextKey::RecordScaleHalf),
                    RecordingScale::Logical => t(locale, TextKey::RecordScaleLogical),
                    RecordingScale::Native => t(locale, TextKey::RecordScaleNative),
                };
                let fps_label = t_args(
                    locale,
                    TextKey::RecordFpsChip,
                    &[("fps", &self.settings.active_fps().to_string())],
                );
                let q_or_edge = match self.settings.format {
                    RecordingFormat::Mp4 => match self.settings.mp4_quality {
                        Mp4Quality::Low => t(locale, TextKey::RecordQualityLow).to_string(),
                        Mp4Quality::Standard => {
                            t(locale, TextKey::RecordQualityStandard).to_string()
                        }
                        Mp4Quality::High => t(locale, TextKey::RecordQualityHigh).to_string(),
                    },
                    RecordingFormat::Gif => {
                        if self.settings.gif_max_edge == 0 {
                            t(locale, TextKey::RecordDurationUnlimited).to_string()
                        } else {
                            t_args(
                                locale,
                                TextKey::RecordMaxEdgeChip,
                                &[("px", &self.settings.gif_max_edge.to_string())],
                            )
                        }
                    }
                };

                let format_seg = div()
                    .relative()
                    .flex_shrink_0()
                    .h(px(28.0))
                    .p(px(2.0))
                    .rounded_full()
                    .bg(pal.track_bg)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("rec-fmt-mp4")
                            .h(px(24.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(if !is_gif {
                                pal.active_btn_bg
                            } else {
                                gpui::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.settings.format = RecordingFormat::Mp4;
                                if v.open_menu.is_some() {
                                    v.set_open_menu(None, window, cx);
                                } else {
                                    cx.notify();
                                }
                            }))
                            .child(t(locale, TextKey::RecordFormatMp4)),
                    )
                    .child(
                        div()
                            .id("rec-fmt-gif")
                            .h(px(24.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(if is_gif {
                                pal.active_btn_bg
                            } else {
                                gpui::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.settings.format = RecordingFormat::Gif;
                                if v.open_menu.is_some() {
                                    v.set_open_menu(None, window, cx);
                                } else {
                                    cx.notify();
                                }
                            }))
                            .child(t(locale, TextKey::RecordFormatGif)),
                    );

                let left = div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(format_seg)
                    .child(dropdown_btn(
                        "rec-fps",
                        fps_label,
                        RecordHudMenu::Fps,
                        menu_open == Some(RecordHudMenu::Fps),
                    ))
                    .child(dropdown_btn(
                        "rec-scale",
                        scale_label.to_string(),
                        RecordHudMenu::Scale,
                        menu_open == Some(RecordHudMenu::Scale),
                    ))
                    .child(dropdown_btn(
                        "rec-quality",
                        q_or_edge,
                        RecordHudMenu::QualityOrEdge,
                        menu_open == Some(RecordHudMenu::QualityOrEdge),
                    ));

                let mic_tip = if is_gif {
                    TextKey::RecordAudioGifDisabled
                } else {
                    TextKey::RecordToggleMic
                };
                let sys_tip = if is_gif {
                    TextKey::RecordAudioGifDisabled
                } else {
                    TextKey::RecordToggleSystemAudio
                };

                let toggles = div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        icon_toggle(
                            "rec-toggle-cursor",
                            Icon::MousePointer,
                            self.settings.record_cursor,
                            true,
                            TextKey::RecordToggleCursor,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.settings.record_cursor = !v.settings.record_cursor;
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_toggle(
                            "rec-toggle-ripple",
                            Icon::MousePointerClick,
                            self.settings.click_highlight,
                            true,
                            TextKey::RecordToggleClickHighlight,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.settings.click_highlight = !v.settings.click_highlight;
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_toggle(
                            "rec-toggle-countdown",
                            Icon::Clock,
                            self.settings.countdown_3s,
                            true,
                            TextKey::RecordToggleCountdown,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.settings.countdown_3s = !v.settings.countdown_3s;
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_toggle(
                            "rec-toggle-mic",
                            if self.settings.record_mic && !is_gif {
                                Icon::Mic
                            } else {
                                Icon::MicOff
                            },
                            self.settings.record_mic,
                            !is_gif,
                            mic_tip,
                        )
                        .when(!is_gif, |el| {
                            el.on_click(cx.listener(|v, _, _, cx| {
                                v.settings.record_mic = !v.settings.record_mic;
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        icon_toggle(
                            "rec-toggle-sys-audio",
                            if self.settings.record_system_audio && !is_gif {
                                Icon::Volume2
                            } else {
                                Icon::VolumeX
                            },
                            self.settings.record_system_audio,
                            !is_gif,
                            sys_tip,
                        )
                        .when(!is_gif, |el| {
                            el.on_click(cx.listener(|v, _, _, cx| {
                                v.settings.record_system_audio = !v.settings.record_system_audio;
                                cx.notify();
                            }))
                        }),
                    );

                let actions = div()
                    .relative()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("rec-start")
                            .h(px(30.0))
                            .px(px(12.0))
                            .rounded_full()
                            .bg(rec_red)
                            .hover(|st| st.opacity(0.9))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0xFFFFFF))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, _, cx| {
                                let s = v.settings.clone();
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| c.begin_active_recording(s, cx));
                            }))
                            .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(rgb(0xFFFFFF)))
                            .child(t(locale, TextKey::RecordStart)),
                    )
                    .child(
                        div()
                            .id("rec-cancel-prep")
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded_full()
                            .hover(move |st| st.bg(hover_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, _, cx| {
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| c.cancel_recording(cx));
                            }))
                            .tooltip(move |_w, cx| {
                                simple_tooltip_with_shortcut(
                                    t(locale, TextKey::RecordCancel),
                                    format_keycap_label("Esc"),
                                    theme,
                                    cx,
                                )
                            })
                            .child(icon(Icon::Close, 14.0, cancel_tint)),
                    );

                pill = pill.child(left).child(toggles).child(actions);
            }
            RecordingPhase::Countdown => {
                let rem = self
                    .control
                    .countdown_remaining
                    .load(Ordering::Acquire)
                    .max(1);
                pill = pill
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .rounded_full()
                                    .bg(theme.accent)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(0xFFFFFF))
                                    .child(rem.to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(pal.ink_primary)
                                    .child(t_args(
                                        locale,
                                        TextKey::RecordCountdownHint,
                                        &[("n", &rem.to_string())],
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("rec-cancel-cd")
                            .relative()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded_full()
                            .hover(move |st| st.bg(hover_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, _, cx| {
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| c.cancel_recording(cx));
                            }))
                            .child(icon(Icon::Close, 14.0, cancel_tint)),
                    );
            }
            RecordingPhase::Recording | RecordingPhase::Paused => {
                let paused = phase == RecordingPhase::Paused;
                let elapsed = format_duration_mmss(self.control.elapsed_ms.load(Ordering::Acquire));
                let bytes = self.control.bytes_written.load(Ordering::Acquire);
                let dot_color = if paused { rgb(0xF59E0B) } else { rgb(0xEF4444) };
                let mic_enabled = !is_gif && self.settings.record_mic;
                let mic_muted = self.control.mic_muted.load(Ordering::Acquire);

                let status_grp = div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().w(px(9.0)).h(px(9.0)).rounded_full().bg(dot_color))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(elapsed),
                    )
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(pal.track_bg)
                            .text_size(px(10.5))
                            .text_color(pal.ink_muted)
                            .child(format!(
                                "{} · {}",
                                self.settings.format.label(),
                                format_bytes_human(bytes)
                            )),
                    );

                let ctrl_grp = div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("rec-pause-resume")
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded_full()
                            .hover(move |st| st.bg(hover_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.control.toggle_pause();
                                cx.notify();
                            }))
                            .tooltip(move |_w, cx| {
                                simple_tooltip(
                                    t(
                                        locale,
                                        if paused {
                                            TextKey::RecordResume
                                        } else {
                                            TextKey::RecordPause
                                        },
                                    ),
                                    theme,
                                    cx,
                                )
                            })
                            .child(icon(
                                if paused { Icon::Play } else { Icon::Pause },
                                14.0,
                                pal.ink_primary,
                            )),
                    )
                    .when(mic_enabled, |el| {
                        el.child(
                            div()
                                .id("rec-live-mute")
                                .w(px(28.0))
                                .h(px(28.0))
                                .rounded_full()
                                .hover(move |st| st.bg(hover_bg))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|v, _, _, cx| {
                                    let prev = v.control.mic_muted.load(Ordering::Acquire);
                                    v.control.mic_muted.store(!prev, Ordering::Release);
                                    cx.notify();
                                }))
                                .tooltip(move |_w, cx| {
                                    simple_tooltip(
                                        t(
                                            locale,
                                            if mic_muted {
                                                TextKey::RecordToggleMicUnmute
                                            } else {
                                                TextKey::RecordToggleMicMute
                                            },
                                        ),
                                        theme,
                                        cx,
                                    )
                                })
                                .child(icon(
                                    if mic_muted { Icon::MicOff } else { Icon::Mic },
                                    14.0,
                                    if mic_muted {
                                        cancel_tint
                                    } else {
                                        pal.ink_primary
                                    },
                                )),
                        )
                    })
                    .child(
                        div()
                            .id("rec-stop")
                            .h(px(30.0))
                            .px(px(11.0))
                            .rounded_full()
                            .bg(rec_red)
                            .hover(|st| st.opacity(0.9))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0xFFFFFF))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, _, cx| {
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, _| c.stop_recording());
                            }))
                            .child(icon(Icon::StopSquare, 11.0, rgb(0xFFFFFF).into()))
                            .child(t(locale, TextKey::RecordStop)),
                    )
                    .child(
                        div()
                            .id("rec-cancel-live")
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded_full()
                            .hover(move |st| st.bg(hover_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|v, _, _, cx| {
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| c.cancel_recording(cx));
                            }))
                            .child(icon(Icon::Close, 14.0, cancel_tint)),
                    );

                pill = pill.child(status_grp).child(ctrl_grp);
            }
            RecordingPhase::Finalizing | RecordingPhase::Finished | RecordingPhase::Failed => {
                pill = pill.child(
                    div()
                        .relative()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(pal.ink_primary)
                        .child(icon(Icon::Video, 14.0, theme.accent))
                        .child(t(locale, TextKey::RecordFinalizing)),
                );
            }
        }

        let mut host = div()
            .id("rec-toolbar-host")
            .relative()
            .size_full()
            .bg(gpui::transparent_black())
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .on_key_down(cx.listener(Self::handle_key_down));

        if menu_open.is_some() {
            host = host.on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, window, cx| {
                    v.set_open_menu(None, window, cx);
                }),
            );
        }

        host = host.child(pill);

        if let Some(active_menu) = menu_open {
            let (dd_w, dd_h) = self.menu_box_size(active_menu);
            let dd_x = self.menu_btn_left_x[active_menu.slot()]
                .get()
                .clamp(pad, (pad + pill_w - dd_w).max(pad));
            let (dd_glass, _) = self.resolve_surface(true, (dd_w, dd_h, 14.0), os_dark, window, cx);
            let mut dropdown = div()
                .id("rec-hud-dropdown")
                .absolute()
                .left(px(dd_x))
                .w(px(dd_w))
                .h(px(dd_h))
                .rounded(px(14.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

            let dd_y_anchor = pad + pill_h + RECORD_MENU_ANCHOR_GAP;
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

            let active_bg = pal.active_btn_bg;
            let ink_primary = pal.ink_primary;
            let check_tint = pal.slider_fill_bg;
            let mut rows: Vec<gpui::AnyElement> = Vec::new();
            let make_item =
                |id: String,
                 label: String,
                 selected: bool,
                 on_pick: Box<dyn Fn(&mut RecordToolbarView) + 'static>| {
                    div()
                        .id(SharedString::from(id))
                        .h(px(RECORD_MENU_ROW_H))
                        .px(px(10.0))
                        .rounded(px(8.0))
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
                            on_pick(v);
                            v.set_open_menu(None, window, cx);
                        }))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_size(px(11.5))
                                .font_weight(if selected {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .text_color(ink_primary)
                                .child(label),
                        )
                        .when(selected, |el| el.child(icon(Icon::Check, 12.0, check_tint)))
                        .into_any_element()
                };

            match (active_menu, self.settings.format) {
                (RecordHudMenu::Fps, RecordingFormat::Mp4) => {
                    for fps in MP4_FPS_OPTIONS {
                        let lbl =
                            t_args(locale, TextKey::RecordFpsChip, &[("fps", &fps.to_string())]);
                        rows.push(make_item(
                            format!("rec-dd-mp4-fps-{fps}"),
                            lbl,
                            self.settings.mp4_fps == fps,
                            Box::new(move |v| v.settings.mp4_fps = fps),
                        ));
                    }
                }
                (RecordHudMenu::Fps, RecordingFormat::Gif) => {
                    for fps in GIF_FPS_OPTIONS {
                        let lbl =
                            t_args(locale, TextKey::RecordFpsChip, &[("fps", &fps.to_string())]);
                        rows.push(make_item(
                            format!("rec-dd-gif-fps-{fps}"),
                            lbl,
                            self.settings.gif_fps == fps,
                            Box::new(move |v| v.settings.gif_fps = fps),
                        ));
                    }
                }
                (RecordHudMenu::Scale, fmt) => {
                    for (sc, key) in [
                        (RecordingScale::Half, TextKey::RecordScaleHalf),
                        (RecordingScale::Logical, TextKey::RecordScaleLogical),
                        (RecordingScale::Native, TextKey::RecordScaleNative),
                    ] {
                        rows.push(make_item(
                            format!("rec-dd-scale-{sc:?}"),
                            t(locale, key).to_string(),
                            self.settings.active_scale() == sc,
                            Box::new(move |v| match fmt {
                                RecordingFormat::Mp4 => v.settings.mp4_scale = sc,
                                RecordingFormat::Gif => v.settings.gif_scale = sc,
                            }),
                        ));
                    }
                }
                (RecordHudMenu::QualityOrEdge, RecordingFormat::Mp4) => {
                    for (q, key) in [
                        (Mp4Quality::Low, TextKey::RecordQualityLow),
                        (Mp4Quality::Standard, TextKey::RecordQualityStandard),
                        (Mp4Quality::High, TextKey::RecordQualityHigh),
                    ] {
                        rows.push(make_item(
                            format!("rec-dd-mp4-q-{q:?}"),
                            t(locale, key).to_string(),
                            self.settings.mp4_quality == q,
                            Box::new(move |v| v.settings.mp4_quality = q),
                        ));
                    }
                }
                (RecordHudMenu::QualityOrEdge, RecordingFormat::Gif) => {
                    for edge in GIF_MAX_EDGE_OPTIONS {
                        let lbl = if edge == 0 {
                            t(locale, TextKey::RecordDurationUnlimited).to_string()
                        } else {
                            t_args(
                                locale,
                                TextKey::RecordMaxEdgeChip,
                                &[("px", &edge.to_string())],
                            )
                        };
                        rows.push(make_item(
                            format!("rec-dd-gif-edge-{edge}"),
                            lbl,
                            self.settings.gif_max_edge == edge,
                            Box::new(move |v| v.settings.gif_max_edge = edge),
                        ));
                    }
                }
            }

            let dd_list = div()
                .relative()
                .size_full()
                .p(px(RECORD_MENU_PAD_Y))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(RECORD_MENU_GAP))
                .children(rows);

            let popover_spring = spring_for_motion(SPRING_POPOVER_ENTER, prefers_reduced_motion());
            let animated_dd = dropdown.child(dd_list).with_spring(
                SharedString::from(format!("rec-hud-dd-open-{active_menu:?}")),
                SpringAnimation::new(popover_spring).to(1.0).from(0.0),
                move |el, p| el.opacity((p * 1.6).clamp(0.0, 1.0)),
            );
            host = host.child(animated_dd);
        }

        host
    }
}

pub enum RecordResultPayload {
    Success {
        summary: RecordingSummary,
        clipboard_ref_copied: bool,
    },
    Error {
        message: String,
    },
}

pub struct RecordResultWindowConfig {
    pub coordinator: Entity<CaptureCoordinator>,
    pub payload: RecordResultPayload,
    pub backdrop: Option<Arc<PixelBuffer>>,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
}

/// Compact Liquid Glass confirmation/error popup displayed after a GIF/MP4 recording session.
/// Strictly reuses `ocr_window.rs` / `editor_only` studio glass geometry and palette.
pub struct RecordResultWindowView {
    coordinator: Entity<CaptureCoordinator>,
    payload: RecordResultPayload,
    backdrop: Option<Arc<PixelBuffer>>,
    shell_glass: CachedDockGlass,
    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    glass: GlassSettings,
    focus_handle: FocusHandle,
}

impl RecordResultWindowView {
    pub fn new(cfg: RecordResultWindowConfig, cx: &mut Context<Self>) -> Self {
        Self {
            coordinator: cfg.coordinator,
            payload: cfg.payload,
            backdrop: cfg.backdrop,
            shell_glass: CachedDockGlass::default(),
            locale: cfg.locale,
            theme_mode: cfg.theme_mode,
            glass: cfg.glass,
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn sync_appearance(
        &mut self,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        glass: GlassSettings,
        cx: &mut Context<Self>,
    ) {
        self.locale = locale;
        self.theme_mode = theme_mode;
        self.glass = glass;
        self.shell_glass.key = None;
        cx.notify();
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shell_glass.release(Some(window), cx);
        self.backdrop = None;
    }

    fn resolve_glass(
        &mut self,
        card_w: f32,
        card_h: f32,
        os_dark: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> (Option<Arc<RenderImage>>, bool) {
        let fallback_rgba;
        let (src_rgba, src_w, src_h): (&[u8], u32, u32) = if let Some(b) = self.backdrop.as_deref()
        {
            (&b.rgba, b.width, b.height)
        } else {
            let dark_hint = match self.theme_mode {
                ThemeMode::Light => false,
                ThemeMode::Dark => true,
                ThemeMode::System => os_dark,
            };
            fallback_rgba = synthetic_fallback_backdrop(64, 64, dark_hint);
            (&fallback_rgba, 64, 64)
        };
        let win_w = card_w + EDITOR_GLASS_PAD * 2.0;
        let win_h = card_h + EDITOR_GLASS_PAD * 2.0;
        resolve_dock_glass_surface(
            &mut self.shell_glass,
            DockSurfaceRequest {
                src_rgba,
                src_w,
                src_h,
                image_rect: Rect::new(0.0, 0.0, win_w, win_h),
                scale_x: src_w as f32 / win_w.max(1.0),
                scale_y: src_h as f32 / win_h.max(1.0),
                ui_rect: Rect::new(EDITOR_GLASS_PAD, EDITOR_GLASS_PAD, card_w, card_h),
                corner_radius: RADIUS_BUBBLE,
                shadow_pad: EDITOR_GLASS_PAD,
                theme_mode: self.theme_mode,
                os_dark,
                glass: self.glass.clamped(),
                scene_rev: 0,
            },
            Some(window),
            cx,
        )
    }

    fn close_self(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| c.close_record_result_window(cx));
    }

    fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_self(window, cx);
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key.eq_ignore_ascii_case("escape") {
            cx.stop_propagation();
            self.close_self(window, cx);
        }
    }
}

impl Focusable for RecordResultWindowView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for RecordResultWindowView {
    fn drop(&mut self) {
        self.shell_glass.image = None;
        self.backdrop = None;
    }
}

impl Render for RecordResultWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vp = window.viewport_size();
        let win_w = f32::from(vp.width).max(RESULT_CARD_W + EDITOR_GLASS_PAD * 2.0);
        let win_h = f32::from(vp.height).max(RESULT_CARD_H + EDITOR_GLASS_PAD * 2.0);
        let card_w = (win_w - EDITOR_GLASS_PAD * 2.0).max(300.0);
        let card_h = (win_h - EDITOR_GLASS_PAD * 2.0).max(200.0);
        let os_dark = ThemeTokens::is_dark_mode(ThemeMode::System, window.appearance());
        let glass = self.glass.clamped();
        let (shell_glass, shell_dark) = self.resolve_glass(card_w, card_h, os_dark, window, cx);
        let theme = if shell_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let is_glass = glass.engine != GlassEngine::Solid;
        let pal = GlassControlPalette::resolve(shell_dark, is_glass);
        let locale = self.locale;
        let hover_bg = pal.hover_bg;
        let close_tint: Hsla = if shell_dark {
            rgb(0xFCA5A5).into()
        } else {
            rgb(0xDC2626).into()
        };
        let frame_border = if shell_dark {
            rgba(0xFFFFFF2E)
        } else {
            rgba(0x0F172A1E)
        };
        let esc_label = format_keycap_label("Esc");

        let mut shell = div()
            .absolute()
            .left(px(EDITOR_GLASS_PAD))
            .top(px(EDITOR_GLASS_PAD))
            .w(px(card_w))
            .h(px(card_h))
            .rounded(px(RADIUS_BUBBLE))
            .overflow_hidden()
            .flex()
            .flex_col();

        if let Some(glass_img) = shell_glass {
            shell = shell.child(
                div()
                    .absolute()
                    .left(px(-EDITOR_GLASS_PAD))
                    .top(px(-EDITOR_GLASS_PAD))
                    .w(px(card_w + EDITOR_GLASS_PAD * 2.0))
                    .h(px(card_h + EDITOR_GLASS_PAD * 2.0))
                    .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
            );
        } else {
            shell = shell
                .bg(theme.solid_card_bg)
                .border_1()
                .border_color(theme.border)
                .shadow(theme.popover_shadow());
        }

        let (header_icon, header_tint, header_title, badge_label) = match &self.payload {
            RecordResultPayload::Success { summary, .. } => (
                Icon::Check,
                theme.success,
                t(locale, TextKey::RecordResultTitle),
                Some(summary.format.label()),
            ),
            RecordResultPayload::Error { .. } => (
                Icon::AlertTriangle,
                theme.danger,
                t(locale, TextKey::RecordResultErrorTitle),
                None,
            ),
        };

        let header = attach_window_drag(
            div()
                .id("rec-res-header")
                .relative()
                .flex_shrink_0()
                .w_full()
                .h(px(38.0))
                .px(px(14.0))
                .flex()
                .items_center()
                .justify_between(),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(icon(header_icon, 14.5, header_tint))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.ink_primary)
                        .child(header_title),
                )
                .when_some(badge_label, |el, lbl| {
                    el.child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(RADIUS_CHIP))
                            .bg(pal.track_bg)
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(pal.ink_primary)
                            .child(lbl),
                    )
                }),
        )
        .child(
            div()
                .id("rec-res-close-x")
                .w(px(26.0))
                .h(px(26.0))
                .rounded_full()
                .hover(move |st| st.bg(hover_bg))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|v, _, window, cx| v.close_self(window, cx)))
                .tooltip(move |_w, cx| {
                    simple_tooltip_with_shortcut(
                        t(locale, TextKey::RecordResultClose),
                        esc_label.clone(),
                        theme,
                        cx,
                    )
                })
                .child(icon(Icon::Close, 13.5, close_tint)),
        );

        let mut body = div()
            .relative()
            .flex_1()
            .px(px(14.0))
            .pb(px(14.0))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.0));

        match &self.payload {
            RecordResultPayload::Success {
                summary,
                clipboard_ref_copied,
            } => {
                let truncated_key = match summary.stop_reason {
                    RecordingStopReason::MaxDuration => {
                        Some(TextKey::RecordResultTruncatedDuration)
                    }
                    RecordingStopReason::MaxFileSize => Some(TextKey::RecordResultTruncatedSize),
                    RecordingStopReason::LowDiskSpace => Some(TextKey::RecordResultTruncatedDisk),
                    _ => None,
                };

                let meta_line = {
                    let mut parts = vec![
                        format!("{} × {}", summary.width, summary.height),
                        format_duration_mmss(summary.duration_ms),
                        format_bytes_human(summary.bytes),
                    ];
                    if summary.dropped_frames > 0 {
                        parts.push(t_args(
                            locale,
                            TextKey::RecordResultMetaDropped,
                            &[("count", &summary.dropped_frames.to_string())],
                        ));
                    }
                    parts.join("  ·  ")
                };
                let path_display = summary.output_path.display().to_string();
                let path_open = summary.output_path.clone();
                let path_reveal = summary.output_path.clone();
                let path_copy = summary.output_path.clone();
                let path_tip = SharedString::from(path_display.clone());

                let mut info_card = div()
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(RADIUS_CARD))
                    .bg(pal.track_bg)
                    .border_1()
                    .border_color(frame_border)
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(pal.ink_primary)
                            .child(meta_line),
                    )
                    .child(
                        div()
                            .id("rec-res-path")
                            .text_size(px(11.0))
                            .text_color(pal.ink_muted)
                            .truncate()
                            .tooltip(move |_w, cx| simple_tooltip(path_tip.clone(), theme, cx))
                            .child(path_display),
                    );

                if *clipboard_ref_copied {
                    info_card = info_card.child(
                        div()
                            .pt(px(2.0))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.success)
                            .child(icon(Icon::Clipboard, 12.0, theme.success))
                            .child(t(locale, TextKey::RecordResultCopiedRef)),
                    );
                }

                if let Some(tk) = truncated_key {
                    info_card = info_card.child(status_banner(
                        BannerTone::Info,
                        t(locale, tk),
                        theme,
                        None,
                    ));
                }

                let coord_copy = self.coordinator.clone();
                let footer = div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(solid_button(
                                "rec-res-open",
                                t(locale, TextKey::RecordResultOpenFile),
                                SolidButtonTone::Primary,
                                true,
                                Some(Icon::ExternalLink),
                                theme,
                                move |_, _| {
                                    let _ = snipark_platform::open_path_in_os(&path_open);
                                },
                            ))
                            .child(subtle_button(
                                "rec-res-folder",
                                t(locale, TextKey::RecordResultShowFolder),
                                true,
                                Some(Icon::FolderOpen),
                                Some(frame_border.into()),
                                theme,
                                move |_, _| {
                                    let _ = snipark_platform::reveal_in_file_manager(&path_reveal);
                                },
                            )),
                    )
                    .child(subtle_button(
                        "rec-res-copy-ref",
                        t(locale, TextKey::RecordResultCopyRef),
                        true,
                        Some(Icon::Copy),
                        Some(frame_border.into()),
                        theme,
                        move |_, cx| {
                            let p = path_copy.clone();
                            coord_copy.update(cx, |c, cx| c.copy_recording_file_ref(&p, cx));
                        },
                    ));

                body = body.child(info_card).child(footer);
            }
            RecordResultPayload::Error { message } => {
                let err_copy = message.clone();
                let err_card = div()
                    .w_full()
                    .flex_1()
                    .p(px(12.0))
                    .rounded(px(RADIUS_CARD))
                    .bg(pal.track_bg)
                    .border_1()
                    .border_color(frame_border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(status_banner(
                        BannerTone::Error,
                        t_args(locale, TextKey::ToastRecordFailed, &[("error", message)]),
                        theme,
                        None,
                    ));

                let view_close = cx.entity();
                let footer = div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(6.0))
                    .child(subtle_button(
                        "rec-err-copy",
                        t(locale, TextKey::CmdCopy),
                        true,
                        Some(Icon::Copy),
                        Some(frame_border.into()),
                        theme,
                        move |_, _| {
                            let _ = snipark_platform::write_text_to_os_clipboard(&err_copy);
                        },
                    ))
                    .child(solid_button(
                        "rec-err-close",
                        t(locale, TextKey::RecordResultClose),
                        SolidButtonTone::Primary,
                        true,
                        None,
                        theme,
                        move |window, cx| {
                            view_close.update(cx, |v, cx| v.close_self(window, cx));
                        },
                    ));

                body = body.child(err_card).child(footer);
            }
        }
        shell = shell.child(header).child(body);

        div()
            .id("rec-res-root")
            .relative()
            .size_full()
            .bg(gpui::transparent_black())
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(shell)
    }
}
