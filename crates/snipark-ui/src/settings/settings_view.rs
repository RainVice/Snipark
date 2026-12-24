use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, BoxShadow, Context, Entity, FocusHandle,
    Focusable, Hsla, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit,
    Point as GpuiPoint, RenderImage, Size as GpuiSize, SpringAnimation, SpringPlayback,
    Subscription, Task, Window, WindowBounds, WindowControlArea, WindowKind, WindowOptions, div,
    ease_out_quint, img, prelude::*, px, rgb, rgba,
};

use snipark_domain::{
    BindingScope, CommandId, GlassEngine, GlassSettings, KeybindingProfile, LanguageSetting,
    PanelPlacementMode, Point, PreviewDisplayMode, Rect, ResolvedLocale, RetentionLimits,
    ThemeMode, TranslationTargetLanguage, current_platform_tag,
};
use snipark_i18n::{TextKey, t, t_args};
#[cfg(not(target_os = "macos"))]
use snipark_platform::toggle_window_maximize;
use snipark_platform::{
    BackdropRgba, capture_own_window_region_rgba, capture_window_backdrop_downsampled,
    configure_settings_window, native_window_token,
};
use snipark_storage::ClearRange;

use crate::shared::config_store::{
    AppConfigStore, DismissPanel, cleanup_settings_window_closed, resolve_adaptive_panel_dark,
    settings_window_background,
};
use crate::shared::event_wake::{
    drop_render_image, format_bytes, keystroke_to_chord, replace_render_image,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    GLASS_SHADOW_PAD, LENS_SHADOW_PAD, LiveGlassPreviewFrame, PREVIEW_BUBBLE_H,
    PREVIEW_BUBBLE_LEFT, PREVIEW_BUBBLE_TOP, PREVIEW_BUBBLE_W, PREVIEW_PANEL_H, PREVIEW_PANEL_LEFT,
    PREVIEW_PANEL_TOP, PREVIEW_PANEL_W, PREVIEW_SHADOW_PAD, PREVIEW_STAGE_H, PREVIEW_STAGE_W,
    PreviewBackdropPreset, RealtimeGlassProfile, SPRING_GLASS_PRESS, SPRING_SLIDE_CAPSULE,
    SPRING_SOLID_SNAP, SPRING_TOGGLE_THUMB, backdrop_fingerprint, build_monitor_glass_backdrop,
    measure_average_luminance, synthesize_live_window_glass, synthesize_realtime_window_glass,
    synthesize_segmented_lens_droplet, synthesize_settings_glass_preview,
    synthesize_slider_lens_droplet, synthesize_switch_lens_droplet,
};
use crate::shared::text_input::TextInput;
use crate::shared::theme::{RADIUS_CARD, RADIUS_CHIP, RADIUS_ROW, ThemeTokens};

// Fixed single-row segmented control metrics (zero Y-axis or height wobble during drag)
const SEG_TRACK_H: f32 = 34.0;
const SEG_TRACK_PAD: f32 = 3.0;
const SEG_ITEM_H: f32 = 28.0;
const SEG_LENS_H: f32 = 36.0;
const SEG_STRIP_PAD: f32 = 8.0;

// Fixed Apple Liquid Glass toggle switch metrics
const SWITCH_GLASS_W: f32 = 52.0;
const SWITCH_GLASS_H: f32 = 28.0;
const SWITCH_GLASS_THUMB_W: f32 = 28.0;
const SWITCH_GLASS_THUMB_H: f32 = 22.0;
const SWITCH_GLASS_THUMB_TOP: f32 = 3.0;
const SWITCH_GLASS_LENS_W: f32 = 36.0;
const SWITCH_GLASS_LENS_H: f32 = 26.0;
const SWITCH_GLASS_TRAVEL: f32 = 18.0;
const SWITCH_GLASS_CENTER_BASE: f32 = 17.0;

const SWITCH_SOLID_W: f32 = 42.0;
const SWITCH_SOLID_H: f32 = 24.0;
const SWITCH_SOLID_THUMB_W: f32 = 20.0;
const SWITCH_SOLID_THUMB_H: f32 = 20.0;
const SWITCH_SOLID_TRAVEL: f32 = 18.0;

// Fixed Apple Liquid Glass slider metrics
const SLIDER_TRACK_W: f32 = 172.0;
const SLIDER_TRACK_H: f32 = 28.0;
const SLIDER_BAR_H: f32 = 6.0;
const SLIDER_GLASS_KNOB_W: f32 = 26.0;
const SLIDER_GLASS_KNOB_H: f32 = 16.0;
const SLIDER_GLASS_LENS_W: f32 = 36.0;
const SLIDER_GLASS_LENS_H: f32 = 22.0;
const SLIDER_SOLID_KNOB_SIZE: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    General,
    Window,
    Preview,
    Capture,
    Categories,
    History,
    Privacy,
    Hotkeys,
    Translation,
    Storage,
}

impl SettingsTab {
    const ALL: [Self; 10] = [
        Self::General,
        Self::Window,
        Self::Preview,
        Self::Capture,
        Self::Categories,
        Self::History,
        Self::Privacy,
        Self::Hotkeys,
        Self::Translation,
        Self::Storage,
    ];

    fn title_key(self) -> TextKey {
        match self {
            Self::General => TextKey::SettingsTabGeneral,
            Self::Window => TextKey::SettingsTabWindow,
            Self::Preview => TextKey::SettingsTabPreview,
            Self::Capture => TextKey::SettingsTabCapture,
            Self::Categories => TextKey::SettingsTabCategories,
            Self::History => TextKey::SettingsTabHistory,
            Self::Privacy => TextKey::SettingsTabPrivacy,
            Self::Hotkeys => TextKey::SettingsTabHotkeys,
            Self::Translation => TextKey::SettingsTabTranslation,
            Self::Storage => TextKey::SettingsTabStorage,
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Sliders,
            Self::Window => Icon::AppWindow,
            Self::Preview => Icon::Eye,
            Self::Capture => Icon::Crop,
            Self::Categories => Icon::Tag,
            Self::History => Icon::Clock,
            Self::Privacy => Icon::Shield,
            Self::Hotkeys => Icon::Keyboard,
            Self::Translation => Icon::Languages,
            Self::Storage => Icon::HardDrive,
        }
    }

    fn badge_color(self) -> Hsla {
        let hex = match self {
            Self::General => 0x2563EB,
            Self::Window => 0x4F46E5,
            Self::Preview => 0x0891B2,
            Self::Capture => 0x0284C7,
            Self::Categories => 0xEA580C,
            Self::History => 0x9333EA,
            Self::Privacy => 0x16A34A,
            Self::Hotkeys => 0xE11D48,
            Self::Translation => 0x0D9488,
            Self::Storage => 0x475569,
        };
        rgb(hex).into()
    }
}

fn tab_icon_badge(tab: SettingsTab, box_size: f32, icon_size: f32) -> AnyElement {
    div()
        .flex_shrink_0()
        .size(px(box_size))
        .rounded(px(6.0))
        .bg(tab.badge_color())
        .flex()
        .items_center()
        .justify_center()
        .shadow(vec![
            BoxShadow::new(px(0.0), px(1.0), rgba(0x00000028).into()).blur_radius(px(2.0)),
        ])
        .child(icon(tab.icon(), icon_size, gpui::white()))
        .into_any_element()
}

type ToggleClickHandler = Rc<dyn Fn(&mut gpui::App) + 'static>;
type SliderChangeHandler = Rc<dyn Fn(u8, &mut gpui::App) + 'static>;
type SegmentClickHandler = Rc<dyn Fn(&mut gpui::App) + 'static>;

#[derive(Clone, Copy, Debug)]
struct SegmentTrackGeometry {
    items_origin_x: f32,
    items_origin_y: f32,
    items_width: f32,
}

struct ActiveToggleDrag {
    id: &'static str,
    track_left: f32,
    travel: f32,
    thumb_center_offset: f32,
    start_x: f32,
    initial_checked: bool,
    current_t: f32,
    moved: bool,
    allow_drag: bool,
    on_toggle: ToggleClickHandler,
    lens_key: Option<(i32, bool, GlassSettings)>,
    lens_img: Option<Arc<RenderImage>>,
}

struct ActiveSliderDrag {
    id: &'static str,
    track_left: f32,
    track_width: f32,
    min: u8,
    max: u8,
    step: u8,
    current_ratio: f32,
    last_emitted: u8,
    on_change: SliderChangeHandler,
    lens_key: Option<(i32, bool, GlassSettings)>,
    lens_img: Option<Arc<RenderImage>>,
}

struct ActiveSegmentDrag {
    control_id: &'static str,
    drag_epoch: u64,
    items_origin_x: f32,
    rects: Vec<(f32, f32)>,
    initial_idx: usize,
    hover_idx: usize,
    center_x: f32,
    pill_w: f32,
    start_x: f32,
    moved: bool,
    commits: Vec<SegmentClickHandler>,
    strip_capture_pending: bool,
    strip: Option<BackdropRgba>,
    strip_w: f32,
    strip_h: f32,
    lens_key: Option<(i32, i32, bool, bool, GlassSettings)>,
    lens_img: Option<Arc<RenderImage>>,
}

enum ActiveControlDrag {
    Toggle(ActiveToggleDrag),
    Slider(ActiveSliderDrag),
    Segment(ActiveSegmentDrag),
}

#[derive(Default)]
struct SettingsDragController {
    active: Option<ActiveControlDrag>,
    pressed_btn: Option<&'static str>,
    next_drag_epoch: u64,
    toggle_tracks: HashMap<&'static str, (f32, f32)>,
    slider_tracks: HashMap<&'static str, (f32, f32)>,
    segment_tracks: HashMap<&'static str, SegmentTrackGeometry>,
}

type SegmentRectStore = Rc<RefCell<HashMap<String, Vec<(f32, f32)>>>>;

#[derive(Clone)]
struct SettingsVisualStyle {
    theme: ThemeTokens,
    glass: GlassSettings,
    is_glass: bool,
    capture_excluded: bool,
    segment_rects: SegmentRectStore,
    drag: Rc<RefCell<SettingsDragController>>,
}

struct SegmentChoice {
    id: String,
    label: String,
    active: bool,
    on_select: SegmentClickHandler,
}

fn snap_slider_value(min: u8, max: u8, step: u8, ratio: f32) -> u8 {
    let clamped_r = ratio.clamp(0.0, 1.0);
    let span = f32::from(max.saturating_sub(min));
    let raw = f32::from(min) + clamped_r * span;
    let step_f = f32::from(step.max(1));
    let snapped = f32::from(min) + ((raw - f32::from(min)) / step_f).round() * step_f;
    (snapped.round() as i32).clamp(i32::from(min), i32::from(max)) as u8
}

/// Computes next `(hover_idx, center_x, pill_w)` during a segmented-control drag with smooth
/// mercury width interpolation and strict horizontal clamping inside the fixed-height track.
fn compute_segment_drag_geometry(
    rects: &[(f32, f32)],
    rel_x: f32,
    moved: bool,
    initial_idx: usize,
    prev_w: f32,
) -> (usize, f32, f32) {
    if rects.is_empty() {
        return (0, 0.0, prev_w.max(24.0));
    }
    let total_w = rects
        .last()
        .map(|&(x, w)| x + w)
        .unwrap_or(prev_w.max(24.0));
    let mut best_idx = initial_idx.min(rects.len() - 1);
    let mut best_dist = f32::INFINITY;
    for (idx, &(rx, rw)) in rects.iter().enumerate() {
        let center = rx + rw * 0.5;
        let dist = (rel_x - center).abs();
        if dist < best_dist {
            best_dist = dist;
            best_idx = idx;
        }
    }
    let (target_rx, target_rw) = rects[best_idx];
    let next_w = if moved {
        prev_w + (target_rw - prev_w) * 0.35
    } else {
        target_rw
    };
    let half_w = next_w * 0.5;
    let max_center = (total_w - half_w).max(half_w);
    let center_x = if moved {
        rel_x.clamp(half_w, max_center)
    } else {
        target_rx + target_rw * 0.5
    };
    (best_idx, center_x, next_w)
}

/// Tabbed Preferences Window (`840 × 600`) covering all 9 M1–M4 configuration pages (`doc/08-settings.md`).
/// Renders real-time frosted/refracted Liquid Glass (20 FPS live DWM penetration via
/// `WDA_EXCLUDEFROMCAPTURE` or snapshot compatibility mode on Windows; native `NSGlassEffectView`
/// on macOS) with adaptive light/dark contrast over underlying windows, macOS 26 Tahoe sidebar
/// hierarchy, and Snell's-law optical refraction droplets while dragging switches, sliders, and
/// segmented controls. Reverts cleanly to crisp opaque Solid surfaces when `GlassEngine::Solid`.
pub struct SettingsWindowView {
    workspace: Entity<AppConfigStore>,
    focus_handle: FocusHandle,
    active_tab: SettingsTab,

    // Form inputs
    new_cat_input: Entity<TextInput>,
    blacklist_input: Entity<TextInput>,
    endpoint_input: Entity<TextInput>,
    model_input: Entity<TextInput>,
    api_key_input: Entity<TextInput>,

    // History limit draft state + prune preview confirmation
    draft_limits: RetentionLimits,
    pending_prune_count: Option<usize>,
    pending_clear_confirm: Option<(ClearRange, usize)>,

    // Hotkey recording state
    recording_command: Option<CommandId>,

    // Async translation test feedback & general status banner
    status_banner: Option<(String, bool)>,

    // Live optical Liquid Glass preview stage state (in-memory only, dropped when Settings closes)
    preview_preset: PreviewBackdropPreset,
    preview_cache: Option<(
        (GlassSettings, bool, PreviewBackdropPreset),
        LiveGlassPreviewFrame,
    )>,

    // Real-time frosted+refracted Settings window backdrop + adaptive light/dark contrast
    window_glass_img: Option<Arc<RenderImage>>,
    resolved_dark: bool,
    last_glass_key: Option<(i32, i32, i32, i32, GlassSettings, bool, bool)>,
    last_live_hash: Option<(u64, i32, i32, GlassSettings, bool, bool)>,
    live_capture_in_flight: bool,
    _live_task: Option<Task<()>>,

    // Measured control geometry + interactive Snell's-law drag controller
    segment_rects: SegmentRectStore,
    nav_rects: Rc<RefCell<Vec<(f32, f32)>>>,
    drag: Rc<RefCell<SettingsDragController>>,

    _subscriptions: Vec<Subscription>,
}

impl SettingsWindowView {
    pub fn new(
        workspace: Entity<AppConfigStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let wb = window.bounds();
        let init_rect = Rect::new(
            wb.origin.x.as_f32(),
            wb.origin.y.as_f32(),
            wb.size.width.as_f32(),
            wb.size.height.as_f32(),
        );
        let (settings, locale, initial_luma, initial_excluded) = {
            let ws = workspace.read(cx);
            let luma = ws
                .settings_monitor_backdrop
                .as_ref()
                .map(|m| m.measure_region_luminance(init_rect));
            (
                ws.settings.clone(),
                ws.locale,
                luma,
                ws.settings_capture_excluded,
            )
        };
        let is_glass = settings.glass.engine != GlassEngine::Solid;
        let os_dark = ThemeTokens::is_dark_mode(settings.theme, window.appearance());
        let resolved_dark = if is_glass {
            resolve_adaptive_panel_dark(settings.theme, initial_luma, os_dark, None)
        } else {
            os_dark
        };
        let tm = if is_glass && (initial_luma.is_some() || initial_excluded) {
            if resolved_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        } else {
            settings.theme
        };

        let new_cat_input =
            cx.new(|cx| TextInput::new(t(locale, TextKey::CatNamePlaceholder), false, tm, cx));
        let blacklist_input = cx.new(|cx| {
            TextInput::new(
                t(locale, TextKey::SettingBlacklistPlaceholder),
                false,
                tm,
                cx,
            )
        });
        let endpoint_input = cx.new(|cx| {
            let mut inp = TextInput::new("https://api.openai.com/v1", false, tm, cx);
            inp.set_text(settings.translation.endpoint_url.clone(), cx);
            inp
        });
        let model_input = cx.new(|cx| {
            let mut inp = TextInput::new("gpt-4o-mini", false, tm, cx);
            inp.set_text(settings.translation.model.clone(), cx);
            inp
        });
        let api_key_input = cx.new(|cx| TextInput::new("sk-...", true, tm, cx));

        let ws_obs = cx.observe(&workspace, move |this, ws_ent, cx| {
            let (loc, theme_mode, is_glass, has_adaptive) = {
                let ws = ws_ent.read(cx);
                let is_glass = ws.settings.glass.engine != GlassEngine::Solid;
                let has_adaptive = is_glass
                    && (this.window_glass_img.is_some()
                        || ws.settings_capture_excluded
                        || ws.settings_monitor_backdrop.is_some());
                (ws.locale, ws.settings.theme, is_glass, has_adaptive)
            };
            match theme_mode {
                ThemeMode::Light => this.resolved_dark = false,
                ThemeMode::Dark => this.resolved_dark = true,
                ThemeMode::System => {}
            }
            if is_glass {
                this.last_live_hash = None;
            }
            let effective_tm = if has_adaptive {
                if this.resolved_dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                }
            } else {
                theme_mode
            };
            this.new_cat_input.update(cx, |i, cx| {
                i.set_placeholder(t(loc, TextKey::CatNamePlaceholder), cx);
                i.set_theme_mode(effective_tm, cx);
            });
            this.blacklist_input.update(cx, |i, cx| {
                i.set_placeholder(t(loc, TextKey::SettingBlacklistPlaceholder), cx);
                i.set_theme_mode(effective_tm, cx);
            });
            this.endpoint_input
                .update(cx, |i, cx| i.set_theme_mode(effective_tm, cx));
            this.model_input
                .update(cx, |i, cx| i.set_theme_mode(effective_tm, cx));
            this.api_key_input
                .update(cx, |i, cx| i.set_theme_mode(effective_tm, cx));
            cx.notify();
        });

        let bounds_obs = cx.observe_window_bounds(window, |this, window, cx| {
            let (is_glass, capture_excluded) = {
                let ws = this.workspace.read(cx);
                (
                    ws.settings.glass.engine != GlassEngine::Solid,
                    ws.settings_capture_excluded,
                )
            };
            if is_glass && capture_excluded {
                this.trigger_live_capture_once(window, cx);
            } else if this.refresh_window_glass(window, cx) {
                cx.notify();
            }
        });

