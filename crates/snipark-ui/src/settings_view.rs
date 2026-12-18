use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Entity, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, MouseDownEvent, ObjectFit, RenderImage, SpringAnimation, Subscription, Window,
    WindowControlArea, div, ease_out_quint, img, prelude::*, px,
};
#[cfg(not(target_os = "macos"))]
use gpui::{rgb, rgba};

use snipark_domain::{
    CommandId, GlassEngine, GlassSettings, KeyChord, KeybindingProfile, LanguageSetting, Modifiers,
    PanelPlacementMode, PreviewDisplayMode, ResolvedLocale, RetentionLimits, ThemeMode,
    TranslationTargetLanguage, current_platform_tag,
};
use snipark_i18n::{TextKey, t, t_args};
#[cfg(not(target_os = "macos"))]
use snipark_platform::toggle_window_maximize;
use snipark_storage::ClearRange;

use crate::icons::{Icon, icon};
use crate::liquid_glass::{
    LiveGlassPreviewFrame, PILL_SHADOW_PAD, PREVIEW_BUBBLE_H, PREVIEW_BUBBLE_LEFT,
    PREVIEW_BUBBLE_TOP, PREVIEW_BUBBLE_W, PREVIEW_PANEL_H, PREVIEW_PANEL_LEFT, PREVIEW_PANEL_TOP,
    PREVIEW_PANEL_W, PREVIEW_SHADOW_PAD, PREVIEW_STAGE_H, PREVIEW_STAGE_W, PreviewBackdropPreset,
    SPRING_SLIDE_CAPSULE, SPRING_SOLID_SNAP, SPRING_TOGGLE_THUMB,
    synthesize_glass_capsule_thumb_image, synthesize_glass_pill_image,
    synthesize_settings_glass_preview,
};
use crate::preview_view::format_bytes;
use crate::text_input::TextInput;
use crate::theme::{RADIUS_CARD, RADIUS_CHIP, RADIUS_ROW, ThemeTokens};
use crate::workspace::{DismissPanel, WorkspaceModel, schedule_idle_memory_trim};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    General,
    Window,
    Preview,
    Categories,
    History,
    Privacy,
    Hotkeys,
    Translation,
    Storage,
}

impl SettingsTab {
    const ALL: [Self; 9] = [
        Self::General,
        Self::Window,
        Self::Preview,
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
            Self::Categories => Icon::Tag,
            Self::History => Icon::Clock,
            Self::Privacy => Icon::Shield,
            Self::Hotkeys => Icon::Keyboard,
            Self::Translation => Icon::Languages,
            Self::Storage => Icon::HardDrive,
        }
    }
}

struct SettingsControlGlassCache {
    key: (GlassSettings, bool),
    toggle_thumb_rest: Option<Arc<RenderImage>>,
    toggle_thumb_clear: Option<Arc<RenderImage>>,
    slider_thumb: Option<Arc<RenderImage>>,
    segment_pill: Option<Arc<RenderImage>>,
    nav_pill: Option<Arc<RenderImage>>,
}

type SegmentRectStore = Rc<RefCell<HashMap<String, Vec<(f32, f32, f32)>>>>;

#[derive(Clone)]
struct SettingsVisualStyle {
    theme: ThemeTokens,
    is_glass: bool,
    toggle_thumb_rest: Option<Arc<RenderImage>>,
    toggle_thumb_clear: Option<Arc<RenderImage>>,
    slider_thumb: Option<Arc<RenderImage>>,
    segment_pill: Option<Arc<RenderImage>>,
    nav_pill: Option<Arc<RenderImage>>,
    segment_rects: SegmentRectStore,
}

type SegmentClickHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static>;

struct SegmentChoice {
    id: String,
    label: String,
    active: bool,
    on_mouse_down: SegmentClickHandler,
}

/// Tabbed Preferences Window (`840 × 600`) covering all 9 M1–M4 configuration pages (`doc/08-settings.md`).
/// Renders Apple macOS 26 Liquid Glass window & controls when Liquid Glass is active, reverting
/// cleanly to crisp opaque Solid surfaces & classic controls when `GlassEngine::Solid` is selected.
pub struct SettingsWindowView {
    workspace: Entity<WorkspaceModel>,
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

