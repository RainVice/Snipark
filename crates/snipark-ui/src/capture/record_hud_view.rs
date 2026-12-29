use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent, MouseButton, ObjectFit,
    Render, RenderImage, SharedString, Window, div, img, prelude::*, px, rgb, rgba,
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

use crate::capture::controller::CaptureCoordinator;
use crate::capture::overlay_view::EDITOR_GLASS_PAD;
use crate::capture::scroll_hud_view::SCROLL_TOOLBAR_GLASS_PAD;
use crate::shared::config_store::DismissPanel;
use crate::shared::glass_controls::{
    CachedDockGlass, DockSurfaceRequest, GlassControlPalette, resolve_dock_glass_surface,
    synthetic_fallback_backdrop,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::theme::{RADIUS_BUBBLE, RADIUS_CARD, RADIUS_CHIP, ThemeTokens};
use crate::shared::ui_kit::{
    BannerTone, SolidButtonTone, attach_window_drag, format_keycap_label, simple_tooltip,
    simple_tooltip_with_shortcut, solid_button, status_banner, subtle_button,
};

pub const RECORD_TOOLBAR_PILL_H: f32 = 46.0;
const RESULT_CARD_W: f32 = 432.0;
const RESULT_CARD_H: f32 = 248.0;

pub fn compute_record_toolbar_pill_size(
    locale: ResolvedLocale,
    phase: RecordingPhase,
) -> (f32, f32) {
    let w = match phase {
        RecordingPhase::Preparing => match locale {
            ResolvedLocale::ZhCn => 664.0,
            ResolvedLocale::EnUs => 692.0,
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
    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    glass: GlassSettings,
    backdrop: Option<Arc<PixelBuffer>>,
    pill_glass: CachedDockGlass,
    focus_handle: FocusHandle,
}

impl RecordToolbarView {
    pub fn new(cfg: RecordToolbarConfig, cx: &mut Context<Self>) -> Self {
        Self {
            coordinator: cfg.coordinator,
            control: cfg.control,
            settings: cfg.initial_settings,
            locale: cfg.locale,
            theme_mode: cfg.theme_mode,
            glass: cfg.glass,
            backdrop: cfg.backdrop,
            pill_glass: CachedDockGlass::default(),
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
        self.pill_glass.key = None;
        cx.notify();
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pill_glass.release(Some(window), cx);
        self.backdrop = None;
    }

    fn resolve_glass(
        &mut self,
        pill_w: f32,
        pill_h: f32,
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
        let win_w = pill_w + SCROLL_TOOLBAR_GLASS_PAD * 2.0;
        let win_h = pill_h + SCROLL_TOOLBAR_GLASS_PAD * 2.0;
        resolve_dock_glass_surface(
            &mut self.pill_glass,
            DockSurfaceRequest {
                src_rgba,
                src_w,
                src_h,
                image_rect: Rect::new(0.0, 0.0, win_w, win_h),
                scale_x: src_w as f32 / win_w.max(1.0),
                scale_y: src_h as f32 / win_h.max(1.0),
                ui_rect: Rect::new(
                    SCROLL_TOOLBAR_GLASS_PAD,
                    SCROLL_TOOLBAR_GLASS_PAD,
                    pill_w,
                    pill_h,
                ),
                corner_radius: pill_h * 0.5,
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

    fn cycle_fps(&mut self, cx: &mut Context<Self>) {
        match self.settings.format {
            RecordingFormat::Mp4 => {
                let idx = MP4_FPS_OPTIONS
                    .iter()
                    .position(|&v| v == self.settings.mp4_fps)
                    .unwrap_or(0);
                self.settings.mp4_fps = MP4_FPS_OPTIONS[(idx + 1) % MP4_FPS_OPTIONS.len()];
            }
            RecordingFormat::Gif => {
                let idx = GIF_FPS_OPTIONS
                    .iter()
                    .position(|&v| v == self.settings.gif_fps)
                    .unwrap_or(0);
                self.settings.gif_fps = GIF_FPS_OPTIONS[(idx + 1) % GIF_FPS_OPTIONS.len()];
            }
        }
        cx.notify();
    }

    fn cycle_scale(&mut self, cx: &mut Context<Self>) {
        let next = match self.settings.active_scale() {
            RecordingScale::Half => RecordingScale::Logical,
            RecordingScale::Logical => RecordingScale::Native,
            RecordingScale::Native => RecordingScale::Half,
        };
        match self.settings.format {
            RecordingFormat::Mp4 => self.settings.mp4_scale = next,
            RecordingFormat::Gif => self.settings.gif_scale = next,
        }
        cx.notify();
    }

    fn cycle_quality_or_edge(&mut self, cx: &mut Context<Self>) {
        match self.settings.format {
            RecordingFormat::Mp4 => {
                self.settings.mp4_quality = match self.settings.mp4_quality {
                    Mp4Quality::Low => Mp4Quality::Standard,
                    Mp4Quality::Standard => Mp4Quality::High,
                    Mp4Quality::High => Mp4Quality::Low,
                };
            }
            RecordingFormat::Gif => {
                let idx = GIF_MAX_EDGE_OPTIONS
                    .iter()
                    .position(|&v| v == self.settings.gif_max_edge)
                    .unwrap_or(0);
                self.settings.gif_max_edge =
                    GIF_MAX_EDGE_OPTIONS[(idx + 1) % GIF_MAX_EDGE_OPTIONS.len()];
            }
        }
        cx.notify();
    }

    fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| c.cancel_recording(cx));
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let phase = self.control.phase();
        match ev.keystroke.key.to_ascii_lowercase().as_str() {
            "escape" => {
                cx.stop_propagation();
                let coord = self.coordinator.clone();
                coord.update(cx, |c, cx| c.cancel_recording(cx));
            }
            "enter" | "return" => {
                cx.stop_propagation();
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
        self.backdrop = None;
    }
}

impl Render for RecordToolbarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let phase = self.control.phase();
        let vp = window.viewport_size();
        let pill_w = (f32::from(vp.width) - SCROLL_TOOLBAR_GLASS_PAD * 2.0).max(200.0);
        let pill_h =
            (f32::from(vp.height) - SCROLL_TOOLBAR_GLASS_PAD * 2.0).max(RECORD_TOOLBAR_PILL_H);
        let os_dark = ThemeTokens::is_dark_mode(ThemeMode::System, window.appearance());
        let glass = self.glass.clamped();
        let (glass_img, dock_dark) = self.resolve_glass(pill_w, pill_h, os_dark, window, cx);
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

        let mut pill = attach_window_drag(
            div()
                .id("rec-toolbar-pill")
                .relative()
                .w(px(pill_w))
                .h(px(pill_h))
                .rounded_full()
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .overflow_hidden(),
        )
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        if let Some(img_arc) = glass_img {
            pill = pill.child(
                div()
                    .absolute()
                    .left(px(-SCROLL_TOOLBAR_GLASS_PAD))
                    .top(px(-SCROLL_TOOLBAR_GLASS_PAD))
                    .w(px(pill_w + SCROLL_TOOLBAR_GLASS_PAD * 2.0))
                    .h(px(pill_h + SCROLL_TOOLBAR_GLASS_PAD * 2.0))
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
                let chip_btn = |id: &'static str, label: String, active: bool| {
                    div()
                        .id(id)
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded_full()
                        .bg(if active {
                            pal.active_btn_bg
                        } else {
                            pal.track_bg
                        })
                        .hover(move |st| st.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(pal.ink_primary)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(label)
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
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.settings.format = RecordingFormat::Mp4;
                                cx.notify();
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
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.settings.format = RecordingFormat::Gif;
                                cx.notify();
                            }))
                            .child(t(locale, TextKey::RecordFormatGif)),
                    );

                let left = div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(format_seg)
                    .child(
                        chip_btn("rec-fps", fps_label, false)
                            .on_click(cx.listener(|v, _, _, cx| v.cycle_fps(cx))),
                    )
                    .child(
                        chip_btn("rec-scale", scale_label.to_string(), false)
                            .on_click(cx.listener(|v, _, _, cx| v.cycle_scale(cx))),
                    )
                    .child(
                        chip_btn("rec-quality", q_or_edge, false)
                            .on_click(cx.listener(|v, _, _, cx| v.cycle_quality_or_edge(cx))),
                    );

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

        div()
            .id("rec-toolbar-host")
            .size_full()
            .p(px(SCROLL_TOOLBAR_GLASS_PAD))
            .bg(gpui::transparent_black())
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(pill)
    }
}

pub struct RecordResultWindowConfig {
    pub coordinator: Entity<CaptureCoordinator>,
    pub summary: RecordingSummary,
    pub clipboard_ref_copied: bool,
    pub backdrop: Option<Arc<PixelBuffer>>,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
}

/// Compact Liquid Glass confirmation popup displayed after saving a GIF/MP4 recording.
/// Strictly reuses `ocr_window.rs` / `editor_only` studio glass geometry and palette.
pub struct RecordResultWindowView {
    coordinator: Entity<CaptureCoordinator>,
    summary: RecordingSummary,
    clipboard_ref_copied: bool,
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
            summary: cfg.summary,
            clipboard_ref_copied: cfg.clipboard_ref_copied,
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
                .child(icon(Icon::Check, 14.5, theme.success))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.ink_primary)
                        .child(t(locale, TextKey::RecordResultTitle)),
                )
                .child(
                    div()
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(RADIUS_CHIP))
                        .bg(pal.track_bg)
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.ink_primary)
                        .child(self.summary.format.label()),
                ),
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

        let truncated_key = match self.summary.stop_reason {
            RecordingStopReason::MaxDuration => Some(TextKey::RecordResultTruncatedDuration),
            RecordingStopReason::MaxFileSize => Some(TextKey::RecordResultTruncatedSize),
            RecordingStopReason::LowDiskSpace => Some(TextKey::RecordResultTruncatedDisk),
            _ => None,
        };

        let meta_line = {
            let mut parts = vec![
                format!("{} × {}", self.summary.width, self.summary.height),
                format_duration_mmss(self.summary.duration_ms),
                format_bytes_human(self.summary.bytes),
            ];
            if self.summary.dropped_frames > 0 {
                parts.push(t_args(
                    locale,
                    TextKey::RecordResultMetaDropped,
                    &[("count", &self.summary.dropped_frames.to_string())],
                ));
            }
            parts.join("  ·  ")
        };
        let path_display = self.summary.output_path.display().to_string();
        let path_open = self.summary.output_path.clone();
        let path_reveal = self.summary.output_path.clone();
        let path_copy = self.summary.output_path.clone();
        let path_tip = SharedString::from(path_display.clone());

        let mut body = div()
            .relative()
            .flex_1()
            .px(px(14.0))
            .pb(px(14.0))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.0));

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

        if self.clipboard_ref_copied {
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
            info_card =
                info_card.child(status_banner(BannerTone::Info, t(locale, tk), theme, None));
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