        let act_obs = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && this.recording_command.take().is_some() {
                this.workspace.read(cx).resume_global_hotkeys();
                cx.notify();
            }
        });

        let ws_close = workspace.clone();
        window.on_window_should_close(cx, move |_, cx| {
            cleanup_settings_window_closed(&ws_close, true, cx);
            true
        });

        // 20 FPS background real-time penetration loop when WDA_EXCLUDEFROMCAPTURE is active.
        // Static frames short-circuit via quantized backdrop_fingerprint with near-0% CPU overhead,
        // and the task drops immediately when Settings closes (0% idle CPU).
        let live_task = cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(step) = cx.update(|window, app| {
                    let view_ent = this.upgrade()?;
                    Some(view_ent.update(app, |this, cx| {
                        let (token, excluded, glass, theme_mode) = {
                            let ws = this.workspace.read(cx);
                            (
                                ws.settings_native_token,
                                ws.settings_capture_excluded,
                                ws.settings.glass.clamped(),
                                ws.settings.theme,
                            )
                        };
                        if !excluded
                            || glass.engine == GlassEngine::Solid
                            || this.live_capture_in_flight
                        {
                            return None;
                        }
                        let token = token?;
                        this.live_capture_in_flight = true;
                        let wb = window.bounds();
                        let is_maximized = window.is_maximized();
                        let os_dark = ThemeTokens::is_dark_mode(theme_mode, window.appearance());
                        Some((
                            token,
                            wb.size.width.as_f32(),
                            wb.size.height.as_f32(),
                            is_maximized,
                            glass,
                            theme_mode,
                            os_dark,
                            this.resolved_dark,
                            this.last_live_hash,
                        ))
                    }))
                }) else {
                    break;
                };
                let Some(params_opt) = step else {
                    break;
                };
                let Some((
                    token,
                    win_w,
                    win_h,
                    is_maximized,
                    glass,
                    theme_mode,
                    os_dark,
                    prev_dark,
                    last_hash,
                )) = params_opt
                else {
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                    continue;
                };

                let rounded_apron = cfg!(target_os = "windows") && !is_maximized;
                let shadow_pad = if rounded_apron { GLASS_SHADOW_PAD } else { 0.0 };
                let radius = if rounded_apron { 18.0 } else { 0.0 };
                let synthesized = cx
                    .background_executor()
                    .spawn(async move {
                        let raw = capture_window_backdrop_downsampled(token, 320)?;
                        let fp = backdrop_fingerprint(&raw);
                        let luma = measure_average_luminance(&raw);
                        let next_dark = resolve_adaptive_panel_dark(
                            theme_mode,
                            Some(luma),
                            os_dark,
                            Some(prev_dark),
                        );
                        let key = (
                            fp,
                            win_w.round() as i32,
                            win_h.round() as i32,
                            glass,
                            next_dark,
                            is_maximized,
                        );
                        if last_hash == Some(key) {
                            return None;
                        }
                        let img = synthesize_live_window_glass(
                            raw,
                            win_w,
                            win_h,
                            radius,
                            shadow_pad,
                            next_dark,
                            &glass,
                            RealtimeGlassProfile::SettingsWindow,
                        )?;
                        Some((img, next_dark, key))
                    })
                    .await;

                let applied = cx.update(|window, app| {
                    let Some(view_ent) = this.upgrade() else {
                        return false;
                    };
                    view_ent.update(app, |this, cx| {
                        this.live_capture_in_flight = false;
                        if let Some((img, next_dark, key)) = synthesized {
                            let (still_live, allow_capture) = {
                                let ws = this.workspace.read(cx);
                                (
                                    ws.settings.glass.engine != GlassEngine::Solid
                                        && ws.settings_capture_excluded,
                                    ws.settings.glass.allow_screen_capture,
                                )
                            };
                            if still_live {
                                replace_render_image(
                                    &mut this.window_glass_img,
                                    Some(img),
                                    Some(window),
                                    cx,
                                );
                                this.last_live_hash = Some(key);
                                if next_dark != this.resolved_dark {
                                    this.resolved_dark = next_dark;
                                    this.sync_input_themes(
                                        if next_dark {
                                            ThemeMode::Dark
                                        } else {
                                            ThemeMode::Light
                                        },
                                        cx,
                                    );
                                    if let Ok(raw) =
                                        raw_window_handle::HasWindowHandle::window_handle(window)
                                    {
                                        let _ = configure_settings_window(
                                            raw.as_raw(),
                                            true,
                                            next_dark,
                                            allow_capture,
                                        );
                                    }
                                }
                                cx.notify();
                            }
                        }
                    });
                    true
                });
                if !matches!(applied, Ok(true)) {
                    break;
                }

                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        });

        window.focus(&focus_handle, cx);

        let mut view = Self {
            workspace,
            focus_handle,
            active_tab: SettingsTab::General,
            new_cat_input,
            blacklist_input,
            endpoint_input,
            model_input,
            api_key_input,
            draft_limits: settings.retention,
            pending_prune_count: None,
            pending_clear_confirm: None,
            recording_command: None,
            status_banner: None,
            preview_preset: PreviewBackdropPreset::Vivid,
            preview_cache: None,
            window_glass_img: None,
            resolved_dark,
            last_glass_key: None,
            last_live_hash: None,
            live_capture_in_flight: false,
            _live_task: Some(live_task),
            segment_rects: Rc::new(RefCell::new(HashMap::new())),
            nav_rects: Rc::new(RefCell::new(Vec::new())),
            drag: Rc::new(RefCell::new(SettingsDragController::default())),
            _subscriptions: vec![ws_obs, bounds_obs, act_obs],
        };
        view.refresh_window_glass(window, cx);
        view
    }

    fn sync_input_themes(&self, effective: ThemeMode, cx: &mut Context<Self>) {
        self.new_cat_input
            .update(cx, |i, cx| i.set_theme_mode(effective, cx));
        self.blacklist_input
            .update(cx, |i, cx| i.set_theme_mode(effective, cx));
        self.endpoint_input
            .update(cx, |i, cx| i.set_theme_mode(effective, cx));
        self.model_input
            .update(cx, |i, cx| i.set_theme_mode(effective, cx));
        self.api_key_input
            .update(cx, |i, cx| i.set_theme_mode(effective, cx));
    }

    fn trigger_live_capture_once(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.live_capture_in_flight {
            return;
        }
        let (token, excluded, glass, theme_mode) = {
            let ws = self.workspace.read(cx);
            (
                ws.settings_native_token,
                ws.settings_capture_excluded,
                ws.settings.glass.clamped(),
                ws.settings.theme,
            )
        };
        if !excluded || glass.engine == GlassEngine::Solid {
            return;
        }
        let Some(token) = token else {
            return;
        };
        self.live_capture_in_flight = true;
        let wb = window.bounds();
        let win_w = wb.size.width.as_f32();
        let win_h = wb.size.height.as_f32();
        let is_maximized = window.is_maximized();
        let os_dark = ThemeTokens::is_dark_mode(theme_mode, window.appearance());
        let prev_dark = self.resolved_dark;
        let rounded_apron = cfg!(target_os = "windows") && !is_maximized;
        let shadow_pad = if rounded_apron { GLASS_SHADOW_PAD } else { 0.0 };
        let radius = if rounded_apron { 18.0 } else { 0.0 };

        cx.spawn_in(window, async move |this, cx| {
            let synthesized = cx
                .background_executor()
                .spawn(async move {
                    let raw = capture_window_backdrop_downsampled(token, 320)?;
                    let fp = backdrop_fingerprint(&raw);
                    let luma = measure_average_luminance(&raw);
                    let next_dark = resolve_adaptive_panel_dark(
                        theme_mode,
                        Some(luma),
                        os_dark,
                        Some(prev_dark),
                    );
                    let key = (
                        fp,
                        win_w.round() as i32,
                        win_h.round() as i32,
                        glass,
                        next_dark,
                        is_maximized,
                    );
                    let img = synthesize_live_window_glass(
                        raw,
                        win_w,
                        win_h,
                        radius,
                        shadow_pad,
                        next_dark,
                        &glass,
                        RealtimeGlassProfile::SettingsWindow,
                    )?;
                    Some((img, next_dark, key))
                })
                .await;

            let _ = cx.update(|window, app| {
                let Some(view_ent) = this.upgrade() else {
                    return;
                };
                view_ent.update(app, |this, cx| {
                    this.live_capture_in_flight = false;
                    if let Some((img, next_dark, key)) = synthesized {
                        let (still_live, allow_capture) = {
                            let ws = this.workspace.read(cx);
                            (
                                ws.settings.glass.engine != GlassEngine::Solid
                                    && ws.settings_capture_excluded,
                                ws.settings.glass.allow_screen_capture,
                            )
                        };
                        if still_live {
                            replace_render_image(
                                &mut this.window_glass_img,
                                Some(img),
                                Some(window),
                                cx,
                            );
                            this.last_live_hash = Some(key);
                            if next_dark != this.resolved_dark {
                                this.resolved_dark = next_dark;
                                this.sync_input_themes(
                                    if next_dark {
                                        ThemeMode::Dark
                                    } else {
                                        ThemeMode::Light
                                    },
                                    cx,
                                );
                                if let Ok(raw) =
                                    raw_window_handle::HasWindowHandle::window_handle(window)
                                {
                                    let _ = configure_settings_window(
                                        raw.as_raw(),
                                        true,
                                        next_dark,
                                        allow_capture,
                                    );
                                }
                            }
                            cx.notify();
                        }
                    }
                });
            });
        })
        .detach();
    }

    fn refresh_window_glass(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let (theme_mode, glass, capture_excluded) = {
            let ws = self.workspace.read(cx);
            (
                ws.settings.theme,
                ws.settings.glass.clamped(),
                ws.settings_capture_excluded,
            )
        };
        let os_dark = ThemeTokens::is_dark_mode(theme_mode, window.appearance());
        if glass.engine == GlassEngine::Solid {
            let had = self.window_glass_img.is_some()
                || self.last_glass_key.is_some()
                || self.last_live_hash.is_some();
            drop_render_image(&mut self.window_glass_img, None, cx);
            self.last_glass_key = None;
            self.last_live_hash = None;
            if self.resolved_dark != os_dark {
                self.resolved_dark = os_dark;
                self.sync_input_themes(theme_mode, cx);
                return true;
            }
            return had;
        }
        if capture_excluded {
            // Live penetration loop owns refreshes; use monitor snapshot only as Frame-1 seed
            // before the first async capture lands, or kick an immediate refresh if invalidated.
            if self.last_live_hash.is_none() && self.window_glass_img.is_some() {
                self.trigger_live_capture_once(window, cx);
                return false;
            }
            if self.window_glass_img.is_some() {
                return false;
            }
        }
        let is_maximized = window.is_maximized();
        let rounded_apron = cfg!(target_os = "windows") && !is_maximized;
        let shadow_pad = if rounded_apron { GLASS_SHADOW_PAD } else { 0.0 };
        let radius = if rounded_apron { 18.0 } else { 0.0 };
        let wb = window.bounds();
        let win_rect = Rect::new(
            wb.origin.x.as_f32(),
            wb.origin.y.as_f32(),
            wb.size.width.as_f32(),
            wb.size.height.as_f32(),
        );
        let snap_luma = {
            let ws = self.workspace.read(cx);
            ws.settings_monitor_backdrop
                .as_ref()
                .map(|mon_bg| mon_bg.measure_region_luminance(win_rect))
        };
        let prev_dark = self
            .window_glass_img
            .is_some()
            .then_some(self.resolved_dark);
        let next_dark = resolve_adaptive_panel_dark(theme_mode, snap_luma, os_dark, prev_dark);
        let dark_flipped = next_dark != self.resolved_dark;
        if dark_flipped {
            self.resolved_dark = next_dark;
            if snap_luma.is_some() {
                self.sync_input_themes(
                    if next_dark {
                        ThemeMode::Dark
                    } else {
                        ThemeMode::Light
                    },
                    cx,
                );
            }
        }
        let key = (
            win_rect.origin.x.round() as i32,
            win_rect.origin.y.round() as i32,
            win_rect.size.width.round() as i32,
            win_rect.size.height.round() as i32,
            glass,
            next_dark,
            is_maximized,
        );
        if self.last_glass_key == Some(key) && self.window_glass_img.is_some() {
            return dark_flipped;
        }
        let next_img = {
            let ws = self.workspace.read(cx);
            ws.settings_monitor_backdrop.as_ref().and_then(|mon_bg| {
                synthesize_realtime_window_glass(
                    mon_bg,
                    win_rect,
                    radius,
                    shadow_pad,
                    next_dark,
                    &glass,
                    RealtimeGlassProfile::SettingsWindow,
                )
            })
        };
        let changed = dark_flipped
            || self.window_glass_img.is_some() != next_img.is_some()
            || next_img.is_some();
        replace_render_image(&mut self.window_glass_img, next_img, None, cx);
        self.last_glass_key = self.window_glass_img.is_some().then_some(key);
        changed
    }

    fn visual_style(
        &self,
        theme: ThemeTokens,
        glass: GlassSettings,
        capture_excluded: bool,
    ) -> SettingsVisualStyle {
        let clamped = glass.clamped();
        SettingsVisualStyle {
            theme,
            glass: clamped,
            is_glass: clamped.engine != GlassEngine::Solid,
            capture_excluded,
            segment_rects: self.segment_rects.clone(),
            drag: self.drag.clone(),
        }
    }

    fn handle_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.borrow().active.is_none() {
            return;
        }
        if !event.dragging() {
            self.finish_pointer_drag(window, cx);
            return;
        }

        let px_x = event.position.x.as_f32();
        let mut slider_emit: Option<(SliderChangeHandler, u8)> = None;
        let mut changed = false;

        if let Some(active) = self.drag.borrow_mut().active.as_mut() {
            match active {
                ActiveControlDrag::Toggle(t) => {
                    if t.allow_drag && (px_x - t.start_x).abs() > 2.5 {
                        t.moved = true;
                    }
                    let next_t = if t.moved {
                        ((px_x - t.track_left - t.thumb_center_offset) / t.travel.max(1.0))
                            .clamp(-0.08, 1.08)
                    } else if t.initial_checked {
                        1.0
                    } else {
                        0.0
                    };
                    if (next_t - t.current_t).abs() > 0.002 {
                        t.current_t = next_t;
                        changed = true;
                    }
                }
                ActiveControlDrag::Slider(s) => {
                    let next_ratio =
                        ((px_x - s.track_left) / s.track_width.max(1.0)).clamp(0.0, 1.0);
                    if (next_ratio - s.current_ratio).abs() > 0.001 {
                        s.current_ratio = next_ratio;
                        changed = true;
                    }
                    let snapped = snap_slider_value(s.min, s.max, s.step, next_ratio);
                    if snapped != s.last_emitted {
                        s.last_emitted = snapped;
                        slider_emit = Some((s.on_change.clone(), snapped));
                    }
                }
                ActiveControlDrag::Segment(seg) => {
                    if (px_x - seg.start_x).abs() > 2.5 {
                        seg.moved = true;
                    }
                    let rel_x = px_x - seg.items_origin_x;
                    let (best_idx, next_center_x, next_w) = compute_segment_drag_geometry(
                        &seg.rects,
                        rel_x,
                        seg.moved,
                        seg.initial_idx,
                        seg.pill_w,
                    );
                    if best_idx != seg.hover_idx
                        || (next_center_x - seg.center_x).abs() > 0.3
                        || (next_w - seg.pill_w).abs() > 0.3
                    {
                        seg.hover_idx = best_idx;
                        seg.center_x = next_center_x;
                        seg.pill_w = next_w;
                        changed = true;
                    }
                }
            }
        }

        if let Some((cb, val)) = slider_emit {
            cx.defer(move |cx| cb(val, cx));
        }
        if changed {
            cx.notify();
        }
    }

    fn finish_pointer_drag(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let (taken, had_pressed) = {
            let mut ctrl = self.drag.borrow_mut();
            (ctrl.active.take(), ctrl.pressed_btn.take().is_some())
        };
        let Some(active) = taken else {
            if had_pressed {
                cx.notify();
            }
            return;
        };
        match active {
            ActiveControlDrag::Toggle(t) => {
                let target_checked = if t.moved {
                    t.current_t >= 0.5
                } else {
                    !t.initial_checked
                };
                if target_checked != t.initial_checked {
                    let cb = t.on_toggle;
                    cx.defer(move |cx| cb(cx));
                }
            }
            ActiveControlDrag::Slider(_) => {}
            ActiveControlDrag::Segment(seg) => {
                let commit_idx = if seg.moved {
                    seg.hover_idx
                } else {
                    seg.initial_idx
                };
                if let Some(cb) = seg.commits.get(commit_idx).cloned() {
                    cx.defer(move |cx| cb(cx));
                }
            }
        }
        cx.notify();
    }

    fn is_any_input_composing_ime(&self, cx: &Context<Self>) -> bool {
        self.new_cat_input.read(cx).is_composing_ime()
            || self.blacklist_input.read(cx).is_composing_ime()
            || self.endpoint_input.read(cx).is_composing_ime()
            || self.model_input.read(cx).is_composing_ime()
            || self.api_key_input.read(cx).is_composing_ime()
    }

    fn on_dismiss_action(&mut self, _: &DismissPanel, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing_ime(cx) {
            cx.propagate();
            return;
        }
        if self.recording_command.take().is_some() {
            self.workspace.read(cx).resume_global_hotkeys();
            cx.notify();
            return;
        }
        cleanup_settings_window_closed(&self.workspace, true, cx);
        window.remove_window();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing_ime(cx) {
            return;
        }
        let ks = &event.keystroke;
        let Some(cmd) = self.recording_command.clone() else {
            if ks.key == "escape" {
                cleanup_settings_window_closed(&self.workspace, true, cx);
                window.remove_window();
                cx.stop_propagation();
            }
            return;
        };

        if ks.key == "escape" {
            self.recording_command = None;
            self.workspace.read(cx).resume_global_hotkeys();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if matches!(
            ks.key.as_str(),
            "control" | "shift" | "alt" | "platform" | "super" | "meta"
        ) {
            return;
        }

        let chord = keystroke_to_chord(ks);
        let scope = if matches!(
            cmd,
            CommandId::TogglePanel
                | CommandId::StartScreenshot
                | CommandId::PinClipboard
                | CommandId::OpenCategory { .. }
        ) {
            BindingScope::Global
        } else {
            BindingScope::Panel
        };

        let result = self.workspace.update(cx, |ws, cx| {
            let mut next = ws.keybindings.clone();
            next.replace_command_chord(cmd, scope, chord);
            let res = ws.apply_keybindings_atomic(next, cx);
            if res.is_err() {
                ws.resume_global_hotkeys();
            }
            if res.is_ok() {
                cx.notify();
            }
            res
        });

        self.recording_command = None;
        match result {
            Ok(()) => {
                let msg = t(self.workspace.read(cx).locale, TextKey::ToastSaved).to_string();
                self.status_banner = Some((msg, false));
            }
            Err(err) => {
                self.status_banner = Some((err, true));
            }
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn render_tab_content(
        &mut self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.active_tab {
            SettingsTab::General => self.render_general(style, locale, cx),
            SettingsTab::Window => self.render_window(style, locale, cx),
            SettingsTab::Preview => self.render_preview(style, locale, cx),
            SettingsTab::Capture => self.render_capture(style, locale, cx),
            SettingsTab::Categories => self.render_categories(style, locale, cx),
            SettingsTab::History => self.render_history(style, locale, cx),
            SettingsTab::Privacy => self.render_privacy(style, locale, cx),
            SettingsTab::Hotkeys => self.render_hotkeys(style, locale, cx),
            SettingsTab::Translation => self.render_translation(style, locale, cx),
            SettingsTab::Storage => self.render_storage(style, locale, cx),
        }
    }

    fn render_glass_live_preview(
        &mut self,
        glass: &GlassSettings,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let is_solid = glass.engine == GlassEngine::Solid;
        let theme_mode = self.workspace.read(cx).settings.theme;
        let preview_dark = if is_solid {
            theme.is_dark
        } else {
            match theme_mode {
                ThemeMode::Dark => true,
                ThemeMode::Light => false,
                ThemeMode::System => match self.preview_preset {
                    PreviewBackdropPreset::BrightDoc => false,
                    PreviewBackdropPreset::Vivid | PreviewBackdropPreset::DarkCode => true,
                },
            }
        };
        let preview_theme = if preview_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        };
        let cache_key = (*glass, preview_dark, self.preview_preset);
        let cache_hit = self
            .preview_cache
            .as_ref()
            .is_some_and(|(k, _)| *k == cache_key);
        if !cache_hit {
            let frame = synthesize_settings_glass_preview(self.preview_preset, preview_dark, glass);
            if let Some((_, old)) = self.preview_cache.replace((cache_key, frame)) {
                cx.drop_image(old.backdrop_image, None);
                if let Some(img) = old.panel_glass_image {
                    cx.drop_image(img, None);
                }
                if let Some(img) = old.bubble_glass_image {
                    cx.drop_image(img, None);
                }
            }
        }

        let Some((_, frame)) = self.preview_cache.as_ref() else {
            return div().into_any_element();
        };

        let backdrop_img = frame.backdrop_image.clone();
        let panel_glass_img = frame.panel_glass_image.clone();
        let bubble_glass_img = frame.bubble_glass_image.clone();
        let current_preset = self.preview_preset;

        let preset_pills = div()
            .absolute()
            .top(px(7.0))
            .right(px(8.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .children(
                [
                    (
                        PreviewBackdropPreset::Vivid,
                        TextKey::SettingGlassPreviewBackdropVivid,
                    ),
                    (
                        PreviewBackdropPreset::DarkCode,
                        TextKey::SettingGlassPreviewBackdropCode,
                    ),
                    (
                        PreviewBackdropPreset::BrightDoc,
                        TextKey::SettingGlassPreviewBackdropLight,
                    ),
                ]
                .into_iter()
                .map(|(preset, key)| {
                    let active = current_preset == preset;
                    let view_entity = cx.entity();
                    div()
                        .id(gpui::SharedString::from(format!("glass-bg-{preset:?}")))
                        .cursor_pointer()
                        .h(px(21.0))
                        .px(px(8.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(if active {
                            rgba(0xFFFFFFEB)
                        } else {
                            rgba(0x0F172A80)
                        })
                        .border_1()
                        .border_color(if active {
                            rgba(0xFFFFFFF2)
                        } else {
                            rgba(0xFFFFFF55)
                        })
                        .hover(|s| if active { s } else { s.bg(rgba(0x0F172AA6)) })
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if active { rgb(0x0F172A) } else { rgb(0xF8FAFC) })
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let ve = view_entity.clone();
                            cx.defer(move |cx| {
                                ve.update(cx, |this, cx| {
                                    this.preview_preset = preset;
                                    cx.notify();
                                });
                            });
                        })
                        .child(t(locale, key))
                }),
            );

        let surface_bg = if is_solid {
            preview_theme.solid_panel_bg
        } else {
            gpui::transparent_black()
        };
        let (text_tile_bg, text_tile_fg) =
            preview_theme.app_tile_style("snipark", snipark_domain::ContentKind::Text);
        let (code_tile_bg, code_tile_fg) =
            preview_theme.app_tile_style("code", snipark_domain::ContentKind::Code);

        let mini_panel = div()
            .absolute()
            .left(px(PREVIEW_PANEL_LEFT))
            .top(px(PREVIEW_PANEL_TOP))
            .w(px(PREVIEW_PANEL_W))
            .h(px(PREVIEW_PANEL_H))
            .rounded(px(16.0))
            .bg(surface_bg)
            .overflow_hidden()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            // Borderless mini search pill
            .child(
                div()
                    .w_full()
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(8.0))
                    .bg(preview_theme.input_bg)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(Icon::Search, 11.5, preview_theme.text_tertiary))
                    .child(
                        div()
                            .h(px(6.0))
                            .w(px(84.0))
                            .rounded_full()
                            .bg(preview_theme.text_muted.opacity(0.45)),
                    ),
            )
            // Selected row with solid anti-swallow icon tile & 3px Cobalt rail
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(38.0))
                    .pl(px(9.0))
                    .pr(px(8.0))
                    .rounded(px(8.0))
                    .bg(preview_theme.row_selected_bg)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .absolute()
                            .left(px(2.5))
                            .top(px(9.0))
                            .bottom(px(9.0))
                            .w(px(3.0))
                            .rounded_full()
                            .bg(preview_theme.accent),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(22.0))
                            .rounded(px(6.0))
                            .bg(text_tile_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::Clipboard, 11.5, text_tile_fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(preview_theme.text_primary)
                                    .child(t(locale, TextKey::SettingGlassPreviewSampleTitle)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.0))
                                    .text_color(preview_theme.text_tertiary)
                                    .child(t(locale, TextKey::SettingGlassPreviewSampleMeta)),
                            ),
                    ),
            )
            // Secondary code row
            .child(
                div()
                    .w_full()
                    .h(px(34.0))
                    .px(px(8.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(22.0))
                            .rounded(px(6.0))
                            .bg(code_tile_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::Code, 11.5, code_tile_fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("monospace")
                            .text_size(px(10.5))
                            .text_color(preview_theme.text_secondary)
                            .child("synthesize_liquid_glass()"),
                    ),
            );

        let mini_bubble = div()
            .absolute()
            .left(px(PREVIEW_BUBBLE_LEFT))
            .top(px(PREVIEW_BUBBLE_TOP))
            .w(px(PREVIEW_BUBBLE_W))
            .h(px(PREVIEW_BUBBLE_H))
            .rounded(px(14.0))
            .bg(surface_bg)
            .overflow_hidden()
            .p(px(11.0))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(11.0))
                    .line_height(px(15.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(preview_theme.text_primary)
                    .child(t(locale, TextKey::SettingGlassPreviewSampleBubble)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(preview_theme.accent_soft)
                            .font_family("monospace")
                            .text_size(px(9.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(preview_theme.accent)
                            .child(match glass.engine {
                                GlassEngine::LiquidGl => "liquidGL",
                                GlassEngine::AppleMeniscus => "26A434",
                                GlassEngine::Solid => "SOLID",
                            }),
                    )
                    .child(
                        div()
                            .font_family("monospace")
                            .text_size(px(9.5))
                            .text_color(preview_theme.text_tertiary)
                            .child(format!("{}%", glass.refraction)),
                    ),
            );

        div()
            .w_full()
            .min_w_0()
            .px(px(16.0))
            .py(px(12.0))
            .flex()
            .justify_center()
            .child(
                div()
                    .relative()
                    .w(px(PREVIEW_STAGE_W))
                    .max_w_full()
                    .h(px(PREVIEW_STAGE_H))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(if style.is_glass {
                        theme.settings_glass_rim
                    } else {
                        theme.divider
                    })
                    .overflow_hidden()
                    .child(img(backdrop_img).size_full().object_fit(ObjectFit::Fill))
                    .when_some(panel_glass_img, |el, g_img| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(PREVIEW_PANEL_LEFT - PREVIEW_SHADOW_PAD))
                                .top(px(PREVIEW_PANEL_TOP - PREVIEW_SHADOW_PAD))
                                .w(px(PREVIEW_PANEL_W + PREVIEW_SHADOW_PAD * 2.0))
                                .h(px(PREVIEW_PANEL_H + PREVIEW_SHADOW_PAD * 2.0))
                                .child(img(g_img).size_full().object_fit(ObjectFit::Fill)),
                        )
                    })
                    .child(mini_panel)
                    .when_some(bubble_glass_img, |el, b_img| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(PREVIEW_BUBBLE_LEFT - PREVIEW_SHADOW_PAD))
                                .top(px(PREVIEW_BUBBLE_TOP - PREVIEW_SHADOW_PAD))
                                .w(px(PREVIEW_BUBBLE_W + PREVIEW_SHADOW_PAD * 2.0))
                                .h(px(PREVIEW_BUBBLE_H + PREVIEW_SHADOW_PAD * 2.0))
                                .child(img(b_img).size_full().object_fit(ObjectFit::Fill)),
                        )
                    })
                    .child(mini_bubble)
                    .child(preset_pills),
            )
            .into_any_element()
    }

    fn render_general(
        &mut self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let settings = self.workspace.read(cx).settings.clone();
        let glass = settings.glass.clamped();
        let ws_lang = self.workspace.clone();
        let ws_theme = self.workspace.clone();
        let ws_glass_engine = self.workspace.clone();
        let ws_glass_refract = self.workspace.clone();
        let ws_glass_bevel = self.workspace.clone();
        let ws_glass_core = self.workspace.clone();
        let ws_glass_disp = self.workspace.clone();
        let ws_glass_reset = self.workspace.clone();
        let ws_login = self.workspace.clone();
        let ws_cat = self.workspace.clone();

        let mut glass_rows = vec![
            card_control_row(
                theme,
                t(locale, TextKey::SettingGlassEngine),
                segmented_control(
                    "glass-engine",
                    style,
                    [
                        (GlassEngine::LiquidGl, TextKey::SettingGlassEngineLiquidGl),
                        (GlassEngine::AppleMeniscus, TextKey::SettingGlassEngineApple),
                        (GlassEngine::Solid, TextKey::SettingGlassEngineSolid),
                    ]
                    .into_iter()
                    .map(move |(val, key)| {
                        let ws_c = ws_glass_engine.clone();
                        SegmentChoice {
                            id: format!("glass-engine-{val:?}"),
                            label: t(locale, key).to_string(),
                            active: glass.engine == val,
                            on_select: Rc::new(move |cx| {
                                ws_c.update(cx, |ws, cx| {
                                    let mut next = ws.settings.clone();
                                    next.glass.engine = val;
                                    ws.apply_settings(next, false, cx);
                                });
                            }),
                        }
                    })
                    .collect(),
                ),
            ),
            self.render_glass_live_preview(&glass, style, locale, cx),
        ];

        if glass.engine != GlassEngine::Solid {
            glass_rows.push(glass_param_row(
                "glass-refraction",
                t(locale, TextKey::SettingGlassRefraction),
                glass.refraction,
                0,
                100,
                5,
                style,
                move |val, cx| {
                    ws_glass_refract.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.glass.refraction = val;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ));
            glass_rows.push(glass_param_row(
                "glass-bevel",
                t(locale, TextKey::SettingGlassBevelWidth),
                glass.bevel_width,
                8,
                42,
                2,
                style,
                move |val, cx| {
                    ws_glass_bevel.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.glass.bevel_width = val;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ));
            glass_rows.push(glass_param_row(
                "glass-core-legibility",
                t(locale, TextKey::SettingGlassCoreLegibility),
                glass.core_legibility,
                0,
                100,
                5,
                style,
                move |val, cx| {
                    ws_glass_core.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.glass.core_legibility = val;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ));
            glass_rows.push(glass_param_row(
                "glass-dispersion",
                t(locale, TextKey::SettingGlassDispersion),
                glass.dispersion,
                0,
                100,
                5,
                style,
                move |val, cx| {
                    ws_glass_disp.update(cx, |ws, cx| {
                        let mut next = ws.settings.clone();
                        next.glass.dispersion = val;
                        ws.apply_settings(next, false, cx);
                    });
                },
            ));
            #[cfg(target_os = "windows")]
            {
                let ws_glass_capture = self.workspace.clone();
                glass_rows.push(toggle_card_row(
                    "glass-allow-capture",
                    t(locale, TextKey::SettingGlassAllowCapture),
                    Some(t(locale, TextKey::SettingGlassAllowCaptureHint)),
                    glass.allow_screen_capture,
                    style,
                    move |cx| {
                        ws_glass_capture.update(cx, |ws, cx| {
                            let mut next = ws.settings.clone();
                            next.glass.allow_screen_capture = !next.glass.allow_screen_capture;
                            ws.apply_settings(next, false, cx);
                        });
                    },
                ));
            }
            let reset_drag_down = style.drag.clone();
            let reset_pressed = style.drag.borrow().pressed_btn == Some("glass-reset-defaults");
            let reset_spring = if style.is_glass {
                SPRING_GLASS_PRESS
            } else {
                SPRING_SOLID_SNAP
            };
            glass_rows.push(
                div()
                    .w_full()
                    .px(px(16.0))
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        div()
                            .id("glass-reset-defaults")
                            .cursor_pointer()
                            .rounded_full()
                            .bg(theme.input_bg)
                            .border_1()
                            .border_color(if style.is_glass {
                                theme.settings_glass_rim
                            } else {
                                theme.divider
                            })
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_secondary)
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                reset_drag_down.borrow_mut().pressed_btn =
                                    Some("glass-reset-defaults");
                                window.refresh();
                                let ws_r = ws_glass_reset.clone();
                                cx.defer(move |cx| {
                                    ws_r.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.glass = GlassSettings::default();
                                        ws.apply_settings(next, false, cx);
                                    });
                                });
                            })
                            .child(t(locale, TextKey::SettingGlassResetDefaults))
                            .with_spring(
                                "glass-reset-press",
                                SpringAnimation::new(reset_spring).to(if reset_pressed {
                                    1.0
                                } else {
                                    0.0
                                }),
                                |el, p| {
                                    el.px(px((11.0 - p * 2.0).max(7.0)))
                                        .py(px((5.0 - p * 1.1).max(3.0)))
                                },
                            ),
                    )
                    .into_any_element(),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(setting_card(
                style,
                vec![
                    card_control_row(
                        theme,
                        t(locale, TextKey::SettingLanguage),
                        segmented_control(
                            "setting-language",
                            style,
                            [
                                (LanguageSetting::System, TextKey::SettingLanguageSystem),
                                (LanguageSetting::ZhCn, TextKey::SettingLanguageZhCn),
                                (LanguageSetting::EnUs, TextKey::SettingLanguageEnUs),
                            ]
                            .into_iter()
                            .map(move |(val, key)| {
                                let ws_c = ws_lang.clone();
                                SegmentChoice {
                                    id: format!("lang-{val:?}"),
                                    label: t(locale, key).to_string(),
                                    active: settings.language == val,
                                    on_select: Rc::new(move |cx| {
                                        ws_c.update(cx, |ws, cx| {
                                            let mut next = ws.settings.clone();
                                            next.language = val;
                                            ws.apply_settings(next, false, cx);
                                        });
                                    }),
                                }
                            })
                            .collect(),
                        ),
                    ),
                    card_control_row(
                        theme,
                        t(locale, TextKey::SettingTheme),
                        segmented_control(
                            "setting-theme",
                            style,
                            [
                                (ThemeMode::System, TextKey::SettingThemeSystem),
                                (ThemeMode::Light, TextKey::SettingThemeLight),
                                (ThemeMode::Dark, TextKey::SettingThemeDark),
                            ]
                            .into_iter()
                            .map(move |(val, key)| {
                                let ws_c = ws_theme.clone();
                                SegmentChoice {
                                    id: format!("theme-{val:?}"),
                                    label: t(locale, key).to_string(),
                                    active: settings.theme == val,
                                    on_select: Rc::new(move |cx| {
                                        ws_c.update(cx, |ws, cx| {
                                            let mut next = ws.settings.clone();
                                            next.theme = val;
                                            ws.apply_settings(next, false, cx);
                                        });
                                    }),
                                }
                            })
                            .collect(),
                        ),
                    ),
                ],
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(section_label(
                        theme,
                        t(locale, TextKey::SettingGlassSection),
                    ))
                    .child(setting_card(style, glass_rows)),
            )
            .child(setting_card(
                style,
                vec![
                    toggle_card_row(
                        "toggle-launch-login",
                        t(locale, TextKey::SettingLaunchAtLogin),
                        None,
                        settings.launch_at_login,
                        style,
                        move |cx| {
                            ws_login.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.launch_at_login = !next.launch_at_login;
                                ws.apply_settings(next, false, cx);
                            });
                        },
                    ),
                    toggle_card_row(
                        "toggle-remember-cat",
                        t(locale, TextKey::SettingRememberLastCategory),
                        None,
                        settings.remember_last_category,
                        style,
                        move |cx| {
                            ws_cat.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.remember_last_category = !next.remember_last_category;
                                ws.apply_settings(next, false, cx);
                            });
                        },
                    ),
                ],
            ))
            .into_any_element()
    }

    fn render_window(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let current = self.workspace.read(cx).settings.placement;
        let ws = self.workspace.clone();

        let opts = [
            (
                PanelPlacementMode::CaretFirst,
                TextKey::SettingPlacementCaret,
            ),
            (
                PanelPlacementMode::MouseCursor,
                TextKey::SettingPlacementMouse,
            ),
            (
                PanelPlacementMode::ScreenCenter,
                TextKey::SettingPlacementCenter,
            ),
            (
                PanelPlacementMode::RememberLast,
                TextKey::SettingPlacementRemember,
            ),
        ];

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_label(
                theme,
                t(locale, TextKey::SettingPlacementMode),
            ))
            .child(setting_card(
                style,
                opts.into_iter()
                    .enumerate()
                    .map(move |(i, (mode, key))| {
                        let active = current == mode;
                        let ws_c = ws.clone();
                        radio_card_row(
                            format!("place-{i}"),
                            t(locale, key),
                            active,
                            theme,
                            move |cx| {
                                ws_c.update(cx, |ws, cx| {
                                    let mut next = ws.settings.clone();
                                    next.placement = mode;
                                    ws.apply_settings(next, false, cx);
                                });
                            },
                        )
                    })
                    .collect(),
            ))
            .into_any_element()
    }

    fn render_preview(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let current = self.workspace.read(cx).settings.preview_mode;
        let ws = self.workspace.clone();

        let opts = [
            (
                PreviewDisplayMode::FloatingBubble,
                TextKey::SettingPreviewFloating,
            ),
            (
                PreviewDisplayMode::Embedded,
                TextKey::SettingPreviewEmbedded,
            ),
            (
                PreviewDisplayMode::Disabled,
                TextKey::SettingPreviewDisabled,
            ),
        ];

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_label(theme, t(locale, TextKey::SettingPreviewMode)))
            .child(setting_card(
                style,
                opts.into_iter()
                    .enumerate()
                    .map(move |(i, (mode, key))| {
                        let active = current == mode;
                        let ws_c = ws.clone();
                        radio_card_row(
                            format!("prev-{i}"),
                            t(locale, key),
                            active,
                            theme,
                            move |cx| {
                                ws_c.update(cx, |ws, cx| {
                                    let mut next = ws.settings.clone();
                                    next.preview_mode = mode;
                                    ws.apply_settings(next, false, cx);
                                });
                            },
                        )
                    })
                    .collect(),
            ))
            .into_any_element()
    }

    fn render_categories(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let cats = self.workspace.read(cx).custom_categories.clone();
        let ws_del = self.workspace.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().child(self.new_cat_input.clone()))
                    .child(
                        div()
                            .id("settings-add-cat")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .h(px(32.0))
                            .px(px(12.0))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.accent)
                            .hover(|s| s.opacity(0.92))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_on_accent)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    let name = this.new_cat_input.read(cx).text().to_string();
                                    if !name.trim().is_empty() {
                                        this.workspace.update(cx, |ws, cx| {
                                            if ws
                                                .service
                                                .create_category(&name, "#1854B4", "tag")
                                                .is_ok()
                                            {
                                                ws.reload_data(true, cx);
                                                cx.notify();
                                            }
                                        });
                                        this.new_cat_input.update(cx, |i, cx| i.clear(window, cx));
                                    }
                                }),
                            )
                            .child(icon(Icon::Plus, 13.0, theme.text_on_accent))
                            .child(t(locale, TextKey::CatAddCustom)),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.text_tertiary)
                    .child(t(locale, TextKey::CatDeleteConfirm)),
            )
            .when(!cats.is_empty(), |el| {
                el.child(setting_card(
                    style,
                    cats.into_iter()
                        .map(move |cat| {
                            let ws_c = ws_del.clone();
                            let cid = cat.id.clone();
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(px(14.0))
                                .py(px(10.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(9.0))
                                        .child(
                                            div()
                                                .size(px(8.0))
                                                .rounded_full()
                                                .bg(theme.parse_hex_or_accent(&cat.color_hex)),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(13.0))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text_primary)
                                                .child(cat.name),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(gpui::SharedString::from(format!("del-cat-{}", cat.id)))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(RADIUS_CHIP))
                                        .bg(theme.danger_soft)
                                        .hover(|s| s.opacity(0.88))
                                        .text_size(px(11.5))
                                        .text_color(theme.danger)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            ws_c.update(cx, |ws, cx| {
                                                let _ = ws.service.delete_category(&cid);
                                                ws.reload_data(true, cx);
                                                cx.notify();
                                            });
                                        })
                                        .child(icon(Icon::Trash, 11.5, theme.danger))
                                        .child(t(locale, TextKey::CmdDelete)),
                                )
                                .into_any_element()
                        })
                        .collect(),
                ))
            })
            .into_any_element()
    }

    fn render_history(
        &mut self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let dedup = self.workspace.read(cx).settings.deduplicate;
        let ws_dedup = self.workspace.clone();
        let limits = self.draft_limits.clone();

        let day_choices: [(Option<u32>, String); 4] = [
            (Some(7), "7".into()),
            (Some(30), "30".into()),
            (Some(90), "90".into()),
            (None, t(locale, TextKey::SettingUnlimited).into()),
        ];
        let count_choices: [(Option<u32>, String); 4] = [
            (Some(200), "200".into()),
            (Some(1000), "1000".into()),
            (Some(5000), "5000".into()),
            (None, t(locale, TextKey::SettingUnlimited).into()),
        ];
        let cap_choices: [(Option<u64>, String); 4] = [
            (Some(256 * 1024 * 1024), "256 MiB".into()),
            (Some(1024 * 1024 * 1024), "1 GiB".into()),
            (Some(4 * 1024 * 1024 * 1024), "4 GiB".into()),
            (None, t(locale, TextKey::SettingUnlimited).into()),
        ];

        fn build_limit_choices<T: Copy + PartialEq + 'static>(
            prefix: &'static str,
            choices: [(Option<T>, String); 4],
            current: Option<T>,
            cx: &mut Context<SettingsWindowView>,
            apply: fn(&mut RetentionLimits, Option<T>),
        ) -> Vec<SegmentChoice> {
            let view_entity = cx.entity();
            choices
                .into_iter()
                .enumerate()
                .map(|(i, (val, lbl))| {
                    let ve = view_entity.clone();
                    SegmentChoice {
                        id: format!("{prefix}-{i}"),
                        label: lbl,
                        active: current == val,
                        on_select: Rc::new(move |cx| {
                            ve.update(cx, |this, cx| {
                                apply(&mut this.draft_limits, val);
                                this.pending_prune_count = this
                                    .workspace
                                    .read(cx)
                                    .service
                                    .preview_retention_prune(&this.draft_limits)
                                    .ok();
                                cx.notify();
                            });
                        }),
                    }
                })
                .collect()
        }

        let day_segments =
            build_limit_choices("days", day_choices, limits.retention_days, cx, |l, v| {
                l.retention_days = v;
            });
        let count_segments =
            build_limit_choices("maxe", count_choices, limits.max_entries, cx, |l, v| {
                l.max_entries = v;
            });
        let cap_segments =
            build_limit_choices("cap", cap_choices, limits.max_total_bytes, cx, |l, v| {
                l.max_total_bytes = v;
            });

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(setting_card(
                style,
                vec![toggle_card_row(
                    "toggle-dedup",
                    t(locale, TextKey::SettingDeduplicate),
                    None,
                    dedup,
                    style,
                    move |cx| {
                        ws_dedup.update(cx, |ws, cx| {
                            let mut next = ws.settings.clone();
                            next.deduplicate = !next.deduplicate;
                            ws.apply_settings(next, false, cx);
                        });
                    },
                )],
            ))
            .child(setting_card(
                style,
                vec![
                    card_control_row(
                        theme,
                        t(locale, TextKey::SettingRetentionDays),
                        segmented_control("history-days", style, day_segments),
                    ),
                    card_control_row(
                        theme,
                        t(locale, TextKey::SettingMaxEntries),
                        segmented_control("history-max-entries", style, count_segments),
                    ),
                    card_control_row(
                        theme,
                        t(locale, TextKey::SettingMaxTotalMb),
                        segmented_control("history-cap-bytes", style, cap_segments),
                    ),
                ],
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("apply-history-limits")
                            .cursor_pointer()
                            .px(px(14.0))
                            .py(px(7.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.accent)
                            .hover(|s| s.opacity(0.92))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_on_accent)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let limits = this.draft_limits.clone();
                                    this.workspace.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.retention = limits;
                                        ws.apply_settings(next, true, cx);
                                    });
                                    this.pending_prune_count = None;
                                    this.status_banner = Some((
                                        t(this.workspace.read(cx).locale, TextKey::ToastSaved)
                                            .into(),
                                        false,
                                    ));
                                    cx.notify();
                                }),
                            )
                            .child(if self.pending_prune_count.unwrap_or(0) > 0 {
                                t(locale, TextKey::SettingPruneConfirm)
                            } else {
                                t(locale, TextKey::SettingApplyLimits)
                            }),
                    )
                    .when_some(self.pending_prune_count.filter(|&c| c > 0), |el, cnt| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.warning)
                                .child(t_args(
                                    locale,
                                    TextKey::SettingPrunePreview,
                                    &[("count", &cnt.to_string())],
                                )),
                        )
                    }),
            )
            // Quick clear actions with explicit impact preview (08-settings.md)
            .child(
                div()
                    .pt(px(12.0))
                    .border_t_1()
                    .border_color(theme.divider)
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .children(
                        [
                            (ClearRange::LastHour, TextKey::SettingClearLastHour),
                            (ClearRange::Today, TextKey::SettingClearToday),
                            (ClearRange::AllUnprotected, TextKey::SettingClearAll),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (range, key))| {
                            div()
                                .id(gpui::SharedString::from(format!("clear-range-{i}")))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(theme.danger_soft)
                                .border_1()
                                .border_color(theme.danger.opacity(0.22))
                                .hover(|s| s.opacity(0.88))
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.danger)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        let count = this
                                            .workspace
                                            .read(cx)
                                            .service
                                            .preview_clear_range(range)
                                            .unwrap_or(0);
                                        this.pending_clear_confirm = Some((range, count));
                                        cx.notify();
                                    }),
                                )
                                .child(icon(Icon::Trash, 12.0, theme.danger))
                                .child(t(locale, key))
                        }),
                    ),
            )
            .when_some(self.pending_clear_confirm, |el, (range, cnt)| {
                el.child(
                    div()
                        .p(px(12.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(theme.danger_soft)
                        .border_1()
                        .border_color(theme.danger.opacity(0.28))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .w_full()
                                .text_size(px(12.0))
                                .line_height(px(17.0))
                                .text_color(theme.danger)
                                .child(t_args(
                                    locale,
                                    TextKey::SettingClearImpact,
                                    &[("count", &cnt.to_string())],
                                )),
                        )
                        .child(
                            div()
                                .id("confirm-clear-range")
                                .cursor_pointer()
                                .flex_shrink_0()
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(theme.danger)
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_on_accent)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.workspace.update(cx, |ws, cx| {
                                            let _ = ws.service.clear_range(range);
                                            ws.reload_data(false, cx);
                                            cx.notify();
                                        });
                                        this.pending_clear_confirm = None;
                                        cx.notify();
                                    }),
                                )
                                .child(t(locale, TextKey::CmdDelete)),
                        ),
                )
            })
            .into_any_element()
    }

    fn render_capture(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let cap = self.workspace.read(cx).settings.capture.clone();
        let ws_fmt_png = self.workspace.clone();
        let ws_fmt_bmp = self.workspace.clone();
        let ws_fmt_tiff = self.workspace.clone();
        let ws_mag = self.workspace.clone();
        let ws_excl = self.workspace.clone();
        let ws_close = self.workspace.clone();
        let ws_dbl = self.workspace.clone();
        let ws_ocr_copy = self.workspace.clone();
        let ws_ocr_bg = self.workspace.clone();

        let format_chip = |id: &'static str,
                           label: &'static str,
                           active: bool,
                           ws: Entity<AppConfigStore>,
                           fmt: snipark_domain::CaptureSaveFormat| {
            div()
                .id(id)
                .px(px(12.0))
                .py(px(5.0))
                .rounded(px(RADIUS_CHIP))
                .cursor_pointer()
                .bg(if active { theme.accent } else { theme.chip_bg })
                .text_size(px(12.0))
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::NORMAL
                })
                .text_color(if active {
                    theme.text_on_accent
                } else {
                    theme.text_primary
                })
                .on_click(move |_, _, cx| {
                    ws.update(cx, |w, cx| {
                        let mut next = w.settings.clone();
                        next.capture.save_format = fmt;
                        w.apply_settings(next, false, cx);
                    });
                })
                .child(label)
        };

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(section_label(
                        theme,
                        t(locale, TextKey::SettingCaptureSection),
                    ))
                    .child(setting_card(
                        style,
                        vec![
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(px(14.0))
                                .py(px(11.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(theme.text_primary)
                                        .child(t(locale, TextKey::SettingCaptureSaveFormat)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .child(format_chip(
                                            "cap-fmt-png",
                                            "PNG",
                                            cap.save_format
                                                == snipark_domain::CaptureSaveFormat::Png,
                                            ws_fmt_png,
                                            snipark_domain::CaptureSaveFormat::Png,
                                        ))
                                        .child(format_chip(
                                            "cap-fmt-bmp",
                                            "BMP",
                                            cap.save_format
                                                == snipark_domain::CaptureSaveFormat::Bmp,
                                            ws_fmt_bmp,
                                            snipark_domain::CaptureSaveFormat::Bmp,
                                        ))
                                        .child(format_chip(
                                            "cap-fmt-tiff",
                                            "TIFF",
                                            cap.save_format
                                                == snipark_domain::CaptureSaveFormat::Tiff,
                                            ws_fmt_tiff,
                                            snipark_domain::CaptureSaveFormat::Tiff,
                                        )),
                                )
                                .into_any_element(),
                            toggle_card_row(
                                "toggle-cap-magnifier",
                                t(locale, TextKey::SettingCaptureMagnifier),
                                None,
                                cap.show_magnifier,
                                style,
                                move |cx| {
                                    ws_mag.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.capture.show_magnifier = !next.capture.show_magnifier;
                                        ws.apply_settings(next, false, cx);
                                    });
                                },
                            ),
                            toggle_card_row(
                                "toggle-cap-exclude-self",
                                t(locale, TextKey::SettingCaptureExcludeSelf),
                                None,
                                cap.exclude_snipark_windows,
                                style,
                                move |cx| {
                                    ws_excl.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.capture.exclude_snipark_windows =
                                            !next.capture.exclude_snipark_windows;
                                        ws.apply_settings(next, false, cx);
                                    });
                                },
                            ),
                            toggle_card_row(
                                "toggle-cap-copy-closes",
                                t(locale, TextKey::SettingCaptureCopyCloses),
                                None,
                                cap.copy_closes_overlay,
                                style,
                                move |cx| {
                                    ws_close.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.capture.copy_closes_overlay =
                                            !next.capture.copy_closes_overlay;
                                        ws.apply_settings(next, false, cx);
                                    });
                                },
                            ),
                            toggle_card_row(
                                "toggle-cap-pin-dblclose",
                                t(locale, TextKey::SettingCapturePinDoubleClick),
                                None,
                                cap.pin_double_click_closes,
                                style,
                                move |cx| {
                                    ws_dbl.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.capture.pin_double_click_closes =
                                            !next.capture.pin_double_click_closes;
                                        ws.apply_settings(next, false, cx);
                                    });
                                },
                            ),
                            toggle_card_row(
                                "toggle-cap-ocr-autocopy",
                                t(locale, TextKey::SettingCaptureOcrAutoCopy),
                                None,
                                cap.ocr_auto_copy,
                                style,
                                move |cx| {
                                    ws_ocr_copy.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.capture.ocr_auto_copy = !next.capture.ocr_auto_copy;
                                        ws.apply_settings(next, false, cx);
                                    });
                                },
                            ),
                            toggle_card_row(
                                "toggle-cap-ocr-bg",
                                t(locale, TextKey::SettingCaptureAutoOcrBg),
                                None,
                                cap.auto_ocr_background,
                                style,
                                move |cx| {
                                    ws_ocr_bg.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.capture.auto_ocr_background =
                                            !next.capture.auto_ocr_background;
                                        ws.apply_settings(next, false, cx);
                                    });
                                },
                            ),
                        ],
                    )),
            )
            .child(
                div()
                    .px(px(6.0))
                    .text_size(px(12.0))
                    .text_color(theme.text_secondary)
                    .child(t(locale, TextKey::SettingCaptureOcrEngineNote)),
            )
            .into_any_element()
    }

    fn render_privacy(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let privacy = self.workspace.read(cx).settings.privacy.clone();
        let ws_sens = self.workspace.clone();
        let ws_hide = self.workspace.clone();
        let ws_rem = self.workspace.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(setting_card(
                style,
                vec![
                    toggle_card_row(
                        "toggle-skip-sensitive",
                        t(locale, TextKey::SettingSkipSensitive),
                        Some(t(locale, TextKey::SettingSkipSensitiveDesc)),
                        privacy.skip_sensitive_content,
                        style,
                        move |cx| {
                            ws_sens.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.privacy.skip_sensitive_content =
                                    !next.privacy.skip_sensitive_content;
                                ws.apply_settings(next, false, cx);
                            });
                        },
                    ),
                    toggle_card_row(
                        "toggle-hide-preview",
                        t(locale, TextKey::SettingHidePreview),
                        None,
                        privacy.hide_preview_content,
                        style,
                        move |cx| {
                            ws_hide.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.privacy.hide_preview_content =
                                    !next.privacy.hide_preview_content;
                                ws.apply_settings(next, false, cx);
                            });
                        },
                    ),
                ],
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(section_label(
                        theme,
                        t(locale, TextKey::SettingBlacklistTitle),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_1().child(self.blacklist_input.clone()))
                            .child(
                                div()
                                    .id("btn-add-blacklist")
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .h(px(32.0))
                                    .px(px(12.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(theme.accent)
                                    .hover(|s| s.opacity(0.92))
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_on_accent)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            let app =
                                                this.blacklist_input.read(cx).text().to_string();
                                            if !app.trim().is_empty() {
                                                this.workspace.update(cx, |ws, cx| {
                                                    let _ = ws.service.add_to_blacklist(&app);
                                                    ws.refresh_settings_from_service(cx);
                                                });
                                                this.blacklist_input
                                                    .update(cx, |i, cx| i.clear(window, cx));
                                            }
                                        }),
                                    )
                                    .child(icon(Icon::Plus, 13.0, theme.text_on_accent))
                                    .child(t(locale, TextKey::SettingBlacklistAdd)),
                            ),
                    )
                    .child(if privacy.app_blacklist.is_empty() {
                        div()
                            .px(px(14.0))
                            .py(px(12.0))
                            .rounded(px(RADIUS_CARD))
                            .bg(if style.is_glass {
                                theme.settings_glass_card_bg
                            } else {
                                theme.solid_card_bg
                            })
                            .border_1()
                            .border_color(if style.is_glass {
                                theme.settings_glass_rim
                            } else {
                                theme.border
                            })
                            .text_size(px(12.0))
                            .text_color(theme.text_tertiary)
                            .child(t(locale, TextKey::SettingBlacklistEmpty))
                            .into_any_element()
                    } else {
                        setting_card(
                            style,
                            privacy
                                .app_blacklist
                                .into_iter()
                                .enumerate()
                                .map(move |(i, app)| {
                                    let ws_c = ws_rem.clone();
                                    let app_rm = app.clone();
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .px(px(14.0))
                                        .py(px(9.0))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .text_color(theme.text_primary)
                                                .child(app),
                                        )
                                        .child(
                                            div()
                                                .id(gpui::SharedString::from(format!("rm-bl-{i}")))
                                                .cursor_pointer()
                                                .px(px(8.0))
                                                .py(px(3.0))
                                                .rounded(px(RADIUS_CHIP))
                                                .bg(theme.danger_soft)
                                                .text_size(px(11.5))
                                                .text_color(theme.danger)
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |_, _, cx| {
                                                        ws_c.update(cx, |ws, cx| {
                                                            let mut next = ws.settings.clone();
                                                            next.privacy
                                                                .app_blacklist
                                                                .retain(|x| x != &app_rm);
                                                            ws.apply_settings(next, false, cx);
                                                        });
                                                    },
                                                )
                                                .child(t(locale, TextKey::SettingBlacklistRemove)),
                                        )
                                        .into_any_element()
                                })
                                .collect(),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_hotkeys(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let profile = self.workspace.read(cx).keybindings.clone();
        let is_macos = profile.platform == "macos";
        let recording = self.recording_command.clone();

        let render_hk_row = |id: String, cmd: CommandId, label: String| {
            let current_chord = profile
                .bindings
                .iter()
                .find(|b| b.command == cmd)
                .and_then(|b| b.chords.first())
                .map(|c| c.display_label(is_macos))
                .unwrap_or_else(|| "—".into());
            let is_rec = recording.as_ref() == Some(&cmd);
            let cmd_clone = cmd.clone();

            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .px(px(14.0))
                .py(px(10.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.text_primary)
                        .child(label),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(if is_rec {
                                    theme.accent_soft
                                } else {
                                    theme.keycap_bg
                                })
                                .border_1()
                                .border_color(if is_rec {
                                    theme.accent
                                } else {
                                    theme.keycap_border
                                })
                                .font_family("monospace")
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(if is_rec {
                                    theme.accent
                                } else {
                                    theme.text_primary
                                })
                                .child(if is_rec {
                                    t(locale, TextKey::SettingHotkeysRecording).to_string()
                                } else {
                                    current_chord
                                }),
                        )
                        .child(
                            div()
                                .id(gpui::SharedString::from(id))
                                .cursor_pointer()
                                .px(px(8.0))
                                .py(px(4.0))
                                .rounded(px(RADIUS_CHIP))
                                .bg(theme.chip_bg)
                                .border_1()
                                .border_color(theme.divider)
                                .hover(|s| s.bg(theme.row_hover_bg))
                                .text_size(px(11.5))
                                .text_color(theme.text_secondary)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        this.workspace.read(cx).suspend_global_hotkeys();
                                        this.recording_command = Some(cmd_clone.clone());
                                        window.focus(&this.focus_handle, cx);
                                        cx.notify();
                                    }),
                                )
                                .child(t(locale, TextKey::SettingHotkeysRecord)),
                        ),
                )
                .into_any_element()
        };

        let translate_lbl = t_args(locale, TextKey::FooterTranslate, &[("key", "")])
            .trim()
            .to_string();

        let global_rows = vec![
            render_hk_row(
                "rec-hk-global-0".into(),
                CommandId::TogglePanel,
                t(locale, TextKey::TrayOpenPanel).to_string(),
            ),
            render_hk_row(
                "rec-hk-global-1".into(),
                CommandId::StartScreenshot,
                t(locale, TextKey::CmdStartScreenshot).to_string(),
            ),
            render_hk_row(
                "rec-hk-global-2".into(),
                CommandId::PinClipboard,
                t(locale, TextKey::CmdPinClipboard).to_string(),
            ),
        ];

        let panel_cmds = [
            (
                CommandId::PasteSelected,
                t(locale, TextKey::CmdPaste).to_string(),
            ),
            (
                CommandId::PastePlainText,
                t(locale, TextKey::CmdPastePlain).to_string(),
            ),
            (
                CommandId::CopySelected,
                t(locale, TextKey::CmdCopy).to_string(),
            ),
            (CommandId::TranslateToggle, translate_lbl),
            (
                CommandId::AssignCategory,
                t(locale, TextKey::CatManage).to_string(),
            ),
            (CommandId::TogglePin, t(locale, TextKey::CmdPin).to_string()),
            (
                CommandId::ToggleFavorite,
                t(locale, TextKey::CmdFavorite).to_string(),
            ),
        ];

        let panel_rows: Vec<AnyElement> = panel_cmds
            .into_iter()
            .enumerate()
            .map(|(i, (cmd, lbl))| render_hk_row(format!("rec-hk-panel-{i}"), cmd, lbl))
            .collect();

        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(section_label(
                        theme,
                        t(locale, TextKey::SettingHotkeysGlobal),
                    ))
                    .child(setting_card(style, global_rows)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(section_label(
                        theme,
                        t(locale, TextKey::SettingHotkeysPanel),
                    ))
                    .child(setting_card(style, panel_rows)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("hk-reset-all")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(11.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.chip_bg)
                            .border_1()
                            .border_color(if style.is_glass {
                                theme.settings_glass_rim.opacity(0.6)
                            } else {
                                theme.border
                            })
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let was_recording = this.recording_command.take().is_some();
                                    let def = KeybindingProfile::default_for_platform(
                                        current_platform_tag(),
                                    );
                                    let result = this.workspace.update(cx, |ws, cx| {
                                        let res = ws.apply_keybindings_atomic(def, cx);
                                        if res.is_err() && was_recording {
                                            ws.resume_global_hotkeys();
                                        }
                                        if res.is_ok() {
                                            cx.notify();
                                        }
                                        res
                                    });
                                    match result {
                                        Ok(()) => {
                                            let loc = this.workspace.read(cx).locale;
                                            this.status_banner = Some((
                                                t(loc, TextKey::ToastHotkeysReset).to_string(),
                                                false,
                                            ));
                                        }
                                        Err(err) => {
                                            this.status_banner = Some((err, true));
                                        }
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(icon(Icon::Refresh, 12.0, theme.text_secondary))
                            .child(t(locale, TextKey::SettingHotkeysResetAll)),
                    )
                    .child(
                        div()
                            .id("hk-export")
                            .cursor_pointer()
                            .px(px(11.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.chip_bg)
                            .border_1()
                            .border_color(if style.is_glass {
                                theme.settings_glass_rim.opacity(0.6)
                            } else {
                                theme.border
                            })
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let (data_dir, prof, loc) = {
                                        let ws = this.workspace.read(cx);
                                        (ws.data_dir.clone(), ws.keybindings.clone(), ws.locale)
                                    };
                                    let path = data_dir.join("keybindings-export.json");
                                    if let Ok(json) = serde_json::to_string_pretty(&prof)
                                        && fs::write(&path, json).is_ok()
                                    {
                                        this.status_banner = Some((
                                            format!(
                                                "{} ({})",
                                                t(loc, TextKey::ToastSaved),
                                                path.display()
                                            ),
                                            false,
                                        ));
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(t(locale, TextKey::SettingHotkeysExport)),
                    ),
            )
            .into_any_element()
    }

    fn render_translation(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let ts = self.workspace.read(cx).settings.translation.clone();
        let has_key = self.workspace.read(cx).service.has_translation_api_key();
        let ws_en = self.workspace.clone();
        let ws_off = self.workspace.clone();
        let ws_sens = self.workspace.clone();
        let ws_lang = self.workspace.clone();

        let langs = [
            (
                TranslationTargetLanguage::FollowUi,
                t(locale, TextKey::SettingTranslationTargetFollowUi),
            ),
            (TranslationTargetLanguage::ZhCn, "中文"),
            (TranslationTargetLanguage::EnUs, "English"),
            (TranslationTargetLanguage::JaJp, "日本語"),
            (TranslationTargetLanguage::KoKr, "한국어"),
        ];

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(setting_card(
                style,
                vec![
                    toggle_card_row(
                        "toggle-trans-enable",
                        t(locale, TextKey::SettingTranslationEnable),
                        None,
                        ts.enabled,
                        style,
                        move |cx| {
                            ws_en.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.translation.enabled = !next.translation.enabled;
                                ws.apply_settings(next, false, cx);
                            });
                        },
                    ),
                    toggle_card_row(
                        "toggle-trans-offline",
                        t(locale, TextKey::SettingTranslationOfflineOnly),
                        None,
                        ts.offline_only,
                        style,
                        move |cx| {
                            ws_off.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.translation.offline_only = !next.translation.offline_only;
                                ws.apply_settings(next, false, cx);
                            });
                        },
                    ),
                    toggle_card_row(
                        "toggle-trans-sensitive",
                        t(locale, TextKey::SettingTranslationSensitiveConfirm),
                        None,
                        ts.require_sensitive_confirm,
                        style,
                        move |cx| {
                            ws_sens.update(cx, |ws, cx| {
                                let mut next = ws.settings.clone();
                                next.translation.require_sensitive_confirm =
                                    !next.translation.require_sensitive_confirm;
                                ws.apply_settings(next, false, cx);
                            });
                        },
                    ),
                ],
            ))
            .child(setting_card(
                style,
                vec![
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(8.0))
                        .px(px(16.0))
                        .py(px(12.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_primary)
                                .child(t(locale, TextKey::SettingTranslationTargetLang)),
                        )
                        .child(segmented_control(
                            "translation-target-lang",
                            style,
                            langs
                                .into_iter()
                                .enumerate()
                                .map(move |(i, (lang, lbl))| {
                                    let ws_c = ws_lang.clone();
                                    SegmentChoice {
                                        id: format!("tlang-{i}"),
                                        label: lbl.to_string(),
                                        active: ts.target_language == lang,
                                        on_select: Rc::new(move |cx| {
                                            ws_c.update(cx, |ws, cx| {
                                                let mut next = ws.settings.clone();
                                                next.translation.target_language = lang;
                                                ws.apply_settings(next, false, cx);
                                            });
                                        }),
                                    }
                                })
                                .collect(),
                        ))
                        .into_any_element(),
                    form_field_row(
                        theme,
                        t(locale, TextKey::SettingTranslationEndpoint),
                        self.endpoint_input.clone(),
                        None,
                    ),
                    form_field_row(
                        theme,
                        t(locale, TextKey::SettingTranslationModel),
                        self.model_input.clone(),
                        None,
                    ),
                    form_field_row(
                        theme,
                        t(locale, TextKey::SettingTranslationApiKey),
                        self.api_key_input.clone(),
                        has_key.then(|| t(locale, TextKey::SettingTranslationApiKeySaved)),
                    ),
                ],
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("btn-save-translation")
                            .cursor_pointer()
                            .px(px(14.0))
                            .py(px(7.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.accent)
                            .hover(|s| s.opacity(0.92))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_on_accent)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    let ep = this.endpoint_input.read(cx).text().trim().to_string();
                                    let model = this.model_input.read(cx).text().trim().to_string();
                                    let key = this.api_key_input.read(cx).text().trim().to_string();
                                    this.workspace.update(cx, |ws, cx| {
                                        let mut next = ws.settings.clone();
                                        next.translation.endpoint_url = ep;
                                        if !model.is_empty() {
                                            next.translation.model = model;
                                        }
                                        ws.apply_settings(next, false, cx);
                                        if !key.is_empty() {
                                            let _ = ws.service.save_translation_api_key(&key);
                                        }
                                    });
                                    this.api_key_input.update(cx, |i, cx| i.clear(window, cx));
                                    this.status_banner = Some((
                                        t(this.workspace.read(cx).locale, TextKey::ToastSaved)
                                            .into(),
                                        false,
                                    ));
                                    cx.notify();
                                }),
                            )
                            .child(t(locale, TextKey::SettingSave)),
                    )
                    .child(
                        div()
                            .id("btn-test-translation")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(12.0))
                            .py(px(7.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.chip_bg)
                            .border_1()
                            .border_color(if style.is_glass {
                                theme.settings_glass_rim.opacity(0.6)
                            } else {
                                theme.border
                            })
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let (svc, loc) = {
                                        let ws = this.workspace.read(cx);
                                        (ws.service.clone(), ws.locale)
                                    };
                                    cx.spawn(async move |view, cx| {
                                        let res = cx
                                            .background_executor()
                                            .spawn(
                                                async move { svc.test_translation_connection(loc) },
                                            )
                                            .await;
                                        let _ = view.update(cx, |this, cx| {
                                            match res {
                                                Ok(resp) => {
                                                    let msg = t_args(
                                                        loc,
                                                        TextKey::SettingTranslationTestOk,
                                                        &[("reply", &resp.translated_text)],
                                                    );
                                                    this.status_banner = Some((msg, false));
                                                }
                                                Err(err) => {
                                                    let msg = t_args(
                                                        loc,
                                                        TextKey::SettingTranslationTestFail,
                                                        &[("error", &err.to_string())],
                                                    );
                                                    this.status_banner = Some((msg, true));
                                                }
                                            }
                                            cx.notify();
                                        });
                                    })
                                    .detach();
                                }),
                            )
                            .child(icon(Icon::Globe, 12.5, theme.text_secondary))
                            .child(t(locale, TextKey::SettingTranslationTestBtn)),
                    ),
            )
            .into_any_element()
    }

    fn render_storage(
        &self,
        style: &SettingsVisualStyle,
        locale: ResolvedLocale,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = style.theme;
        let stats = self.workspace.read(cx).service.storage_stats().unwrap_or(
            snipark_storage::StorageStats {
                db_bytes: 0,
                attachments_bytes: 0,
                entry_count: 0,
                attachment_count: 0,
            },
        );

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(setting_card(
                style,
                vec![
                    stat_card_row(
                        theme,
                        t(locale, TextKey::SettingStorageEntryCount),
                        stats.entry_count.to_string(),
                    ),
                    stat_card_row(
                        theme,
                        t(locale, TextKey::SettingStorageDbSize),
                        format_bytes(stats.db_bytes),
                    ),
                    stat_card_row(
                        theme,
                        t(locale, TextKey::SettingStorageAttachSize),
                        format_bytes(stats.attachments_bytes),
                    ),
                ],
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("btn-vacuum-cache")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(12.0))
                            .py(px(7.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.chip_bg)
                            .border_1()
                            .border_color(if style.is_glass {
                                theme.settings_glass_rim.opacity(0.6)
                            } else {
                                theme.border
                            })
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let loc = this.workspace.read(cx).locale;
                                    if let Ok(cleaned) =
                                        this.workspace.read(cx).service.vacuum_and_clean()
                                    {
                                        this.status_banner = Some((
                                            format!(
                                                "{}: {}",
                                                t(loc, TextKey::SettingStorageCleanCache),
                                                format_bytes(cleaned)
                                            ),
                                            false,
                                        ));
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(icon(Icon::Refresh, 12.5, theme.text_secondary))
                            .child(t(locale, TextKey::SettingStorageCleanCache)),
                    )
                    .child(
                        div()
                            .id("btn-export-diag")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(14.0))
                            .py(px(7.0))
                            .rounded(px(RADIUS_ROW))
                            .bg(theme.accent)
                            .hover(|s| s.opacity(0.92))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_on_accent)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let (svc, dir, loc) = {
                                        let ws = this.workspace.read(cx);
                                        (ws.service.clone(), ws.data_dir.clone(), ws.locale)
                                    };
                                    if let Ok(report) = svc.export_diagnostic_report()
                                        && let Ok(json) = serde_json::to_string_pretty(&report)
                                    {
                                        let out = dir.join("snipark-diagnostics.json");
                                        if fs::write(&out, json).is_ok() {
                                            this.status_banner = Some((
                                                format!(
                                                    "{} ({})",
                                                    t(loc, TextKey::ToastExportedDiagnostics),
                                                    out.display()
                                                ),
                                                false,
                                            ));
                                            cx.notify();
                                        }
                                    }
                                }),
                            )
                            .child(icon(Icon::HardDrive, 12.5, theme.text_on_accent))
                            .child(t(locale, TextKey::SettingStorageExportDiag)),
                    ),
            )
            .into_any_element()
    }
}