    // Cached 2x-HiDPI Apple Liquid Glass control textures + measured layout rects for sliding pills
    control_glass_cache: Option<SettingsControlGlassCache>,
    segment_rects: SegmentRectStore,
    nav_rects: Rc<RefCell<Vec<(f32, f32)>>>,

    _subscriptions: Vec<Subscription>,
}

impl SettingsWindowView {
    pub fn new(
        workspace: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let (settings, locale) = {
            let ws = workspace.read(cx);
            (ws.settings.clone(), ws.locale)
        };
        let tm = settings.theme;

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

        let nc = new_cat_input.clone();
        let bl = blacklist_input.clone();
        let ep = endpoint_input.clone();
        let md = model_input.clone();
        let ak = api_key_input.clone();
        let ws_obs = cx.observe(&workspace, move |_, ws_ent, cx| {
            let (loc, theme_mode) = {
                let ws = ws_ent.read(cx);
                (ws.locale, ws.settings.theme)
            };
            nc.update(cx, |i, cx| {
                i.set_placeholder(t(loc, TextKey::CatNamePlaceholder), cx);
                i.set_theme_mode(theme_mode, cx);
            });
            bl.update(cx, |i, cx| {
                i.set_placeholder(t(loc, TextKey::SettingBlacklistPlaceholder), cx);
                i.set_theme_mode(theme_mode, cx);
            });
            ep.update(cx, |i, cx| i.set_theme_mode(theme_mode, cx));
            md.update(cx, |i, cx| i.set_theme_mode(theme_mode, cx));
            ak.update(cx, |i, cx| i.set_theme_mode(theme_mode, cx));
            cx.notify();
        });

        let ws_close = workspace.clone();
        window.on_window_should_close(cx, move |_, cx| {
            ws_close.update(cx, |ws, _| {
                ws.settings_window = None;
            });
            schedule_idle_memory_trim(ws_close.clone(), cx);
            true
        });

        window.focus(&focus_handle, cx);

        Self {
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
            control_glass_cache: None,
            segment_rects: Rc::new(RefCell::new(HashMap::new())),
            nav_rects: Rc::new(RefCell::new(Vec::new())),
            _subscriptions: vec![ws_obs],
        }
    }

    fn ensure_control_glass_cache(&mut self, glass: GlassSettings, is_dark: bool) {
        let key = (glass, is_dark);
        if self
            .control_glass_cache
            .as_ref()
            .is_some_and(|c| c.key == key)
        {
            return;
        }
        let is_glass = glass.engine != GlassEngine::Solid;
        self.control_glass_cache = Some(SettingsControlGlassCache {
            key,
            toggle_thumb_rest: is_glass
                .then(|| synthesize_glass_capsule_thumb_image(26.0, 20.0, is_dark, &glass, false))
                .flatten(),
            toggle_thumb_clear: is_glass
                .then(|| synthesize_glass_capsule_thumb_image(30.0, 22.0, is_dark, &glass, true))
                .flatten(),
            slider_thumb: is_glass
                .then(|| synthesize_glass_capsule_thumb_image(24.0, 14.0, is_dark, &glass, false))
                .flatten(),
            segment_pill: is_glass
                .then(|| synthesize_glass_capsule_thumb_image(76.0, 24.0, is_dark, &glass, true))
                .flatten(),
            nav_pill: is_glass
                .then(|| synthesize_glass_pill_image(176.0, 32.0, 10.0, is_dark, &glass, None))
                .flatten(),
        });
    }