impl Focusable for SettingsWindowView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_window_glass(window, cx);
        let (theme_mode, locale, glass, capture_excluded, has_mon_bg) = {
            let ws = self.workspace.read(cx);
            (
                ws.settings.theme,
                ws.locale,
                ws.settings.glass,
                ws.settings_capture_excluded,
                ws.settings_monitor_backdrop.is_some(),
            )
        };
        let theme = if glass.engine != GlassEngine::Solid
            && (self.window_glass_img.is_some() || capture_excluded || has_mon_bg)
        {
            if self.resolved_dark {
                ThemeTokens::dark()
            } else {
                ThemeTokens::light()
            }
        } else {
            ThemeTokens::resolve(theme_mode, window.appearance())
        };
        let style = self.visual_style(theme, glass, capture_excluded);
        let content = self.render_tab_content(&style, locale, cx);
        let banner = self.status_banner.clone();
        let window_glass_img = self.window_glass_img.clone();
        #[cfg(not(target_os = "macos"))]
        let is_window_active = window.is_window_active();

        let active_nav_idx = SettingsTab::ALL
            .iter()
            .position(|&tab| tab == self.active_tab)
            .unwrap_or(0);
        let measured_nav = {
            let rects = self.nav_rects.borrow();
            if rects.len() == SettingsTab::ALL.len() {
                rects.get(active_nav_idx).copied()
            } else {
                None
            }
        };
        let has_nav_slider = measured_nav.is_some();
        let nav_spring = if style.is_glass {
            SPRING_SLIDE_CAPSULE
        } else {
            SPRING_SOLID_SNAP
        };
        let nav_rects_store = self.nav_rects.clone();
        let is_glass = style.is_glass;
        let has_window_glass = is_glass && window_glass_img.is_some();

        let nav_items_col = div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .on_children_prepainted(move |bounds, window, _cx| {
                if bounds.is_empty() {
                    return;
                }
                let origin_y = bounds[0].origin.y.as_f32();
                let next: Vec<(f32, f32)> = bounds
                    .iter()
                    .map(|b| (b.origin.y.as_f32() - origin_y, b.size.height.as_f32()))
                    .collect();
                let changed = {
                    let prev = nav_rects_store.borrow();
                    prev.len() != next.len()
                        || prev
                            .iter()
                            .zip(next.iter())
                            .any(|(a, b)| (a.0 - b.0).abs() > 0.5 || (a.1 - b.1).abs() > 0.5)
                };
                if changed {
                    *nav_rects_store.borrow_mut() = next;
                    window.refresh();
                }
            })
            .children(SettingsTab::ALL.into_iter().map(|tab| {
                let active = self.active_tab == tab;
                div()
                    .id(gpui::SharedString::from(format!("stab-{tab:?}")))
                    .relative()
                    .cursor_pointer()
                    .h(px(34.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(9.0))
                    .rounded(px(9.0))
                    .bg(if active && !has_nav_slider {
                        theme.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| if active { s } else { s.bg(theme.row_hover_bg) })
                    .text_size(px(13.0))
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .text_color(if active {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.active_tab = tab;
                            if this.recording_command.take().is_some() {
                                this.workspace.read(cx).resume_global_hotkeys();
                            }
                            this.status_banner = None;
                            cx.notify();
                        }),
                    )
                    .child(tab_icon_badge(tab, 22.0, 13.0))
                    .child(div().truncate().child(t(locale, tab.title_key())))
            }));

        let nav_section = div()
            .relative()
            .mt(px(4.0))
            .flex()
            .flex_col()
            .when_some(measured_nav, |el, (target_y, target_h)| {
                let indicator = div()
                    .relative()
                    .size_full()
                    .rounded(px(9.0))
                    .bg(if is_glass {
                        theme.accent_soft
                    } else {
                        theme.row_selected_bg
                    })
                    .border_1()
                    .border_color(if is_glass {
                        theme.accent.opacity(0.24)
                    } else {
                        theme.divider
                    });
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .child(div().w_full().child(indicator).with_spring(
                            "settings-nav-h",
                            SpringAnimation::new(nav_spring).to(target_h.max(34.0)),
                            |el, h| el.h(px(h.max(28.0))),
                        ))
                        .with_spring(
                            "settings-nav-y",
                            SpringAnimation::new(nav_spring).to(target_y),
                            |el, y| el.top(px(y.max(0.0))),
                        ),
                )
            })
            .child(nav_items_col);

        let sidebar_top_bar = {
            let mut row = div()
                .w_full()
                .h(px(28.0))
                .flex_shrink_0()
                .flex()
                .items_center();

            #[cfg(not(target_os = "macos"))]
            {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .pl(px(if is_glass { 4.0 } else { 8.0 }))
                        .pr(px(6.0))
                        .child(render_mac_traffic_lights(
                            self.workspace.clone(),
                            theme,
                            is_window_active,
                        )),
                );
            }
            #[cfg(target_os = "macos")]
            {
                row = row.child(div().flex_shrink_0().w(px(68.0)).h(px(18.0)));
            }

            let drag_spacer = div()
                .flex_1()
                .h_full()
                .window_control_area(WindowControlArea::Drag);
            #[cfg(target_os = "macos")]
            let drag_spacer = drag_spacer.on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            });
            row.child(drag_spacer)
        };

        let version_subtitle = format!(
            "v{} · {}",
            env!("CARGO_PKG_VERSION"),
            t(locale, TextKey::SettingsTitle)
        );

        let brand_header = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(6.0))
            .pt(px(4.0))
            .pb(px(10.0))
            .window_control_area(WindowControlArea::Drag)
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(28.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x2563EB))
                    .flex()
                    .items_center()
                    .justify_center()
                    .shadow(vec![
                        BoxShadow::new(px(0.0), px(2.0), rgba(0x2563EB55).into())
                            .blur_radius(px(6.0)),
                    ])
                    .child(icon(Icon::Clipboard, 15.0, gpui::white())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .line_height(px(17.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.text_primary)
                            .truncate()
                            .child(t(locale, TextKey::AppName)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .line_height(px(14.0))
                            .text_color(theme.text_tertiary)
                            .truncate()
                            .child(version_subtitle),
                    ),
            );
        #[cfg(target_os = "macos")]
        let brand_header = brand_header.on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        });

        let sidebar_inner = div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(px(10.0))
            .pt(px(if is_glass { 8.0 } else { 10.0 }))
            .pb(px(12.0))
            .when(is_glass, |el| {
                el.rounded(px(14.0))
                    .bg(theme.settings_glass_sidebar_bg)
                    .border_1()
                    .border_color(theme.settings_glass_rim)
                    .shadow(theme.control_lift_shadow())
            })
            .when(!is_glass, |el| {
                el.bg(theme.solid_sidebar_bg)
                    .border_r_1()
                    .border_color(theme.divider)
            })
            .child(sidebar_top_bar)
            .child(brand_header)
            .child(nav_section);

        let sidebar_slot = if is_glass {
            div()
                .relative()
                .flex_shrink_0()
                .w(px(220.0))
                .h_full()
                .pl(px(10.0))
                .py(px(10.0))
                .child(sidebar_inner)
        } else {
            div()
                .relative()
                .flex_shrink_0()
                .w(px(220.0))
                .h_full()
                .child(sidebar_inner)
        };

        let content_header = div()
            .w_full()
            .h(px(52.0))
            .flex_shrink_0()
            .px(px(24.0))
            .border_b_1()
            .border_color(theme.divider)
            .flex()
            .items_center()
            .gap(px(10.0))
            .window_control_area(WindowControlArea::Drag)
            .child(tab_icon_badge(self.active_tab, 24.0, 13.5))
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.text_primary)
                    .child(t(locale, self.active_tab.title_key())),
            );
        #[cfg(target_os = "macos")]
        let content_header = content_header.on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        });

        let rounded_apron = cfg!(target_os = "windows") && !window.is_maximized();
        let card_bg = if !is_glass {
            theme.solid_panel_bg
        } else if has_window_glass {
            gpui::transparent_black()
        } else {
            theme.settings_glass_bg
        };

        let window_card = div()
            .relative()
            .size_full()
            .flex()
            .bg(card_bg)
            .text_color(theme.text_primary)
            .when(rounded_apron, |el| el.rounded(px(18.0)).overflow_hidden())
            .when(rounded_apron && (!is_glass || !has_window_glass), |el| {
                el.border_1()
                    .border_color(if is_glass {
                        theme.settings_glass_rim
                    } else {
                        theme.border
                    })
                    .shadow(theme.popover_shadow())
            })
            .when(rounded_apron && is_glass && has_window_glass, |el| {
                el.border_1().border_color(theme.settings_glass_rim)
            })
            // macOS 26 Tahoe floating frosted sidebar (or docked Solid sidebar)
            .child(sidebar_slot)
            // Right content workspace with 52px frameless draggable header
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(content_header)
                    .child(
                        div()
                            .id("settings-content-scroll")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(16.0))
                            .px(px(24.0))
                            .pt(px(16.0))
                            .pb(px(24.0))
                            .when_some(banner, |el, (msg, is_err)| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .px(px(12.0))
                                        .py(px(9.0))
                                        .rounded(px(RADIUS_ROW))
                                        .bg(if is_err {
                                            theme.danger_soft
                                        } else {
                                            theme.success_soft
                                        })
                                        .border_1()
                                        .border_color(if is_err {
                                            theme.danger.opacity(0.25)
                                        } else {
                                            theme.success.opacity(0.25)
                                        })
                                        .child(icon(
                                            if is_err {
                                                Icon::AlertTriangle
                                            } else {
                                                Icon::Check
                                            },
                                            13.5,
                                            if is_err { theme.danger } else { theme.success },
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .w_full()
                                                .text_size(px(12.0))
                                                .line_height(px(17.0))
                                                .text_color(if is_err {
                                                    theme.danger
                                                } else {
                                                    theme.success
                                                })
                                                .child(msg),
                                        ),
                                )
                            })
                            .child(
                                div().w_full().min_w_0().child(content).with_animation(
                                    gpui::SharedString::from(format!(
                                        "settings-tab-{:?}",
                                        self.active_tab
                                    )),
                                    Animation::new(Duration::from_millis(120))
                                        .with_easing(ease_out_quint()),
                                    |el, delta| {
                                        el.opacity(0.35 + 0.65 * delta).mt(px((1.0 - delta) * 4.0))
                                    },
                                ),
                            ),
                    ),
            );

        div()
            .id("snipark-settings-window")
            .relative()
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(gpui::transparent_black())
            .when(rounded_apron, |el| el.p(px(GLASS_SHADOW_PAD)))
            .on_action(cx.listener(Self::on_dismiss_action))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(Self::handle_pointer_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.finish_pointer_drag(window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.finish_pointer_drag(window, cx);
                }),
            )
            // Real-time frosted+refracted Liquid Glass canvas (covers shadow apron + 18px rounded card)
            .when_some(window_glass_img.filter(|_| is_glass), |el, bg_img| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(img(bg_img).size_full().object_fit(ObjectFit::Fill)),
                )
            })
            .child(window_card)
    }
}

#[cfg(not(target_os = "macos"))]
fn render_mac_traffic_lights(
    workspace: Entity<AppConfigStore>,
    theme: ThemeTokens,
    window_active: bool,
) -> AnyElement {
    let inactive_dot = if theme.is_dark {
        rgba(0xFFFFFF2E)
    } else {
        rgba(0x0F172A24)
    };
    let inactive_border = if theme.is_dark {
        rgba(0xFFFFFF20)
    } else {
        rgba(0x0F172A18)
    };

    let close_ws = workspace;
    div()
        .group("mac-traffic-lights")
        .flex()
        .items_center()
        .gap(px(8.0))
        // Red Close dot
        .child(
            div()
                .id("mac-dot-close")
                .cursor_pointer()
                .size(px(12.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if window_active {
                    rgb(0xFF5F57)
                } else {
                    inactive_dot
                })
                .border_1()
                .border_color(if window_active {
                    rgba(0xE0443E88)
                } else {
                    inactive_border
                })
                .group_hover("mac-traffic-lights", |s| {
                    s.bg(rgb(0xFF5F57)).border_color(rgba(0xE0443E99))
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cleanup_settings_window_closed(&close_ws, true, cx);
                    window.remove_window();
                })
                .child(
                    div()
                        .opacity(0.0)
                        .group_hover("mac-traffic-lights", |s| s.opacity(1.0))
                        .child(icon(Icon::Close, 7.5, rgba(0x520000D8).into())),
                ),
        )
        // Yellow Minimize dot
        .child(
            div()
                .id("mac-dot-min")
                .cursor_pointer()
                .size(px(12.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if window_active {
                    rgb(0xFEBC2E)
                } else {
                    inactive_dot
                })
                .border_1()
                .border_color(if window_active {
                    rgba(0xD89E2488)
                } else {
                    inactive_border
                })
                .group_hover("mac-traffic-lights", |s| {
                    s.bg(rgb(0xFEBC2E)).border_color(rgba(0xD89E2499))
                })
                .on_mouse_down(MouseButton::Left, |_, window, _| {
                    window.minimize_window();
                })
                .child(
                    div()
                        .opacity(0.0)
                        .group_hover("mac-traffic-lights", |s| s.opacity(1.0))
                        .w(px(6.5))
                        .h(px(1.5))
                        .rounded_full()
                        .bg(rgba(0x6B4200D8)),
                ),
        )
        // Green Maximize / Restore dot
        .child(
            div()
                .id("mac-dot-max")
                .cursor_pointer()
                .size(px(12.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if window_active {
                    rgb(0x28C840)
                } else {
                    inactive_dot
                })
                .border_1()
                .border_color(if window_active {
                    rgba(0x1AAB2988)
                } else {
                    inactive_border
                })
                .group_hover("mac-traffic-lights", |s| {
                    s.bg(rgb(0x28C840)).border_color(rgba(0x1AAB2999))
                })
                .on_mouse_down(MouseButton::Left, |_, window, _| {
                    let toggled = raw_window_handle::HasWindowHandle::window_handle(window)
                        .ok()
                        .is_some_and(|raw| toggle_window_maximize(raw.as_raw()));
                    if !toggled {
                        window.zoom_window();
                    }
                })
                .child(
                    div()
                        .opacity(0.0)
                        .group_hover("mac-traffic-lights", |s| s.opacity(1.0))
                        .child(icon(Icon::Plus, 7.5, rgba(0x004D0AD8).into())),
                ),
        )
        .into_any_element()
}

fn section_label(theme: ThemeTokens, label: &'static str) -> AnyElement {
    div()
        .px(px(4.0))
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(theme.text_tertiary)
        .child(label)
        .into_any_element()
}

/// Grouped setting card with inset `16px` hairline dividers between rows (never nested).
/// Uses `overflow_visible` so dragged Snell's-law refraction droplets breathe cleanly beyond card edges.
fn setting_card(style: &SettingsVisualStyle, rows: Vec<AnyElement>) -> AnyElement {
    let theme = style.theme;
    let mut container = div()
        .w_full()
        .min_w_0()
        .rounded(px(RADIUS_CARD))
        .bg(if style.is_glass {
            theme.settings_glass_card_bg
        } else {
            theme.solid_card_bg
        })
        .border_1()
        .border_color(if style.is_glass {
            theme.settings_glass_rim
        } else {
            theme.border
        })
        .when(style.is_glass, |el| el.shadow(theme.control_lift_shadow()))
        .flex()
        .flex_col();

    for (idx, row) in rows.into_iter().enumerate() {
        if idx > 0 {
            container = container.child(
                div()
                    .w_full()
                    .px(px(16.0))
                    .child(div().h(px(1.0)).w_full().bg(theme.divider)),
            );
        }
        container = container.child(row);
    }
    container.into_any_element()
}

fn card_control_row(
    theme: ThemeTokens,
    label: &'static str,
    control: impl IntoElement,
) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(12.0))
        .child(
            div()
                .min_w_0()
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .child(label),
        )
        .child(control)
        .into_any_element()
}

/// Apple macOS 26 / iOS 26 fixed-height press-drag-release Liquid Glass segmented control.
/// Track is strictly locked to `34px` (`p(3px)`, single-row `28px` items, resting pill `top(0) h(28px)`).
/// In Glass mode on Windows (both real-time penetration ON and OFF), pressing/dragging captures the
/// pill-free track pixels once via `capture_own_window_region_rgba` and renders the real
/// Snell's-law refraction droplet ON TOP of the text (edge bending + RGB dispersion + config-driven
/// Apple convex `dome_mag`); macOS/Linux fall back to the behind-text translucent glass capsule.
fn segmented_control(
    control_id: &'static str,
    style: &SettingsVisualStyle,
    choices: Vec<SegmentChoice>,
) -> AnyElement {
    let theme = style.theme;
    let is_glass = style.is_glass;
    let glass = style.glass;
    let capture_excluded = style.capture_excluded;
    let item_count = choices.len();
    let active_idx = choices.iter().position(|c| c.active);

    struct SegDragRender {
        center_x: f32,
        pill_w: f32,
        lens: Option<Arc<RenderImage>>,
        has_strip: bool,
    }
    let (active_seg_drag, hide_rest_pill): (Option<SegDragRender>, bool) = {
        let mut ctrl = style.drag.borrow_mut();
        match ctrl.active.as_mut() {
            Some(ActiveControlDrag::Segment(seg)) if seg.control_id == control_id => {
                let hide = is_glass && (seg.strip_capture_pending || seg.strip.is_some());
                let lens_w = (seg.pill_w + 10.0).max(38.0);
                let has_strip = seg.strip.is_some();
                let lens_img = if is_glass && !seg.strip_capture_pending {
                    let strip_cx = seg.center_x + SEG_TRACK_PAD + SEG_STRIP_PAD;
                    let strip_cy = SEG_STRIP_PAD + SEG_TRACK_H * 0.5;
                    let key = (
                        (strip_cx * 2.0).round() as i32,
                        (lens_w * 2.0).round() as i32,
                        has_strip,
                        theme.is_dark,
                        glass,
                    );
                    if seg.lens_key != Some(key) {
                        seg.lens_img = synthesize_segmented_lens_droplet(
                            seg.strip.as_ref(),
                            seg.strip_w,
                            seg.strip_h,
                            strip_cx,
                            strip_cy,
                            lens_w,
                            SEG_LENS_H,
                            theme.is_dark,
                            None,
                            &glass,
                        );
                        seg.lens_key = Some(key);
                    }
                    seg.lens_img.clone()
                } else {
                    None
                };
                (
                    Some(SegDragRender {
                        center_x: seg.center_x,
                        pill_w: seg.pill_w,
                        lens: lens_img,
                        has_strip,
                    }),
                    hide,
                )
            }
            _ => (None, false),
        }
    };
    let is_dragging = active_seg_drag.is_some();
    let highlighted_idx = {
        let ctrl = style.drag.borrow();
        match ctrl.active.as_ref() {
            Some(ActiveControlDrag::Segment(seg)) if seg.control_id == control_id => {
                Some(seg.hover_idx)
            }
            _ => active_idx,
        }
    };

    let measured_row: Option<Vec<(f32, f32)>> = {
        let map = style.segment_rects.borrow();
        map.get(control_id).and_then(|rects| {
            if rects.len() != item_count || rects.is_empty() {
                return None;
            }
            Some(rects.clone())
        })
    };

    let measured_active = active_seg_drag
        .as_ref()
        .map(|s| ((s.center_x - s.pill_w * 0.5).max(0.0), s.pill_w))
        .or_else(|| {
            measured_row
                .as_ref()
                .and_then(|rects| active_idx.and_then(|idx| rects.get(idx).copied()))
        });

    let has_slider = measured_active.is_some();
    let spring_cfg = if is_glass {
        SPRING_SLIDE_CAPSULE
    } else {
        SPRING_SOLID_SNAP
    };
    let press_spring = if is_glass {
        SPRING_GLASS_PRESS
    } else {
        SPRING_SOLID_SNAP
    };
    let rest_pill_bg = if !is_glass {
        theme.solid_card_bg
    } else if theme.is_dark {
        rgba(0xFFFFFF26).into()
    } else {
        rgba(0xFFFFFFEE).into()
    };
    let rest_pill_rim = if !is_glass {
        theme.divider
    } else if theme.is_dark {
        rgba(0xFFFFFF2C).into()
    } else {
        rgba(0x0F172A12).into()
    };
    let track_bg = if !is_glass {
        theme.input_bg
    } else if theme.is_dark {
        rgba(0x00000057).into()
    } else {
        rgba(0x0F172A12).into()
    };

    let rects_store = style.segment_rects.clone();
    let drag_store_prepaint = style.drag.clone();
    let key_owned = control_id.to_string();

    let all_commits: Vec<SegmentClickHandler> =
        choices.iter().map(|c| c.on_select.clone()).collect();
    let drag_for_choices = style.drag.clone();
    let row_for_choices = measured_row.clone();

    let items_row = div()
        .relative()
        .h(px(SEG_ITEM_H))
        .flex()
        .items_center()
        .gap(px(2.0))
        .on_children_prepainted(move |bounds, window, _cx| {
            if bounds.is_empty() {
                return;
            }
            let origin_x = bounds[0].origin.x.as_f32();
            let origin_y = bounds[0].origin.y.as_f32();
            let total_w = bounds
                .last()
                .map(|b| (b.origin.x.as_f32() + b.size.width.as_f32()) - origin_x)
                .unwrap_or(0.0);
            drag_store_prepaint.borrow_mut().segment_tracks.insert(
                control_id,
                SegmentTrackGeometry {
                    items_origin_x: origin_x,
                    items_origin_y: origin_y,
                    items_width: total_w,
                },
            );
            let next: Vec<(f32, f32)> = bounds
                .iter()
                .map(|b| (b.origin.x.as_f32() - origin_x, b.size.width.as_f32()))
                .collect();
            let changed = {
                let map = rects_store.borrow();
                map.get(&key_owned).is_none_or(|prev| {
                    prev.len() != next.len()
                        || prev
                            .iter()
                            .zip(next.iter())
                            .any(|(a, b)| (a.0 - b.0).abs() > 0.5 || (a.1 - b.1).abs() > 0.5)
                })
            };
            if changed {
                rects_store.borrow_mut().insert(key_owned.clone(), next);
                window.refresh();
            }
        })
        .children(choices.into_iter().enumerate().map(move |(idx, choice)| {
            let active = highlighted_idx == Some(idx);
            let on_click = choice.on_select;
            let commits_clone = all_commits.clone();
            let drag_c = drag_for_choices.clone();
            let rects_opt = row_for_choices.clone();
            div()
                .id(gpui::SharedString::from(choice.id))
                .relative()
                .cursor_pointer()
                .h(px(SEG_ITEM_H))
                .px(px(11.0))
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .when(is_glass, |el| el.rounded_full())
                .when(!is_glass, |el| el.rounded(px(6.0)))
                .bg(if active && !has_slider && !hide_rest_pill {
                    rest_pill_bg
                } else {
                    gpui::transparent_black()
                })
                .when(active && !has_slider && !hide_rest_pill, |el| {
                    el.shadow(theme.control_lift_shadow())
                })
                .hover(|s| {
                    if active || is_dragging {
                        s
                    } else {
                        s.bg(theme.row_hover_bg)
                    }
                })
                .text_size(px(12.0))
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(if active {
                    theme.text_primary
                } else {
                    theme.text_secondary
                })
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if let Some(rects) = rects_opt.as_ref()
                        && let Some(&(rx, rw)) = rects.get(idx)
                    {
                        let center_x = rx + rw * 0.5;
                        let mut ctrl = drag_c.borrow_mut();
                        ctrl.next_drag_epoch = ctrl.next_drag_epoch.wrapping_add(1);
                        let drag_epoch = ctrl.next_drag_epoch;
                        let geom = ctrl.segment_tracks.get(control_id).copied();
                        let items_origin_x = geom
                            .map(|g| g.items_origin_x)
                            .unwrap_or_else(|| ev.position.x.as_f32() - center_x);
                        let items_origin_y = geom
                            .map(|g| g.items_origin_y)
                            .unwrap_or_else(|| ev.position.y.as_f32() - SEG_ITEM_H * 0.5);
                        let items_width = geom
                            .map(|g| g.items_width)
                            .unwrap_or_else(|| rects.last().map(|(lx, lw)| lx + lw).unwrap_or(rw));
                        let needs_capture = is_glass && cfg!(target_os = "windows");
                        let strip_w = items_width + SEG_TRACK_PAD * 2.0 + SEG_STRIP_PAD * 2.0;
                        let strip_h = SEG_TRACK_H + SEG_STRIP_PAD * 2.0;

                        ctrl.active = Some(ActiveControlDrag::Segment(ActiveSegmentDrag {
                            control_id,
                            drag_epoch,
                            items_origin_x,
                            rects: rects.clone(),
                            initial_idx: idx,
                            hover_idx: idx,
                            center_x,
                            pill_w: rw,
                            start_x: ev.position.x.as_f32(),
                            moved: false,
                            commits: commits_clone.clone(),
                            strip_capture_pending: needs_capture,
                            strip: None,
                            strip_w,
                            strip_h,
                            lens_key: None,
                            lens_img: None,
                        }));
                        drop(ctrl);

                        if needs_capture {
                            let drag_cap = drag_c.clone();
                            let strip_win_x = items_origin_x - SEG_TRACK_PAD - SEG_STRIP_PAD;
                            let strip_win_y = items_origin_y - SEG_TRACK_PAD - SEG_STRIP_PAD;
                            // Wait 1 present cycle so Frame 1 hides the resting pill cleanly before
                            // capture_own_window_region_rgba grabs the track pixels.
                            window.on_next_frame(move |window, _| {
                                let drag_cap2 = drag_cap.clone();
                                window.on_next_frame(move |window, _| {
                                    let still_active = {
                                        let ctrl = drag_cap2.borrow();
                                        matches!(
                                            &ctrl.active,
                                            Some(ActiveControlDrag::Segment(s))
                                                if s.drag_epoch == drag_epoch
                                        )
                                    };
                                    if !still_active {
                                        return;
                                    }
                                    let strip_rect =
                                        Rect::new(strip_win_x, strip_win_y, strip_w, strip_h);
                                    let captured =
                                        raw_window_handle::HasWindowHandle::window_handle(window)
                                            .ok()
                                            .and_then(|raw| {
                                                capture_own_window_region_rgba(
                                                    raw.as_raw(),
                                                    0.0,
                                                    window.scale_factor(),
                                                    capture_excluded,
                                                    Some(strip_rect),
                                                )
                                            });
                                    if let Ok(mut ctrl) = drag_cap2.try_borrow_mut()
                                        && let Some(ActiveControlDrag::Segment(s)) =
                                            ctrl.active.as_mut()
                                        && s.drag_epoch == drag_epoch
                                    {
                                        s.strip = captured;
                                        s.strip_capture_pending = false;
                                        s.lens_key = None;
                                    }
                                    window.refresh();
                                });
                            });
                        }
                        window.refresh();
                    } else {
                        let cb = on_click.clone();
                        cx.defer(move |cx| cb(cx));
                    }
                })
                .child(choice.label)
        }));

    let playback = if is_dragging {
        SpringPlayback::Completed
    } else {
        SpringPlayback::Running
    };
    let lens_overlay = active_seg_drag.and_then(|s| {
        s.lens.map(|lens_arc| {
            (
                s.center_x,
                (s.pill_w + 10.0).max(38.0),
                lens_arc,
                s.has_strip,
            )
        })
    });
    let fallback_capsule = lens_overlay.as_ref().filter(|l| !l.3).cloned();
    let top_snell_lens = lens_overlay.filter(|l| l.3);

    div()
        .relative()
        .flex_shrink_0()
        .h(px(SEG_TRACK_H))
        .p(px(SEG_TRACK_PAD))
        .when(is_glass, |el| el.rounded_full())
        .when(!is_glass, |el| el.rounded(px(9.0)))
        .bg(track_bg)
        .child(
            div()
                .relative()
                .h(px(SEG_ITEM_H))
                .flex()
                .items_center()
                // Resting pearl capsule (hidden immediately during Windows strip capture & Snell drag)
                .when_some(measured_active, |el, (target_x, target_w)| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(0.0))
                            .h(px(SEG_ITEM_H))
                            .opacity(if hide_rest_pill { 0.0 } else { 1.0 })
                            .child(
                                div()
                                    .h(px(SEG_ITEM_H))
                                    .child({
                                        let base_pill = div()
                                            .size_full()
                                            .when(is_glass, |p| p.rounded_full())
                                            .when(!is_glass, |p| p.rounded(px(6.0)))
                                            .bg(rest_pill_bg)
                                            .border_1()
                                            .border_color(if is_dragging && !is_glass {
                                                theme.accent.opacity(0.45)
                                            } else {
                                                rest_pill_rim
                                            })
                                            .shadow(theme.control_lift_shadow());
                                        if hide_rest_pill {
                                            base_pill.into_any_element()
                                        } else {
                                            base_pill
                                                .with_spring(
                                                    gpui::SharedString::from(format!(
                                                        "seg-swell-{control_id}"
                                                    )),
                                                    SpringAnimation::new(press_spring).to(
                                                        if is_dragging && is_glass {
                                                            1.0
                                                        } else {
                                                            0.0
                                                        },
                                                    ),
                                                    |el, p| {
                                                        let dx = p * 3.0;
                                                        let dy = p * 2.0;
                                                        let op = (1.0 - p * 1.35).clamp(0.0, 1.0);
                                                        el.mt(px(-dy))
                                                            .mb(px(-dy))
                                                            .ml(px(-dx))
                                                            .mr(px(-dx))
                                                            .opacity(op)
                                                    },
                                                )
                                                .into_any_element()
                                        }
                                    })
                                    .with_spring(
                                        gpui::SharedString::from(format!("seg-w-{control_id}")),
                                        SpringAnimation::new(spring_cfg)
                                            .to(target_w.max(24.0))
                                            .playback(playback),
                                        |el, w| el.w(px(w.max(20.0))),
                                    ),
                            )
                            .with_spring(
                                gpui::SharedString::from(format!("seg-x-{control_id}")),
                                SpringAnimation::new(spring_cfg)
                                    .to(target_x)
                                    .playback(playback),
                                |el, x| el.left(px(x.max(0.0))),
                            ),
                    )
                })
                // Fallback behind-text capsule (macOS/Linux without own-window capture)
                .when_some(fallback_capsule, |el, (cx_pos, lens_w, lens_arc, _)| {
                    let left_px = cx_pos - lens_w * 0.5;
                    let top_px = (SEG_ITEM_H - SEG_LENS_H) * 0.5;
                    el.child(
                        div()
                            .absolute()
                            .left(px(left_px))
                            .top(px(top_px))
                            .w(px(lens_w))
                            .h(px(SEG_LENS_H))
                            .child(
                                div()
                                    .absolute()
                                    .left(px(-LENS_SHADOW_PAD))
                                    .right(px(-LENS_SHADOW_PAD))
                                    .top(px(-LENS_SHADOW_PAD))
                                    .bottom(px(-LENS_SHADOW_PAD))
                                    .child(img(lens_arc).size_full().object_fit(ObjectFit::Fill)),
                            )
                            .with_spring(
                                gpui::SharedString::from(format!("seg-capsule-pop-{control_id}")),
                                SpringAnimation::new(SPRING_GLASS_PRESS).to(1.0).from(0.0),
                                move |el, p| {
                                    let swell_x = (1.0 - p) * -4.0;
                                    let swell_y = (1.0 - p) * -3.0;
                                    el.left(px(left_px - swell_x))
                                        .top(px(top_px - swell_y))
                                        .w(px((lens_w + swell_x * 2.0).max(20.0)))
                                        .h(px((SEG_LENS_H + swell_y * 2.0).max(20.0)))
                                        .opacity((p * 1.9).clamp(0.0, 1.0))
                                },
                            ),
                    )
                })
                // Single-layer razor-sharp 1.0x text labels
                .child(items_row)
                // Real Snell's-law refraction droplet ON TOP of text (Windows penetration ON/OFF)
                .when_some(top_snell_lens, |el, (cx_pos, lens_w, lens_arc, _)| {
                    let left_px = cx_pos - lens_w * 0.5;
                    let top_px = (SEG_ITEM_H - SEG_LENS_H) * 0.5;
                    el.child(
                        div()
                            .absolute()
                            .left(px(left_px))
                            .top(px(top_px))
                            .w(px(lens_w))
                            .h(px(SEG_LENS_H))
                            .child(
                                div()
                                    .absolute()
                                    .left(px(-LENS_SHADOW_PAD))
                                    .right(px(-LENS_SHADOW_PAD))
                                    .top(px(-LENS_SHADOW_PAD))
                                    .bottom(px(-LENS_SHADOW_PAD))
                                    .child(img(lens_arc).size_full().object_fit(ObjectFit::Fill)),
                            )
                            .with_spring(
                                gpui::SharedString::from(format!("seg-snell-pop-{control_id}")),
                                SpringAnimation::new(SPRING_GLASS_PRESS).to(1.0).from(0.0),
                                move |el, p| {
                                    let swell_x = (1.0 - p) * -2.5;
                                    let swell_y = (1.0 - p) * -2.0;
                                    el.left(px(left_px - swell_x))
                                        .top(px(top_px - swell_y))
                                        .w(px((lens_w + swell_x * 2.0).max(20.0)))
                                        .h(px((SEG_LENS_H + swell_y * 2.0).max(20.0)))
                                        .opacity((p * 2.2).clamp(0.0, 1.0))
                                },
                            ),
                    )
                }),
        )
        .into_any_element()
}