    fn visual_style(&mut self, theme: ThemeTokens, glass: GlassSettings) -> SettingsVisualStyle {
        let clamped = glass.clamped();
        self.ensure_control_glass_cache(clamped, theme.is_dark);
        let cache = self.control_glass_cache.as_ref();
        SettingsVisualStyle {
            theme,
            is_glass: clamped.engine != GlassEngine::Solid,
            toggle_thumb_rest: cache.and_then(|c| c.toggle_thumb_rest.clone()),
            toggle_thumb_clear: cache.and_then(|c| c.toggle_thumb_clear.clone()),
            slider_thumb: cache.and_then(|c| c.slider_thumb.clone()),
            segment_pill: cache.and_then(|c| c.segment_pill.clone()),
            nav_pill: cache.and_then(|c| c.nav_pill.clone()),
            segment_rects: self.segment_rects.clone(),
        }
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
        if self.recording_command.is_some() {
            self.recording_command = None;
            cx.notify();
            return;
        }
        self.workspace.update(cx, |ws, _| {
            ws.settings_window = None;
        });
        schedule_idle_memory_trim(self.workspace.clone(), cx);
        window.remove_window();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing_ime(cx) {
            return;
        }
        let ks = &event.keystroke;
        let Some(cmd) = self.recording_command.clone() else {
            if ks.key == "escape" {
                self.workspace.update(cx, |ws, _| {
                    ws.settings_window = None;
                });
                schedule_idle_memory_trim(self.workspace.clone(), cx);
                window.remove_window();
                cx.stop_propagation();
            }
            return;
        };

        if ks.key == "escape" {
            self.recording_command = None;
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

        let canonical_key = match ks.key.as_str() {
            "`" | "backquote" => "Backquote".to_string(),
            " " | "space" => "Space".to_string(),
            "enter" => "Enter".to_string(),
            "delete" => "Delete".to_string(),
            other => other.to_uppercase(),
        };

        let chord = KeyChord::new(
            Modifiers {
                ctrl: ks.modifiers.control,
                alt: ks.modifiers.alt,
                shift: ks.modifiers.shift,
                meta: ks.modifiers.platform,
            },
            canonical_key,
        );

        let result = self.workspace.update(cx, |ws, cx| {
            let mut next = ws.keybindings.clone();
            if let Some(entry) = next.bindings.iter_mut().find(|b| b.command == cmd) {
                entry.chords = vec![chord];
            }
            next.validate(current_platform_tag())
                .map_err(|e| e.to_string())?;
            ws.service
                .save_keybindings(&next)
                .map_err(|e| e.to_string())?;
            ws.keybindings = next;
            ws.hotkeys_need_refresh = true;
            cx.notify();
            Ok::<(), String>(())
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
        let cache_key = (*glass, theme.is_dark, self.preview_preset);
        let cache_hit = self
            .preview_cache
            .as_ref()
            .is_some_and(|(k, _)| *k == cache_key);
        if !cache_hit {
            let frame =
                synthesize_settings_glass_preview(self.preview_preset, theme.is_dark, glass);
            self.preview_cache = Some((cache_key, frame));
        }

        let Some((_, frame)) = self.preview_cache.as_ref() else {
            return div().into_any_element();
        };

        let backdrop_img = frame.backdrop_image.clone();
        let panel_glass_img = frame.panel_glass_image.clone();
        let bubble_glass_img = frame.bubble_glass_image.clone();
        let is_solid = glass.engine == GlassEngine::Solid;
        let current_preset = self.preview_preset;

        let preset_choices: Vec<SegmentChoice> = [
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
        .map(|(preset, key)| SegmentChoice {
            id: format!("glass-bg-{preset:?}"),
            label: t(locale, key).to_string(),
            active: current_preset == preset,
            on_mouse_down: Box::new(cx.listener(move |this, _, _, cx| {
                this.preview_preset = preset;
                cx.notify();
            })),
        })
        .collect();

        let surface_bg = if is_solid {
            theme.solid_panel_bg
        } else {
            gpui::transparent_black()
        };
        let (text_tile_bg, text_tile_fg) =
            theme.app_tile_style("snipark", snipark_domain::ContentKind::Text);
        let (code_tile_bg, code_tile_fg) =
            theme.app_tile_style("code", snipark_domain::ContentKind::Code);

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
                    .bg(theme.input_bg)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(Icon::Search, 11.5, theme.text_tertiary))
                    .child(
                        div()
                            .h(px(6.0))
                            .w(px(84.0))
                            .rounded_full()
                            .bg(theme.text_muted.opacity(0.45)),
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
                    .bg(theme.row_selected_bg)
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
                            .bg(theme.accent),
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
                                    .text_color(theme.text_primary)
                                    .child(t(locale, TextKey::SettingGlassPreviewSampleTitle)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.0))
                                    .text_color(theme.text_tertiary)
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
                            .text_color(theme.text_secondary)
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
                    .text_color(theme.text_primary)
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
                            .bg(theme.accent_soft)
                            .font_family("monospace")
                            .text_size(px(9.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.accent)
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
                            .text_color(theme.text_tertiary)
                            .child(format!("{}%", glass.refraction)),
                    ),
            );

        div()
            .w_full()
            .min_w_0()
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_secondary)
                            .child(icon(Icon::Sparkles, 12.5, theme.accent))
                            .child(t(locale, TextKey::SettingGlassPreviewTitle)),
                    )
                    .child(segmented_control(
                        "glass-backdrop-preset",
                        style,
                        preset_choices,
                    )),
            )
            .child(
                div().w_full().flex().justify_center().child(
                    div()
                        .relative()
                        .w(px(PREVIEW_STAGE_W))
                        .h(px(PREVIEW_STAGE_H))
                        .rounded(px(12.0))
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
                        .child(mini_bubble),
                ),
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
                            on_mouse_down: Box::new(move |_, _, cx| {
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
            glass_rows.push(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        div()
                            .id("glass-reset-defaults")
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(theme.input_bg)
                            .border_1()
                            .border_color(if style.is_glass {
                                theme.settings_glass_rim.opacity(0.6)
                            } else {
                                theme.divider
                            })
                            .hover(|s| s.bg(theme.row_hover_bg))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_secondary)
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                ws_glass_reset.update(cx, |ws, cx| {
                                    let mut next = ws.settings.clone();
                                    next.glass = GlassSettings::default();
                                    ws.apply_settings(next, false, cx);
                                });
                            })
                            .child(t(locale, TextKey::SettingGlassResetDefaults)),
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
                                    on_mouse_down: Box::new(move |_, _, cx| {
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
                                    on_mouse_down: Box::new(move |_, _, cx| {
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
                                                ws.reload_data(true);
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
                                                ws.reload_data(true);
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
            choices
                .into_iter()
                .enumerate()
                .map(|(i, (val, lbl))| SegmentChoice {
                    id: format!("{prefix}-{i}"),
                    label: lbl,
                    active: current == val,
                    on_mouse_down: Box::new(cx.listener(move |this, _, _, cx| {
                        apply(&mut this.draft_limits, val);
                        this.pending_prune_count = this
                            .workspace
                            .read(cx)
                            .service
                            .preview_retention_prune(&this.draft_limits)
                            .ok();
                        cx.notify();
                    })),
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
                                            ws.reload_data(false);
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
                                                    ws.settings = ws.service.settings();
                                                    cx.notify();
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

        let global_rows = vec![render_hk_row(
            "rec-hk-global-0".into(),
            CommandId::TogglePanel,
            t(locale, TextKey::TrayOpenPanel).to_string(),
        )];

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
                                    let def = KeybindingProfile::default_for_platform(
                                        current_platform_tag(),
                                    );
                                    this.workspace.update(cx, |ws, cx| {
                                        if ws.service.save_keybindings(&def).is_ok() {
                                            ws.keybindings = def;
                                            ws.hotkeys_need_refresh = true;
                                            cx.notify();
                                        }
                                    });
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
                        .gap(px(8.0))
                        .p(px(14.0))
                        .child(
                            div()
                                .text_size(px(12.5))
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
                                        on_mouse_down: Box::new(move |_, _, cx| {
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
        let (theme_mode, locale, glass) = {
            let ws = self.workspace.read(cx);
            (ws.settings.theme, ws.locale, ws.settings.glass)
        };
        let theme = ThemeTokens::resolve(theme_mode, window.appearance());
        let style = self.visual_style(theme, glass);
        let content = self.render_tab_content(&style, locale, cx);
        let banner = self.status_banner.clone();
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
        let nav_pill_img = style.nav_pill.clone();
        let is_glass = style.is_glass;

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
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .px(px(10.0))
                    .py(px(7.5))
                    .rounded(px(if is_glass { 10.0 } else { RADIUS_ROW }))
                    .bg(if active && !has_nav_slider {
                        theme.row_selected_bg
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| if active { s } else { s.bg(theme.row_hover_bg) })
                    .text_size(px(13.0))
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::NORMAL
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
                            this.recording_command = None;
                            this.status_banner = None;
                            cx.notify();
                        }),
                    )
                    .child(icon(
                        tab.icon(),
                        14.5,
                        if active {
                            theme.accent
                        } else {
                            theme.text_tertiary
                        },
                    ))
                    .child(div().truncate().child(t(locale, tab.title_key())))
            }));

        let nav_section = div()
            .relative()
            .flex()
            .flex_col()
            .when_some(measured_nav, |el, (target_y, target_h)| {
                let has_pill = nav_pill_img.is_some();
                let indicator = div()
                    .relative()
                    .size_full()
                    .rounded(px(if is_glass { 10.0 } else { RADIUS_ROW }))
                    .bg(if has_pill {
                        gpui::transparent_black()
                    } else {
                        theme.row_selected_bg
                    })
                    .when(!has_pill && !is_glass, |p| {
                        p.border_1().border_color(theme.divider)
                    })
                    .when_some(nav_pill_img, |p, g_img| {
                        p.child(control_glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                    });
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .child(div().w_full().child(indicator).with_spring(
                            "settings-nav-h",
                            SpringAnimation::new(nav_spring).to(target_h.max(28.0)),
                            |el, h| el.h(px(h.max(24.0))),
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
                .h(px(30.0))
                .flex_shrink_0()
                .flex()
                .items_center();

            #[cfg(not(target_os = "macos"))]
            {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .pl(px(if is_glass { 4.0 } else { 12.0 }))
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

            row.child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
        };

        let sidebar_inner = div()
            .w(px(if is_glass { 204.0 } else { 212.0 }))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .px(px(10.0))
            .pt(px(if is_glass { 6.0 } else { 10.0 }))
            .pb(px(12.0))
            .when(is_glass, |el| {
                el.rounded(px(16.0))
                    .bg(theme.settings_glass_sidebar_bg)
                    .border_1()
                    .border_color(theme.settings_glass_rim)
                    .shadow(theme.popover_shadow())
            })
            .when(!is_glass, |el| {
                el.bg(theme.solid_sidebar_bg)
                    .border_r_1()
                    .border_color(theme.divider)
            })
            .child(sidebar_top_bar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .px(px(8.0))
                    .pt(px(4.0))
                    .pb(px(10.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .size(px(24.0))
                            .rounded(px(7.0))
                            .bg(theme.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::Clipboard, 13.5, theme.text_on_accent)),
                    )
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .truncate()
                            .child(t(locale, TextKey::AppName)),
                    ),
            )
            .child(nav_section);

        let sidebar_slot = if is_glass {
            div()
                .flex_shrink_0()
                .h_full()
                .pl(px(8.0))
                .py(px(8.0))
                .child(sidebar_inner)
        } else {
            div().flex_shrink_0().h_full().child(sidebar_inner)
        };

        div()
            .id("snipark-settings-window")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .bg(if is_glass {
                theme.settings_glass_bg
            } else {
                theme.solid_panel_bg
            })
            .text_color(theme.text_primary)
            .on_action(cx.listener(Self::on_dismiss_action))
            .on_key_down(cx.listener(Self::on_key_down))
            // macOS 26 Tahoe floating Liquid Glass sidebar (or docked Solid sidebar)
            .child(sidebar_slot)
            // Right content workspace with frameless draggable titlebar header
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .h(px(48.0))
                            .flex_shrink_0()
                            .px(px(24.0))
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .window_control_area(WindowControlArea::Drag)
                            .child(icon(self.active_tab.icon(), 17.5, theme.accent))
                            .child(
                                div()
                                    .text_size(px(17.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(t(locale, self.active_tab.title_key())),
                            ),
                    )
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
                            .pt(px(4.0))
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
            )
    }
}

#[cfg(not(target_os = "macos"))]
fn render_mac_traffic_lights(
    workspace: Entity<WorkspaceModel>,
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
                    close_ws.update(cx, |ws, _| {
                        ws.settings_window = None;
                    });
                    schedule_idle_memory_trim(close_ws.clone(), cx);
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

fn control_glass_bleed_layer(img_arc: Arc<RenderImage>, pad: f32) -> AnyElement {
    div()
        .absolute()
        .left(px(-pad))
        .top(px(-pad))
        .right(px(-pad))
        .bottom(px(-pad))
        .child(img(img_arc).size_full().object_fit(ObjectFit::Fill))
        .into_any_element()
}

fn section_label(theme: ThemeTokens, label: &'static str) -> AnyElement {
    div()
        .px(px(2.0))
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.text_secondary)
        .child(label)
        .into_any_element()
}

/// Grouped setting card with crisp 1px internal dividers between rows (never nested).
/// Translucent Liquid Glass card when glass mode is active; crisp opaque card in Solid mode.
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
        .flex_col()
        .overflow_hidden();

    for (idx, row) in rows.into_iter().enumerate() {
        if idx > 0 {
            container = container.child(div().h(px(1.0)).w_full().bg(theme.divider));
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
        .gap(px(10.0))
        .px(px(14.0))
        .py(px(11.0))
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

/// Apple Liquid Glass continuous sliding segmented control (with full Solid fallback).
/// Automatically falls back to per-item active highlight if a narrow viewport wraps onto 2+ rows.
fn segmented_control(
    control_id: &'static str,
    style: &SettingsVisualStyle,
    choices: Vec<SegmentChoice>,
) -> AnyElement {
    let theme = style.theme;
    let is_glass = style.is_glass;
    let item_count = choices.len();
    let active_idx = choices.iter().position(|c| c.active);

    let measured_active = {
        let map = style.segment_rects.borrow();
        map.get(control_id).and_then(|rects| {
            if rects.len() != item_count || rects.is_empty() {
                return None;
            }
            let min_y = rects.iter().map(|r| r.2).fold(f32::INFINITY, f32::min);
            let max_y = rects.iter().map(|r| r.2).fold(f32::NEG_INFINITY, f32::max);
            if (max_y - min_y).abs() > 4.0 {
                return None;
            }
            active_idx.and_then(|idx| rects.get(idx).map(|&(x, w, _)| (x, w)))
        })
    };

    let has_slider = measured_active.is_some();
    let spring_cfg = if is_glass {
        SPRING_SLIDE_CAPSULE
    } else {
        SPRING_SOLID_SNAP
    };
    let pill_img = style.segment_pill.clone();
    let rects_store = style.segment_rects.clone();
    let key_owned = control_id.to_string();

    let items_row = div()
        .relative()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(2.0))
        .on_children_prepainted(move |bounds, window, _cx| {
            if bounds.is_empty() {
                return;
            }
            let origin_x = bounds[0].origin.x.as_f32();
            let origin_y = bounds[0].origin.y.as_f32();
            let next: Vec<(f32, f32, f32)> = bounds
                .iter()
                .map(|b| {
                    (
                        b.origin.x.as_f32() - origin_x,
                        b.size.width.as_f32(),
                        b.origin.y.as_f32() - origin_y,
                    )
                })
                .collect();
            let changed = {
                let map = rects_store.borrow();
                map.get(&key_owned).is_none_or(|prev| {
                    prev.len() != next.len()
                        || prev.iter().zip(next.iter()).any(|(a, b)| {
                            (a.0 - b.0).abs() > 0.5
                                || (a.1 - b.1).abs() > 0.5
                                || (a.2 - b.2).abs() > 0.5
                        })
                })
            };
            if changed {
                rects_store.borrow_mut().insert(key_owned.clone(), next);
                window.refresh();
            }
        })
        .children(choices.into_iter().map(move |choice| {
            let active = choice.active;
            let on_click = choice.on_mouse_down;
            let fallback_pill = if active && !has_slider {
                pill_img.clone()
            } else {
                None
            };
            let has_fallback_pill = fallback_pill.is_some();
            div()
                .id(gpui::SharedString::from(choice.id))
                .relative()
                .cursor_pointer()
                .px(px(10.5))
                .py(px(4.5))
                .when(is_glass, |el| el.rounded_full())
                .when(!is_glass, |el| el.rounded(px(6.0)))
                .bg(if active && !has_slider && !has_fallback_pill {
                    theme.solid_card_bg
                } else {
                    gpui::transparent_black()
                })
                .when(active && !has_slider && !has_fallback_pill, |el| {
                    el.shadow(theme.control_lift_shadow())
                })
                .hover(|s| if active { s } else { s.bg(theme.row_hover_bg) })
                .text_size(px(12.0))
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::NORMAL
                })
                .text_color(if active {
                    theme.text_primary
                } else {
                    theme.text_secondary
                })
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    on_click(ev, window, cx);
                })
                .when_some(fallback_pill, |el, g_img| {
                    el.child(control_glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                })
                .child(div().relative().child(choice.label))
        }));

    let slider_img = style.segment_pill.clone();
    div()
        .relative()
        .p(px(3.0))
        .when(is_glass, |el| el.rounded_full())
        .when(!is_glass, |el| el.rounded(px(8.0)))
        .bg(theme.input_bg)
        .border_1()
        .border_color(if is_glass {
            theme.settings_glass_rim.opacity(0.55)
        } else {
            theme.divider
        })
        .child(
            div()
                .relative()
                .when_some(measured_active, |el, (target_x, target_w)| {
                    let has_glass_pill = slider_img.is_some();
                    let inner_pill = div()
                        .relative()
                        .size_full()
                        .when(is_glass, |p| p.rounded_full())
                        .when(!is_glass, |p| p.rounded(px(6.0)))
                        .bg(if has_glass_pill {
                            gpui::transparent_black()
                        } else {
                            theme.solid_card_bg
                        })
                        .when(!has_glass_pill, |p| p.shadow(theme.control_lift_shadow()))
                        .when_some(slider_img, |p, g_img| {
                            p.child(control_glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                        });
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .child(div().h_full().with_spring(
                                gpui::SharedString::from(format!("seg-w-{control_id}")),
                                SpringAnimation::new(spring_cfg).to(target_w.max(24.0)),
                                |el, w| el.w(px(w.max(20.0))),
                            ))
                            .child(div().absolute().inset_0().child(inner_pill))
                            .with_spring(
                                gpui::SharedString::from(format!("seg-x-{control_id}")),
                                SpringAnimation::new(spring_cfg).to(target_x),
                                move |el, x| {
                                    let stretch = if is_glass {
                                        ((x - target_x).abs() * 0.14).min(7.0)
                                    } else {
                                        0.0
                                    };
                                    el.left(px((x - stretch * 0.5).max(0.0))).pr(px(stretch))
                                },
                            ),
                    )
                })
                .child(items_row),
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
    div()
        .id(gpui::SharedString::from(id))
        .w_full()
        .min_w_0()
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(14.0))
        .py(px(11.0))
        .bg(if active {
            theme.row_selected_bg.opacity(0.65)
        } else {
            gpui::transparent_black()
        })
        .hover(|s| if active { s } else { s.bg(theme.row_hover_bg) })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| on_click(cx))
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

/// Apple iOS 26 / macOS 26 Liquid Glass capsule toggle switch with velocity-driven clear-lens
/// elongation during spring bounce; reverts to classic opaque circular switch in Solid mode.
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
    let spring_id = gpui::SharedString::from(format!("switch-knob-{id}"));
    let target_x = if checked { 16.0 } else { 0.0 };

    let switch_track = if is_glass {
        let rest_img = style.toggle_thumb_rest.clone();
        let clear_img = style.toggle_thumb_clear.clone();
        div()
            .flex_shrink_0()
            .relative()
            .w(px(48.0))
            .h(px(26.0))
            .rounded_full()
            .bg(if checked {
                theme.accent
            } else {
                theme.toggle_track_off
            })
            .border_1()
            .border_color(if checked {
                theme.accent.opacity(0.50)
            } else {
                theme.settings_glass_rim.opacity(0.45)
            })
            .child(div().absolute().rounded_full().with_spring(
                spring_id,
                SpringAnimation::new(SPRING_TOGGLE_THUMB).to(target_x),
                move |el, x| {
                    let travel = x.clamp(-1.8, 17.8);
                    let vel = ((x - target_x).abs() / 11.0).clamp(0.0, 1.0);
                    let stretch_w = vel * 4.5;
                    let stretch_h = vel * 2.0;
                    let thumb_w = 26.0 + stretch_w;
                    let thumb_h = 20.0 + stretch_h;
                    let left_px = (3.0 + travel - stretch_w * 0.5).clamp(1.0, 48.0 - thumb_w - 1.0);
                    let top_px = (26.0 - thumb_h) * 0.5;
                    let chosen_img = if vel > 0.16 {
                        clear_img.or(rest_img)
                    } else {
                        rest_img
                    };
                    let has_img = chosen_img.is_some();
                    el.left(px(left_px))
                        .top(px(top_px))
                        .w(px(thumb_w))
                        .h(px(thumb_h))
                        .when(!has_img, |k| {
                            k.bg(gpui::white()).shadow(theme.control_lift_shadow())
                        })
                        .when_some(chosen_img, |k, g_img| {
                            k.child(control_glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                        })
                },
            ))
    } else {
        div()
            .flex_shrink_0()
            .w(px(38.0))
            .h(px(22.0))
            .rounded_full()
            .p(px(2.0))
            .flex()
            .items_center()
            .bg(if checked {
                theme.accent
            } else {
                theme.toggle_track_off
            })
            .child(
                div()
                    .size(px(18.0))
                    .rounded_full()
                    .bg(gpui::white())
                    .shadow(theme.control_lift_shadow())
                    .with_spring(
                        spring_id,
                        SpringAnimation::new(SPRING_SOLID_SNAP).to(target_x),
                        |el, x| el.ml(px(x.clamp(0.0, 16.0))),
                    ),
            )
    };

    div()
        .id(id)
        .w_full()
        .min_w_0()
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .px(px(14.0))
        .py(px(11.0))
        .hover(|s| s.bg(theme.row_hover_bg))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| on_toggle(cx))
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
        .child(switch_track)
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
        .px(px(14.0))
        .py(px(11.0))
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
        .px(px(14.0))
        .py(px(11.0))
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

/// Apple Liquid Glass capsule slider with bouncy spring gliding (or classic circular knob in Solid mode).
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
    const TRACK_W: f32 = 156.0;
    const TRACK_H: f32 = 24.0;

    let theme = style.theme;
    let is_glass = style.is_glass;
    let thumb_w = if is_glass { 24.0 } else { 14.0 };
    let thumb_h = 14.0;
    let spring_cfg = if is_glass {
        SPRING_TOGGLE_THUMB
    } else {
        SPRING_SOLID_SNAP
    };

    let cb = Rc::new(on_change);
    let cb_dec = cb.clone();
    let cb_inc = cb.clone();

    let clamped = value.clamp(min, max);
    let span = max.saturating_sub(min).max(1) as f32;
    let ratio = ((clamped.saturating_sub(min)) as f32 / span).clamp(0.0, 1.0);
    let can_dec = clamped > min;
    let can_inc = clamped < max;
    let step_val = step.max(1);
    let dec_val = clamped.saturating_sub(step_val).max(min);
    let inc_val = clamped.saturating_add(step_val).min(max);

    let mut ticks = Vec::new();
    let mut tick = min;
    while tick < max {
        ticks.push(tick);
        tick = tick.saturating_add(step_val);
    }
    ticks.push(max);

    let max_thumb_x = (TRACK_W - thumb_w).max(0.0);
    let thumb_left = (max_thumb_x * ratio).clamp(0.0, max_thumb_x);
    let slider_img = style.slider_thumb.clone();
    let fill_spring_id = gpui::SharedString::from(format!("{id}-fill"));
    let thumb_spring_id = gpui::SharedString::from(format!("{id}-thumb"));

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .px(px(14.0))
        .py(px(10.0))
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
                                    cb_dec(dec_val, cx);
                                })
                        })
                        .child("−"),
                )
                .child(
                    div()
                        .relative()
                        .w(px(TRACK_W))
                        .h(px(TRACK_H))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w_full()
                                .h(px(6.0))
                                .rounded_full()
                                .bg(theme.input_bg)
                                .overflow_hidden()
                                .child(div().h_full().rounded_full().bg(theme.accent).with_spring(
                                    fill_spring_id,
                                    SpringAnimation::new(spring_cfg).to(TRACK_W * ratio),
                                    |el, w| el.w(px(w.clamp(0.0, TRACK_W))),
                                )),
                        )
                        .child({
                            let has_glass_knob = is_glass && slider_img.is_some();
                            div()
                                .absolute()
                                .top(px((TRACK_H - thumb_h) * 0.5))
                                .w(px(thumb_w))
                                .h(px(thumb_h))
                                .rounded_full()
                                .when(!has_glass_knob, |k| {
                                    k.bg(gpui::white())
                                        .border_2()
                                        .border_color(theme.accent)
                                        .shadow(theme.control_lift_shadow())
                                })
                                .when_some(if is_glass { slider_img } else { None }, |k, g_img| {
                                    k.child(control_glass_bleed_layer(g_img, PILL_SHADOW_PAD))
                                })
                                .with_spring(
                                    thumb_spring_id,
                                    SpringAnimation::new(spring_cfg).to(thumb_left),
                                    move |el, x| el.left(px(x.clamp(0.0, max_thumb_x))),
                                )
                        })
                        .child(div().absolute().inset_0().flex().children(
                            ticks.into_iter().enumerate().map(|(ix, tv)| {
                                let cb_t = cb.clone();
                                div()
                                    .id(gpui::SharedString::from(format!("{id}-tick-{ix}")))
                                    .flex_1()
                                    .h_full()
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cb_t(tv, cx);
                                    })
                            }),
                        )),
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
                                    cb_inc(inc_val, cx);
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