fn radio_card_row(
    id: String,
    label: &'static str,
    active: bool,
    theme: ThemeTokens,
    on_click: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    let on_click_rc = Rc::new(on_click);
    div()
        .id(gpui::SharedString::from(id))
        .w_full()
        .min_w_0()
        .cursor_pointer()
        .rounded(px(RADIUS_CARD))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(12.0))
        .bg(if active {
            theme.row_selected_bg.opacity(0.65)
        } else {
            gpui::transparent_black()
        })
        .hover(|s| if active { s } else { s.bg(theme.row_hover_bg) })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let cb = on_click_rc.clone();
            cx.defer(move |cx| cb(cx));
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .w_full()
                .text_size(px(13.0))
                .font_weight(if active {
                    gpui::FontWeight::MEDIUM
                } else {
                    gpui::FontWeight::NORMAL
                })
                .text_color(theme.text_primary)
                .child(label),
        )
        .child(
            div()
                .flex_shrink_0()
                .size(px(18.0))
                .rounded_full()
                .bg(if active {
                    theme.accent
                } else {
                    gpui::transparent_black()
                })
                .border_1()
                .border_color(if active { theme.accent } else { theme.border })
                .flex()
                .items_center()
                .justify_center()
                .when(active, |el| {
                    el.child(icon(Icon::Check, 11.0, theme.text_on_accent))
                }),
        )
        .into_any_element()
}

/// Apple iOS 26 / macOS 26 interactive press-drag-release Liquid Glass toggle switch.
/// Track is `52×28px` (Glass) / `42×24px` (Solid); at rest renders a 100% opaque pearl capsule
/// (`28×22px` at `top(3px)`) so the track never bleeds through. On press/drag in Glass mode,
/// hides the resting thumb and renders a real Snell's-law magnifying & track-bending droplet
/// ON TOP of the track at exact `top(1px - LENS_SHADOW_PAD)`.
fn toggle_card_row(
    id: &'static str,
    label: &'static str,
    description: Option<&'static str>,
    checked: bool,
    style: &SettingsVisualStyle,
    on_toggle: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    let theme = style.theme;
    let is_glass = style.is_glass;
    let glass = style.glass;
    let spring_id = gpui::SharedString::from(format!("switch-knob-{id}"));
    let on_toggle_rc: ToggleClickHandler = Rc::new(on_toggle);

    let active_drag: Option<(f32, Option<Arc<RenderImage>>)> = {
        let mut ctrl = style.drag.borrow_mut();
        match ctrl.active.as_mut() {
            Some(ActiveControlDrag::Toggle(t)) if t.id == id => {
                let lens_img = if is_glass {
                    let key = ((t.current_t * 100.0).round() as i32, theme.is_dark, glass);
                    if t.lens_key != Some(key) {
                        t.lens_img = synthesize_switch_lens_droplet(
                            SWITCH_GLASS_W,
                            SWITCH_GLASS_H,
                            t.current_t,
                            SWITCH_GLASS_LENS_W,
                            SWITCH_GLASS_LENS_H,
                            theme.is_dark,
                            &glass,
                        );
                        t.lens_key = Some(key);
                    }
                    t.lens_img.clone()
                } else {
                    None
                };
                Some((t.current_t, lens_img))
            }
            _ => None,
        }
    };
    let is_dragging = active_drag.is_some();
    let live_t = active_drag
        .as_ref()
        .map(|(t, _)| *t)
        .unwrap_or(if checked { 1.0 } else { 0.0 });
    let visual_checked = if is_dragging { live_t >= 0.5 } else { checked };
    let playback = if is_dragging {
        SpringPlayback::Completed
    } else {
        SpringPlayback::Running
    };

    let switch_track = if is_glass {
        let target_x = live_t.clamp(0.0, 1.0) * SWITCH_GLASS_TRAVEL;
        let lens_img = active_drag.and_then(|(_, img_arc)| img_arc);
        let lens_center_x = SWITCH_GLASS_CENTER_BASE + live_t * SWITCH_GLASS_TRAVEL;
        let lens_left_px = lens_center_x - SWITCH_GLASS_LENS_W * 0.5 - LENS_SHADOW_PAD;
        let lens_top_px = 1.0 - LENS_SHADOW_PAD;
        let lens_full_w = SWITCH_GLASS_LENS_W + LENS_SHADOW_PAD * 2.0;
        let lens_full_h = SWITCH_GLASS_LENS_H + LENS_SHADOW_PAD * 2.0;
        let thumb_swell_id = gpui::SharedString::from(format!("switch-swell-{id}"));
        let lens_pop_id = gpui::SharedString::from(format!("switch-lens-pop-{id}"));

        div()
            .flex_shrink_0()
            .relative()
            .w(px(SWITCH_GLASS_W))
            .h(px(SWITCH_GLASS_H))
            .rounded_full()
            .bg(if visual_checked {
                theme.accent
            } else {
                theme.toggle_track_off
            })
            // Crisp 100% opaque pearl resting thumb with Q弹 press-swell & elastic release rebound
            .child(
                div()
                    .absolute()
                    .top(px(SWITCH_GLASS_THUMB_TOP))
                    .w(px(SWITCH_GLASS_THUMB_W))
                    .h(px(SWITCH_GLASS_THUMB_H))
                    .child(
                        div()
                            .size_full()
                            .rounded_full()
                            .bg(rgb(0xFFFFFF))
                            .border_1()
                            .border_color(rgba(0x0F172A18))
                            .shadow(theme.control_lift_shadow())
                            .with_spring(
                                thumb_swell_id,
                                SpringAnimation::new(SPRING_GLASS_PRESS).to(if is_dragging {
                                    1.0
                                } else {
                                    0.0
                                }),
                                |el, p| {
                                    let dx = p * 3.5;
                                    let dy = p * 2.2;
                                    el.mt(px(-dy))
                                        .mb(px(-dy))
                                        .ml(px(-dx))
                                        .mr(px(-dx))
                                        .opacity((1.0 - p * 1.45).clamp(0.0, 1.0))
                                },
                            ),
                    )
                    .with_spring(
                        spring_id,
                        SpringAnimation::new(SPRING_TOGGLE_THUMB)
                            .to(target_x)
                            .playback(playback),
                        |el, x| el.left(px(3.0 + x.clamp(0.0, SWITCH_GLASS_TRAVEL))),
                    ),
            )
            // LAST child (ON TOP of track): real Snell's-law magnifying & track-bending droplet!
            .when_some(lens_img, |el, lens_arc| {
                el.child(
                    div()
                        .absolute()
                        .left(px(lens_left_px))
                        .top(px(lens_top_px))
                        .w(px(lens_full_w))
                        .h(px(lens_full_h))
                        .child(img(lens_arc).size_full().object_fit(ObjectFit::Fill))
                        .with_spring(
                            lens_pop_id,
                            SpringAnimation::new(SPRING_GLASS_PRESS).to(1.0).from(0.0),
                            move |el, p| {
                                let dx = (1.0 - p) * -4.5;
                                let dy = (1.0 - p) * -3.5;
                                el.left(px(lens_left_px - dx))
                                    .top(px(lens_top_px - dy))
                                    .w(px((lens_full_w + dx * 2.0).max(16.0)))
                                    .h(px((lens_full_h + dy * 2.0).max(16.0)))
                                    .opacity((p * 1.9).clamp(0.0, 1.0))
                            },
                        ),
                )
            })
    } else {
        let target_x = live_t.clamp(0.0, 1.0) * SWITCH_SOLID_TRAVEL;
        div()
            .flex_shrink_0()
            .relative()
            .w(px(SWITCH_SOLID_W))
            .h(px(SWITCH_SOLID_H))
            .rounded_full()
            .bg(if visual_checked {
                theme.accent
            } else {
                theme.toggle_track_off
            })
            .child(
                div()
                    .absolute()
                    .top(px(2.0))
                    .w(px(SWITCH_SOLID_THUMB_W))
                    .h(px(SWITCH_SOLID_THUMB_H))
                    .rounded_full()
                    .bg(gpui::white())
                    .shadow(theme.control_lift_shadow())
                    .with_spring(
                        spring_id,
                        SpringAnimation::new(SPRING_SOLID_SNAP)
                            .to(target_x)
                            .playback(playback),
                        |el, x| el.left(px(2.0 + x.clamp(0.0, SWITCH_SOLID_TRAVEL))),
                    ),
            )
    };

    let drag_prepaint = style.drag.clone();
    let drag_down = style.drag.clone();
    let track_wrapper = div()
        .flex_shrink_0()
        .on_children_prepainted(move |bounds, _, _| {
            if let Some(b) = bounds.first() {
                drag_prepaint
                    .borrow_mut()
                    .toggle_tracks
                    .insert(id, (b.origin.x.as_f32(), b.size.width.as_f32()));
            }
        })
        .child(switch_track);

    div()
        .id(id)
        .w_full()
        .min_w_0()
        .cursor_pointer()
        .rounded(px(RADIUS_CARD))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .px(px(16.0))
        .py(px(12.0))
        .hover(|s| s.bg(theme.row_hover_bg))
        .on_mouse_down(MouseButton::Left, move |ev, window, _| {
            let px_x = ev.position.x.as_f32();
            let mut ctrl = drag_down.borrow_mut();
            let fallback_w = if is_glass {
                SWITCH_GLASS_W
            } else {
                SWITCH_SOLID_W
            };
            let (track_left, track_w) = ctrl
                .toggle_tracks
                .get(id)
                .copied()
                .unwrap_or((px_x - fallback_w * 0.5, fallback_w));
            let allow_drag = px_x >= track_left - 12.0 && px_x <= track_left + track_w + 12.0;
            ctrl.active = Some(ActiveControlDrag::Toggle(ActiveToggleDrag {
                id,
                track_left,
                travel: if is_glass {
                    SWITCH_GLASS_TRAVEL
                } else {
                    SWITCH_SOLID_TRAVEL
                },
                thumb_center_offset: if is_glass {
                    SWITCH_GLASS_CENTER_BASE
                } else {
                    12.0
                },
                start_x: px_x,
                initial_checked: checked,
                current_t: if checked { 1.0 } else { 0.0 },
                moved: false,
                allow_drag,
                on_toggle: on_toggle_rc.clone(),
                lens_key: None,
                lens_img: None,
            }));
            drop(ctrl);
            window.refresh();
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child(label),
                )
                .when_some(description, |el, desc| {
                    el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(11.5))
                            .line_height(px(16.5))
                            .text_color(theme.text_tertiary)
                            .child(desc),
                    )
                }),
        )
        .child(track_wrapper)
        .into_any_element()
}

fn form_field_row(
    theme: ThemeTokens,
    label: &'static str,
    input: Entity<TextInput>,
    success_hint: Option<&'static str>,
) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .px(px(16.0))
        .py(px(12.0))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .child(label),
        )
        .child(input)
        .when_some(success_hint, |el, hint| {
            el.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.5))
                    .text_color(theme.success)
                    .child(icon(Icon::Check, 11.5, theme.success))
                    .child(div().min_w_0().w_full().child(hint)),
            )
        })
        .into_any_element()
}

fn stat_card_row(theme: ThemeTokens, label: &'static str, value: String) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(12.0))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(13.0))
                .text_color(theme.text_secondary)
                .child(label),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_family("monospace")
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.text_primary)
                .child(value),
        )
        .into_any_element()
}

/// Apple iOS 26 / macOS 26 interactive press-drag-release Liquid Glass slider.
/// Track is `172×28px` with a centered `6px` rounded bar and crisp 100% opaque pearl resting knob
/// (`26×16px`, ZERO blue-bar bleed-through). On press/drag in Glass mode, hides the resting knob
/// and mounts a real Snell's-law magnifying & blue-bar-bending droplet ON TOP of the track.
#[allow(clippy::too_many_arguments)]
fn glass_param_row(
    id: &'static str,
    label: &'static str,
    value: u8,
    min: u8,
    max: u8,
    step: u8,
    style: &SettingsVisualStyle,
    on_change: impl Fn(u8, &mut gpui::App) + 'static,
) -> AnyElement {
    let theme = style.theme;
    let is_glass = style.is_glass;
    let glass = style.glass;
    let knob_w = if is_glass {
        SLIDER_GLASS_KNOB_W
    } else {
        SLIDER_SOLID_KNOB_SIZE
    };
    let knob_h = if is_glass {
        SLIDER_GLASS_KNOB_H
    } else {
        SLIDER_SOLID_KNOB_SIZE
    };
    let spring_cfg = if is_glass {
        SPRING_TOGGLE_THUMB
    } else {
        SPRING_SOLID_SNAP
    };

    let cb: SliderChangeHandler = Rc::new(on_change);
    let cb_dec = cb.clone();
    let cb_inc = cb.clone();
    let cb_drag = cb.clone();

    let clamped = value.clamp(min, max);
    let span = max.saturating_sub(min).max(1) as f32;
    let rest_ratio = ((clamped.saturating_sub(min)) as f32 / span).clamp(0.0, 1.0);
    let can_dec = clamped > min;
    let can_inc = clamped < max;
    let step_val = step.max(1);
    let dec_val = clamped.saturating_sub(step_val).max(min);
    let inc_val = clamped.saturating_add(step_val).min(max);

    let active_drag: Option<(f32, Option<Arc<RenderImage>>)> = {
        let mut ctrl = style.drag.borrow_mut();
        match ctrl.active.as_mut() {
            Some(ActiveControlDrag::Slider(s)) if s.id == id => {
                let lens_img = if is_glass {
                    let key = (
                        (s.current_ratio * 200.0).round() as i32,
                        theme.is_dark,
                        glass,
                    );
                    if s.lens_key != Some(key) {
                        s.lens_img = synthesize_slider_lens_droplet(
                            SLIDER_TRACK_W,
                            SLIDER_TRACK_H,
                            s.current_ratio,
                            SLIDER_GLASS_LENS_W,
                            SLIDER_GLASS_LENS_H,
                            theme.is_dark,
                            &glass,
                        );
                        s.lens_key = Some(key);
                    }
                    s.lens_img.clone()
                } else {
                    None
                };
                Some((s.current_ratio, lens_img))
            }
            _ => None,
        }
    };
    let is_dragging = active_drag.is_some();
    let live_ratio = active_drag.as_ref().map(|(r, _)| *r).unwrap_or(rest_ratio);
    let lens_img = active_drag.and_then(|(_, img_arc)| img_arc);
    let playback = if is_dragging {
        SpringPlayback::Completed
    } else {
        SpringPlayback::Running
    };

    let max_thumb_x = (SLIDER_TRACK_W - knob_w).max(0.0);
    let thumb_target_x = (max_thumb_x * live_ratio).clamp(0.0, max_thumb_x);
    let lens_center_x = SLIDER_TRACK_W * live_ratio;
    let lens_left_px = lens_center_x - SLIDER_GLASS_LENS_W * 0.5 - LENS_SHADOW_PAD;
    let lens_top_px = (SLIDER_TRACK_H - SLIDER_GLASS_LENS_H) * 0.5 - LENS_SHADOW_PAD;

    let fill_spring_id = gpui::SharedString::from(format!("{id}-fill"));
    let thumb_spring_id = gpui::SharedString::from(format!("{id}-thumb"));

    let drag_prepaint = style.drag.clone();
    let drag_down = style.drag.clone();

    let bar_bg = if !is_glass {
        theme.input_bg
    } else if theme.is_dark {
        rgba(0xFFFFFF26).into()
    } else {
        rgba(0x0F172A1F).into()
    };

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(11.0))
        .child(
            div()
                .min_w_0()
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .child(label),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id(gpui::SharedString::from(format!("{id}-dec")))
                        .w(px(26.0))
                        .h(px(24.0))
                        .when(is_glass, |el| el.rounded_full())
                        .when(!is_glass, |el| el.rounded(px(6.0)))
                        .bg(theme.input_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(13.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if can_dec {
                            theme.text_primary
                        } else {
                            theme.text_muted
                        })
                        .when(can_dec, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(theme.row_hover_bg))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    let cb_c = cb_dec.clone();
                                    cx.defer(move |cx| cb_c(dec_val, cx));
                                })
                        })
                        .child("−"),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .on_children_prepainted(move |bounds, _, _| {
                            if let Some(b) = bounds.first() {
                                drag_prepaint
                                    .borrow_mut()
                                    .slider_tracks
                                    .insert(id, (b.origin.x.as_f32(), b.size.width.as_f32()));
                            }
                        })
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!("{id}-track")))
                                .relative()
                                .cursor_pointer()
                                .w(px(SLIDER_TRACK_W))
                                .h(px(SLIDER_TRACK_H))
                                .flex()
                                .items_center()
                                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                                    let px_x = ev.position.x.as_f32();
                                    let (track_left, track_width) = {
                                        let ctrl = drag_down.borrow();
                                        ctrl.slider_tracks.get(id).copied().unwrap_or((
                                            px_x - SLIDER_TRACK_W * rest_ratio,
                                            SLIDER_TRACK_W,
                                        ))
                                    };
                                    let next_ratio = ((px_x - track_left) / track_width.max(1.0))
                                        .clamp(0.0, 1.0);
                                    let snapped = snap_slider_value(min, max, step_val, next_ratio);
                                    drag_down.borrow_mut().active =
                                        Some(ActiveControlDrag::Slider(ActiveSliderDrag {
                                            id,
                                            track_left,
                                            track_width,
                                            min,
                                            max,
                                            step: step_val,
                                            current_ratio: next_ratio,
                                            last_emitted: snapped,
                                            on_change: cb_drag.clone(),
                                            lens_key: None,
                                            lens_img: None,
                                        }));
                                    if snapped != clamped {
                                        let cb_c = cb_drag.clone();
                                        cx.defer(move |cx| cb_c(snapped, cx));
                                    }
                                    window.refresh();
                                })
                                // Centered 6px rounded bar + accent fill
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(SLIDER_BAR_H))
                                        .rounded_full()
                                        .bg(bar_bg)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .rounded_full()
                                                .bg(theme.accent)
                                                .with_spring(
                                                    fill_spring_id,
                                                    SpringAnimation::new(spring_cfg)
                                                        .to(SLIDER_TRACK_W * live_ratio)
                                                        .playback(playback),
                                                    |el, w| el.w(px(w.clamp(0.0, SLIDER_TRACK_W))),
                                                ),
                                        ),
                                )
                                // Crisp 100% opaque pearl resting knob with Q弹 press-swell & elastic release rebound
                                .child({
                                    let knob_swell_id =
                                        gpui::SharedString::from(format!("{id}-knob-swell"));
                                    div()
                                        .absolute()
                                        .top(px((SLIDER_TRACK_H - knob_h) * 0.5))
                                        .w(px(knob_w))
                                        .h(px(knob_h))
                                        .child(if is_glass {
                                            div()
                                                .size_full()
                                                .rounded_full()
                                                .bg(rgb(0xFFFFFF))
                                                .border_1()
                                                .border_color(rgba(0x0F172A1A))
                                                .shadow(theme.control_lift_shadow())
                                                .with_spring(
                                                    knob_swell_id,
                                                    SpringAnimation::new(SPRING_GLASS_PRESS)
                                                        .to(if is_dragging { 1.0 } else { 0.0 }),
                                                    |el, p| {
                                                        let dx = p * 3.5;
                                                        let dy = p * 2.2;
                                                        el.mt(px(-dy))
                                                            .mb(px(-dy))
                                                            .ml(px(-dx))
                                                            .mr(px(-dx))
                                                            .opacity(
                                                                (1.0 - p * 1.45).clamp(0.0, 1.0),
                                                            )
                                                    },
                                                )
                                                .into_any_element()
                                        } else {
                                            div()
                                                .size_full()
                                                .rounded_full()
                                                .bg(rgb(0xFFFFFF))
                                                .border_2()
                                                .border_color(theme.accent)
                                                .shadow(theme.control_lift_shadow())
                                                .into_any_element()
                                        })
                                        .with_spring(
                                            thumb_spring_id,
                                            SpringAnimation::new(spring_cfg)
                                                .to(thumb_target_x)
                                                .playback(playback),
                                            move |el, x| el.left(px(x.clamp(0.0, max_thumb_x))),
                                        )
                                })
                                // LAST child (ON TOP of bar): real Snell's-law magnifying & bar-bending droplet!
                                .when_some(lens_img, |el, lens_arc| {
                                    let lens_full_w = SLIDER_GLASS_LENS_W + LENS_SHADOW_PAD * 2.0;
                                    let lens_full_h = SLIDER_GLASS_LENS_H + LENS_SHADOW_PAD * 2.0;
                                    let lens_pop_id =
                                        gpui::SharedString::from(format!("{id}-lens-pop"));
                                    el.child(
                                        div()
                                            .absolute()
                                            .left(px(lens_left_px))
                                            .top(px(lens_top_px))
                                            .w(px(lens_full_w))
                                            .h(px(lens_full_h))
                                            .child(
                                                img(lens_arc)
                                                    .size_full()
                                                    .object_fit(ObjectFit::Fill),
                                            )
                                            .with_spring(
                                                lens_pop_id,
                                                SpringAnimation::new(SPRING_GLASS_PRESS)
                                                    .to(1.0)
                                                    .from(0.0),
                                                move |el, p| {
                                                    let dx = (1.0 - p) * -4.5;
                                                    let dy = (1.0 - p) * -3.5;
                                                    el.left(px(lens_left_px - dx))
                                                        .top(px(lens_top_px - dy))
                                                        .w(px((lens_full_w + dx * 2.0).max(16.0)))
                                                        .h(px((lens_full_h + dy * 2.0).max(14.0)))
                                                        .opacity((p * 1.9).clamp(0.0, 1.0))
                                                },
                                            ),
                                    )
                                }),
                        ),
                )
                .child(
                    div()
                        .id(gpui::SharedString::from(format!("{id}-inc")))
                        .w(px(26.0))
                        .h(px(24.0))
                        .when(is_glass, |el| el.rounded_full())
                        .when(!is_glass, |el| el.rounded(px(6.0)))
                        .bg(theme.input_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(13.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if can_inc {
                            theme.text_primary
                        } else {
                            theme.text_muted
                        })
                        .when(can_inc, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(theme.row_hover_bg))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    let cb_c = cb_inc.clone();
                                    cx.defer(move |cx| cb_c(inc_val, cx));
                                })
                        })
                        .child("+"),
                )
                .child(
                    div()
                        .w(px(38.0))
                        .flex()
                        .justify_end()
                        .font_family("monospace")
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_secondary)
                        .child(format!("{clamped}%")),
                ),
        )
        .into_any_element()
}

pub fn open_settings_window(config: Entity<AppConfigStore>, cx: &mut App) {
    if let Some(existing) = config.read(cx).settings_window {
        let ok = existing.update(cx, |_, window, _| {
            window.activate_window();
        });
        if ok.is_ok() {
            cx.activate(true);
            return;
        }
    }

    let shadow_pad = if cfg!(target_os = "windows") {
        GLASS_SHADOW_PAD * 2.0
    } else {
        0.0
    };
    let bounds = Bounds::centered(
        None,
        gpui::size(px(840.0 + shadow_pad), px(600.0 + shadow_pad)),
        cx,
    );
    let center_pt = Point {
        x: bounds.center().x.as_f32(),
        y: bounds.center().y.as_f32(),
    };
    let cfg_clone = config.clone();
    let (title, is_glass, theme_mode, allow_screen_capture, initial_luma) =
        config.update(cx, |cfg, _| {
            let win_rect = Rect::new(
                bounds.origin.x.as_f32(),
                bounds.origin.y.as_f32(),
                bounds.size.width.as_f32(),
                bounds.size.height.as_f32(),
            );
            if cfg!(target_os = "windows") {
                let displays = cfg.service.platform().current_displays();
                let target_disp = displays
                    .iter()
                    .find(|d| d.work_area.contains_point(center_pt))
                    .or_else(|| displays.iter().find(|d| d.is_primary))
                    .or_else(|| displays.first());
                cfg.settings_monitor_backdrop = target_disp
                    .and_then(|d| build_monitor_glass_backdrop(d.work_area, d.scale_factor));
            } else {
                cfg.settings_monitor_backdrop = None;
            }
            let luma = cfg
                .settings_monitor_backdrop
                .as_ref()
                .map(|m| m.measure_region_luminance(win_rect));
            cfg.custom_categories = cfg.service.list_custom_categories().unwrap_or_default();
            (
                t(cfg.locale, TextKey::SettingsTitle),
                cfg.settings.glass.engine != GlassEngine::Solid,
                cfg.settings.theme,
                cfg.settings.glass.allow_screen_capture,
                luma,
            )
        });
    let window_background = settings_window_background(is_glass);

    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: (!cfg!(target_os = "windows"))
                .then(|| GpuiSize::new(px(720.0), px(520.0))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                traffic_light_position: Some(GpuiPoint::new(px(16.0), px(15.0))),
            }),
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            is_resizable: !cfg!(target_os = "windows"),
            is_minimizable: true,
            window_background,
            ..Default::default()
        },
        move |window, cx| {
            let os_dark = ThemeTokens::is_dark_mode(theme_mode, window.appearance());
            let is_dark = if is_glass {
                resolve_adaptive_panel_dark(theme_mode, initial_luma, os_dark, None)
            } else {
                os_dark
            };
            window.set_background_appearance(settings_window_background(is_glass));
            let mut settings_token = None;
            let mut settings_excluded = false;
            if let Ok(raw) = raw_window_handle::HasWindowHandle::window_handle(window) {
                let raw_handle = raw.as_raw();
                settings_excluded =
                    configure_settings_window(raw_handle, is_glass, is_dark, allow_screen_capture);
                settings_token = native_window_token(raw_handle);
            }
            #[cfg(target_os = "windows")]
            window.bounds_changed(cx);
            let handle = window.window_handle();
            cfg_clone.update(cx, |cfg, _| {
                cfg.settings_window = Some(handle);
                cfg.settings_native_token = settings_token;
                cfg.settings_capture_excluded = settings_excluded;
            });
            cfg_clone.read(cx).sync_window_open_flag(cx);
            cx.new(|cx| SettingsWindowView::new(cfg_clone.clone(), window, cx))
        },
    )
    .detach_and_log_err(cx);
    cx.activate(true);
}

#[cfg(test)]
mod tests {
    use super::{
        SEG_ITEM_H, SEG_LENS_H, SEG_TRACK_H, SEG_TRACK_PAD, compute_segment_drag_geometry,
        snap_slider_value,
    };

    #[test]
    fn snap_slider_value_quantizes_and_clamps_ranges() {
        assert_eq!(snap_slider_value(0, 100, 5, -0.5), 0);
        assert_eq!(snap_slider_value(0, 100, 5, 0.0), 0);
        assert_eq!(snap_slider_value(0, 100, 5, 0.52), 50);
        assert_eq!(snap_slider_value(0, 100, 5, 0.53), 55);
        assert_eq!(snap_slider_value(0, 100, 5, 1.5), 100);

        // Bevel width range: 8..=42 step 2
        assert_eq!(snap_slider_value(8, 42, 2, 0.0), 8);
        assert_eq!(snap_slider_value(8, 42, 2, 0.5), 26);
        assert_eq!(snap_slider_value(8, 42, 2, 1.0), 42);
    }

    #[test]
    fn segmented_drag_geometry_keeps_fixed_height_and_clamps_bounds() {
        // Fixed zero-wobble vertical track geometry
        assert_eq!(SEG_TRACK_H, 34.0);
        assert_eq!(SEG_ITEM_H, 28.0);
        assert_eq!(SEG_TRACK_PAD, 3.0);
        assert_eq!(SEG_TRACK_H, SEG_ITEM_H + SEG_TRACK_PAD * 2.0);
        assert_eq!(SEG_LENS_H, 36.0);

        let rects = [(0.0, 60.0), (62.0, 100.0), (164.0, 80.0)];
        let total_w = 244.0;

        // Unmoved press snaps cleanly to clicked segment center and exact width
        let (idx, cx, w) = compute_segment_drag_geometry(&rects, 35.0, false, 0, 60.0);
        assert_eq!(idx, 0);
        assert!((cx - 30.0).abs() < 1e-3);
        assert!((w - 60.0).abs() < 1e-3);

        // Moving into wider middle segment smoothly interpolates width and follows pointer 1:1
        let (idx, cx, w) = compute_segment_drag_geometry(&rects, 110.0, true, 0, 60.0);
        assert_eq!(idx, 1);
        assert!(w > 60.0 && w < 100.0);
        assert!((cx - 110.0).abs() < 1e-3);

        // Extreme left drag clamps cleanly inside left track boundary
        let (idx, cx, w) = compute_segment_drag_geometry(&rects, -200.0, true, 1, 80.0);
        assert_eq!(idx, 0);
        assert!((cx - w * 0.5).abs() < 1e-3);

        // Extreme right drag clamps cleanly inside right track boundary
        let (idx, cx, w) = compute_segment_drag_geometry(&rects, 999.0, true, 1, 80.0);
        assert_eq!(idx, 2);
        assert!((cx - (total_w - w * 0.5)).abs() < 1e-3);
    }
}
