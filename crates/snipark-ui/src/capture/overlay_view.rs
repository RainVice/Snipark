use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, App, Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Focusable,
    Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    PathBuilder, Pixels, Point as GpuiPoint, Render, RenderImage, ScrollDelta, ScrollEvent,
    SharedString, SpringAnimation, Subscription, Task, Window, WindowControlArea, canvas, div, img,
    point, prelude::*, px, rgb, rgba,
};
use raw_window_handle::HasWindowHandle;
use snipark_capture::{
    AnnotationDocument, AnnotationHandle, AnnotationId, AnnotationItem, AnnotationKind,
    AnnotationTool, AnnotationToolGroup, CaptureExportStyle, DEFAULT_PALETTE, DisplaySnapshot,
    OcrResult, PixelBuffer, PixelRect, ResizeHandle, RgbaColor, SelectionState, SpotlightHole,
    ToolSizeMemory, WindowSnapRect, apply_export_style, composite_virtual_pixel_rect,
    compute_blur_preview_blocks, compute_mosaic_blocks, compute_mosaic_stroke_blocks,
    compute_spotlight_veil_rects, extract_magnifier_callout_patch, extract_virtual_magnifier_patch,
    flatten_annotations, frontmost_window_at, hit_test_window_stack,
};
use snipark_domain::{
    CaptureSettings, EntryId, GlassEngine, GlassSettings, Rect, ResolvedLocale, ThemeMode,
};
use snipark_i18n::{TextKey, t};
use snipark_platform::{BackdropRgba, capture_own_window_region_rgba};

use crate::capture::controller::CaptureCoordinator;
use crate::shared::config_store::{DismissPanel, resolve_adaptive_panel_dark};
use crate::shared::event_wake::{bgra_to_render_image, drop_render_image, replace_render_image};
use crate::shared::glass_controls::{
    GlassControlPalette, glass_drag_capsule_layer, glass_resting_pill, glass_slider_visual,
    glass_snell_droplet_layer,
};
use crate::shared::icons::{Icon, icon};
use crate::shared::liquid_glass::{
    SPRING_POPOVER_ENTER, compute_segment_drag_geometry, synthesize_dock_glass_surface,
    synthesize_exterior_selection_shadow, synthesize_segmented_lens_droplet,
    synthesize_slider_lens_droplet,
};
use crate::shared::text_input::TextInput;
use crate::shared::theme::ThemeTokens;
use crate::shared::translation::{
    InlineTranslationActions, InlineTranslationState, render_inline_translation_card,
};

/// Transparent outer elevation shadow margin around the standalone Liquid Glass editor window.
pub const EDITOR_GLASS_PAD: f32 = 14.0;

const HANDLE_HIT_RADIUS_LOGICAL: f32 = 10.0;
const HANDLE_VISUAL_SIZE: f32 = 8.0;
const DOCK_GLASS_PAD: f32 = 16.0;
const CAPTURE_STRIP_PAD: f32 = 10.0;
const SLIDER_STRIP_PAD: f32 = 8.0;
const TOOL_TRACK_H: f32 = 34.0;
const TOOL_LENS_H: f32 = 36.0;
const SEG_LENS_H: f32 = 32.0;
const SLIDER_BAR_H: f32 = 6.0;
const SLIDER_KNOB_W: f32 = 22.0;
const SLIDER_KNOB_H: f32 = 14.0;
const SLIDER_LENS_W: f32 = 36.0;
const SLIDER_LENS_H: f32 = 24.0;
const TOOL_SLOT_SINGLE_W: f32 = 32.0;
const TOOL_SLOT_DROP_W: f32 = 42.0;
const TOOL_SLOT_GAP: f32 = 2.0;
const MAIN_DOCK_H: f32 = 44.0;
const PROP_DOCK_H: f32 = 40.0;
const SIDE_PILL_W: f32 = 40.0;
const SIDE_PILL_H: f32 = 148.0;
const SIZE_SLIDER_W: f32 = 104.0;

pub fn mosaic_block_size_for_stroke(stroke: f32, scale_x: f32) -> u32 {
    let logical_block = (6.0 + stroke.clamp(1.0, 24.0) * 1.6).clamp(6.0, 44.0);
    (logical_block * scale_x.max(1.0)).round().clamp(6.0, 64.0) as u32
}

pub fn blur_radius_for_stroke(stroke: f32, scale_x: f32) -> u32 {
    let logical_r = (3.0 + stroke.clamp(1.0, 24.0) * 1.25).clamp(4.0, 32.0);
    (logical_r * scale_x.max(1.0)).round().clamp(4.0, 36.0) as u32
}

#[derive(Debug, Clone)]
enum OverlayDrag {
    None,
    Selection,
    Drawing {
        start_px: (f32, f32),
        points: Vec<(f32, f32)>,
    },
    MovingAnnotation {
        last_px: (f32, f32),
    },
    ResizingAnnotation {
        handle: AnnotationHandle,
    },
    Erasing {
        checkpoint_needed: bool,
    },
}

/// Real Settings-page 2-frame track strip capture + synthesized Snell's-law Liquid Glass water
/// droplet cache attached to an active `CaptureUiDrag` (`ToolTrack`, `Segment`, or `SizeSlider`).
#[derive(Clone, Default)]
struct UiStripLensState {
    drag_epoch: u64,
    strip_capture_pending: bool,
    strip: Option<BackdropRgba>,
    strip_w: f32,
    strip_h: f32,
    pad_l: f32,
    pad_t: f32,
    lens_key: Option<(i32, i32, bool, bool, GlassSettings)>,
    lens_img: Option<Arc<RenderImage>>,
}

impl UiStripLensState {
    fn release(&mut self, window: Option<&mut Window>, cx: &mut App) {
        drop_render_image(&mut self.lens_img, window, cx);
        self.lens_key = None;
        self.strip = None;
    }
}

#[derive(Clone)]
enum CaptureUiDrag {
    None,
    ToolTrack {
        track_left: f32,
        rects: Vec<(f32, f32)>,
        start_x: f32,
        initial_idx: usize,
        hover_idx: usize,
        center_x: f32,
        pill_w: f32,
        moved: bool,
        clicked_caret: bool,
        lens: UiStripLensState,
    },
    Segment {
        control_id: &'static str,
        track_left: f32,
        rects: Vec<(f32, f32)>,
        start_x: f32,
        initial_idx: usize,
        hover_idx: usize,
        center_x: f32,
        pill_w: f32,
        moved: bool,
        lens: UiStripLensState,
    },
    SizeSlider {
        tool: AnnotationTool,
        track_left: f32,
        track_width: f32,
        min_val: f32,
        max_val: f32,
        step: f32,
        current_ratio: f32,
        lens: UiStripLensState,
    },
}

impl CaptureUiDrag {
    fn lens_state(&self) -> Option<&UiStripLensState> {
        match self {
            Self::None => None,
            Self::ToolTrack { lens, .. }
            | Self::Segment { lens, .. }
            | Self::SizeSlider { lens, .. } => Some(lens),
        }
    }

    fn lens_state_mut(&mut self) -> Option<&mut UiStripLensState> {
        match self {
            Self::None => None,
            Self::ToolTrack { lens, .. }
            | Self::Segment { lens, .. }
            | Self::SizeSlider { lens, .. } => Some(lens),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WheelHudToast {
    pub label: String,
    pub value: String,
    pub swatch: Option<RgbaColor>,
    pub expires_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DockGlassKey {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    r: i32,
    is_dark: bool,
    glass: GlassSettings,
    refresh_gen: u64,
}

#[derive(Default)]
struct CachedDockGlass {
    key: Option<DockGlassKey>,
    image: Option<Arc<RenderImage>>,
    luma: f32,
}

impl CachedDockGlass {
    fn invalidate_key(&mut self) {
        self.key = None;
    }

    fn release(&mut self, window: Option<&mut Window>, cx: &mut App) {
        drop_render_image(&mut self.image, window, cx);
        self.key = None;
    }
}

fn tool_slot_rects_with_dims(single_w: f32, drop_w: f32, gap: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::with_capacity(AnnotationToolGroup::ALL.len());
    let mut x = 0.0f32;
    for &group in AnnotationToolGroup::ALL {
        let w = if group.has_dropdown() {
            drop_w
        } else {
            single_w
        };
        out.push((x, w));
        x += w + gap;
    }
    out
}

fn synthetic_editor_backdrop(is_dark: bool) -> PixelBuffer {
    let w = 64u32;
    let h = 64u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        let fy = y as f32 / (h - 1) as f32;
        for x in 0..w {
            let fx = x as f32 / (w - 1) as f32;
            let (r, g, b) = if is_dark {
                (
                    (22.0 + fx * 18.0 + fy * 10.0) as u8,
                    (28.0 + fx * 20.0 + fy * 14.0) as u8,
                    (44.0 + fx * 28.0 + fy * 18.0) as u8,
                )
            } else {
                (
                    (228.0 + fx * 18.0 - fy * 8.0) as u8,
                    (234.0 + fx * 16.0 - fy * 6.0) as u8,
                    (246.0 + fx * 8.0 - fy * 4.0) as u8,
                )
            };
            let idx = ((y * w + x) * 4) as usize;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }
    PixelBuffer {
        width: w,
        height: h,
        rgba,
    }
}

fn scroll_steps(ev: &ScrollEvent) -> i32 {
    let dy = match ev.delta {
        ScrollDelta::Lines(p) => p.y,
        ScrollDelta::Pixels(p) => p.y.as_f32() / 24.0,
    };
    if dy.abs() < 0.01 {
        0
    } else if dy > 0.0 {
        1
    } else {
        -1
    }
}

struct CaptureTooltip(&'static str);

impl Render for CaptureTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(9.0))
            .py(px(4.0))
            .rounded(px(8.0))
            .bg(rgba(0x0F172AE8))
            .border_1()
            .border_color(rgba(0xFFFFFF24))
            .text_size(px(11.0))
            .text_color(rgb(0xF8FAFC))
            .child(self.0)
    }
}

/// Metadata for one monitor inside a shared multi-monitor `CaptureSessionState`.
#[derive(Debug, Clone)]
pub struct SessionDisplayMeta {
    pub logical_bounds: Rect,
    pub physical_bounds: PixelRect,
    pub scale_factor: f32,
    pub image: Arc<PixelBuffer>,
}

/// Shared state across ALL per-monitor fullscreen `CaptureOverlayView` windows (and single-window
/// `editor_only` sessions), enabling seamless cross-monitor drag selection, moving, resizing,
/// annotating, and composited export while preserving per-monitor borderless native HWNDs (`D09`).
pub struct CaptureSessionState {
    pub displays: Vec<SessionDisplayMeta>,
    pub display_pairs: Vec<(PixelRect, Arc<PixelBuffer>)>,
    pub snap_windows: Arc<Vec<WindowSnapRect>>,
    pub settings: CaptureSettings,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
    pub editor_only: bool,
    pub source_entry_ref: Option<(EntryId, u64)>,

    pub selection: SelectionState,
    pub hover_snap_stack: Vec<PixelRect>,
    pub hover_snap_level: usize,
    pub active_display_idx: usize,
    pub cursor_phys: (i32, i32),

    // PixPin-parity right-side export presentation controls
    pub corner_radius: u32,
    pub last_nonzero_corner_radius: u32,
    pub shadow_enabled: bool,
    pub shadow_blur: u32,
    pub refresh_holding: bool,
    pub refresh_count: u64,

    pub annot_mode: bool,
    pub active_tool: AnnotationTool,
    pub active_color: RgbaColor,
    pub active_stroke: f32,
    pub active_font_size: f32,
    pub tool_sizes: ToolSizeMemory,
    pub shape_filled: bool,
    pub spotlight_ellipse: bool,
    pub mosaic_brush_mode: bool,
    pub magnifier_zoom: f32,
    pub group_last_tool: [AnnotationTool; 8],
    pub open_tool_dropdown: Option<AnnotationToolGroup>,
    pub annotations: AnnotationDocument,
    pub hovered_ann_id: Option<AnnotationId>,
    pub last_wheel_checkpoint_id: Option<AnnotationId>,
    pub wheel_hud: Option<WheelHudToast>,
    drag: OverlayDrag,
    pub draft_item: Option<AnnotationItem>,
    /// Active multi-segment vertices while using `AnnotationTool::Polyline`.
    pub polyline_points: Vec<(f32, f32)>,

    pub pending_text_pos: Option<(f32, f32)>,
    pub pending_text_display_idx: Option<usize>,
    /// When `Some(id)`, the inline on-canvas editor is modifying an existing `Text` annotation in place.
    pub editing_text_id: Option<AnnotationId>,

    pub ocr_result: Option<OcrResult>,
    pub ocr_loading: bool,
    pub translation_state: InlineTranslationState,

    pub magnifier_patch: Option<PixelBuffer>,
    pub magnifier_last_px: Option<(i32, i32)>,
    pub magnifier_hex: String,
    pub magnifier_rgb: String,
}

impl CaptureSessionState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        displays: Vec<DisplaySnapshot>,
        snap_windows: Arc<Vec<WindowSnapRect>>,
        settings: CaptureSettings,
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        glass: GlassSettings,
        initial_tool: AnnotationTool,
        initial_color: RgbaColor,
        initial_stroke: f32,
        editor_only: bool,
        source_entry_ref: Option<(EntryId, u64)>,
    ) -> Self {
        let metas: Vec<SessionDisplayMeta> = displays
            .into_iter()
            .map(|d| SessionDisplayMeta {
                logical_bounds: d.logical_bounds,
                physical_bounds: d.physical_bounds,
                scale_factor: d.scale_factor,
                image: Arc::new(d.image),
            })
            .collect();
        let display_rects: Vec<PixelRect> = metas.iter().map(|m| m.physical_bounds).collect();
        let display_pairs: Vec<(PixelRect, Arc<PixelBuffer>)> = metas
            .iter()
            .map(|m| (m.physical_bounds, m.image.clone()))
            .collect();
        let init_cursor = metas
            .first()
            .map(|m| (m.physical_bounds.x, m.physical_bounds.y))
            .unwrap_or((0, 0));

        let mut selection = SelectionState::new(display_rects);
        if editor_only {
            selection.select_all_displays();
        }
        let mut group_last_tool = [
            AnnotationToolGroup::Select.default_tool(),
            AnnotationToolGroup::Shapes.default_tool(),
            AnnotationToolGroup::Draw.default_tool(),
            AnnotationToolGroup::Lines.default_tool(),
            AnnotationToolGroup::Text.default_tool(),
            AnnotationToolGroup::Redact.default_tool(),
            AnnotationToolGroup::Counter.default_tool(),
            AnnotationToolGroup::Eraser.default_tool(),
        ];
        group_last_tool[initial_tool.group().index()] = initial_tool;
        let tool_sizes = ToolSizeMemory::new(initial_stroke);
        let active_stroke = if matches!(
            initial_tool,
            AnnotationTool::Text | AnnotationTool::Magnifier | AnnotationTool::Select
        ) {
            initial_stroke.clamp(1.0, 24.0)
        } else {
            tool_sizes.get(initial_tool)
        };

        let mut state = Self {
            displays: metas,
            display_pairs,
            snap_windows,
            settings,
            locale,
            theme_mode,
            glass,
            editor_only,
            source_entry_ref,
            selection,
            hover_snap_stack: Vec::new(),
            hover_snap_level: 0,
            active_display_idx: 0,
            cursor_phys: init_cursor,
            corner_radius: 0,
            last_nonzero_corner_radius: 14,
            shadow_enabled: false,
            shadow_blur: 22,
            refresh_holding: false,
            refresh_count: 0,
            annot_mode: editor_only,
            active_tool: initial_tool,
            active_color: initial_color,
            active_stroke,
            active_font_size: tool_sizes.get(AnnotationTool::Text),
            tool_sizes,
            shape_filled: false,
            spotlight_ellipse: false,
            mosaic_brush_mode: false,
            magnifier_zoom: 2.0,
            group_last_tool,
            open_tool_dropdown: None,
            annotations: AnnotationDocument::new(),
            hovered_ann_id: None,
            last_wheel_checkpoint_id: None,
            wheel_hud: None,
            drag: OverlayDrag::None,
            draft_item: None,
            polyline_points: Vec::new(),
            pending_text_pos: None,
            pending_text_display_idx: None,
            editing_text_id: None,
            ocr_result: None,
            ocr_loading: false,
            translation_state: InlineTranslationState::Idle,
            magnifier_patch: None,
            magnifier_last_px: None,
            magnifier_hex: "#000000".into(),
            magnifier_rgb: "0, 0, 0".into(),
        };
        state.update_magnifier_at(init_cursor);
        state
    }

    pub fn is_dragging(&self) -> bool {
        !matches!(self.drag, OverlayDrag::None)
    }

    pub fn sync_active_tool_size_from_memory(&mut self) {
        match self.active_tool {
            AnnotationTool::Select => {}
            AnnotationTool::Text => {
                self.active_font_size = self.tool_sizes.get(AnnotationTool::Text);
            }
            AnnotationTool::Magnifier => {
                self.magnifier_zoom = self.tool_sizes.get(AnnotationTool::Magnifier);
            }
            tool => {
                self.active_stroke = self.tool_sizes.get(tool);
            }
        }
    }

    pub fn set_tool_size(&mut self, tool: AnnotationTool, value: f32) -> f32 {
        let clamped = self.tool_sizes.set(tool, value);
        match tool {
            AnnotationTool::Text => self.active_font_size = clamped,
            AnnotationTool::Magnifier => self.magnifier_zoom = clamped,
            _ if tool == self.active_tool => self.active_stroke = clamped,
            _ => {}
        }
        clamped
    }

    pub fn adjust_tool_size(&mut self, tool: AnnotationTool, step: i32) -> Option<f32> {
        let next = self.tool_sizes.adjust(tool, step)?;
        match tool {
            AnnotationTool::Text => self.active_font_size = next,
            AnnotationTool::Magnifier => self.magnifier_zoom = next,
            _ if tool == self.active_tool => self.active_stroke = next,
            _ => {}
        }
        Some(next)
    }

    pub fn toggle_corner_radius(&mut self) -> u32 {
        if self.corner_radius > 0 {
            self.last_nonzero_corner_radius = self.corner_radius.clamp(2, 48);
            self.corner_radius = 0;
        } else {
            self.corner_radius = self.last_nonzero_corner_radius.clamp(2, 48);
        }
        self.corner_radius
    }

    pub fn adjust_corner_radius(&mut self, step: i32) -> Option<u32> {
        if step == 0 {
            return None;
        }
        let next = (self.corner_radius as i32 + step * 2).clamp(0, 48) as u32;
        if next == self.corner_radius {
            return None;
        }
        self.corner_radius = next;
        if next > 0 {
            self.last_nonzero_corner_radius = next;
        }
        Some(next)
    }

    pub fn toggle_shadow(&mut self) -> bool {
        self.shadow_enabled = !self.shadow_enabled;
        self.shadow_enabled
    }

    pub fn adjust_shadow_blur(&mut self, step: i32) -> Option<u32> {
        if step == 0 {
            return None;
        }
        if !self.shadow_enabled && step > 0 {
            self.shadow_enabled = true;
            return Some(self.shadow_blur);
        }
        let next = (self.shadow_blur as i32 + step * 2).clamp(8, 44) as u32;
        if next == self.shadow_blur && self.shadow_enabled {
            return None;
        }
        self.shadow_enabled = true;
        self.shadow_blur = next;
        Some(next)
    }

    pub fn display_index_at(&self, pt: (i32, i32)) -> usize {
        self.displays
            .iter()
            .position(|d| d.physical_bounds.contains_point(pt.0, pt.1))
            .unwrap_or(
                self.active_display_idx
                    .min(self.displays.len().saturating_sub(1)),
            )
    }

    /// Which monitor owns the top-left dimensions HUD pill for `sel`.
    pub fn hud_owner_display_index(&self, sel: PixelRect) -> usize {
        if let Some(idx) = self
            .displays
            .iter()
            .position(|d| d.physical_bounds.contains_point(sel.x, sel.y))
        {
            return idx;
        }
        self.displays
            .iter()
            .position(|d| sel.intersection(d.physical_bounds).is_some())
            .unwrap_or(0)
    }

    /// Which monitor owns the right-side 4-control vertical pill (anchored near top-right of `sel`).
    pub fn side_owner_display_index(&self, sel: PixelRect) -> usize {
        let tr_x = sel.right().saturating_sub(1);
        let tr_y = sel.y;
        if let Some(idx) = self
            .displays
            .iter()
            .position(|d| d.physical_bounds.contains_point(tr_x, tr_y))
        {
            return idx;
        }
        self.toolbar_owner_display_index(sel)
    }

    /// Which monitor owns the floating PixPin toolbar & OCR card for `sel`.
    pub fn toolbar_owner_display_index(&self, sel: PixelRect) -> usize {
        let br_x = sel.right().saturating_sub(1);
        let br_y = sel.bottom().saturating_sub(1);
        if let Some(idx) = self
            .displays
            .iter()
            .position(|d| d.physical_bounds.contains_point(br_x, br_y))
        {
            return idx;
        }
        self.displays
            .iter()
            .rposition(|d| sel.intersection(d.physical_bounds).is_some())
            .unwrap_or(0)
    }

    fn build_flattened_selection(&self) -> Option<(PixelRect, PixelBuffer)> {
        let pr = self.selection.rect?;
        if pr.is_empty() {
            return None;
        }
        let cropped = composite_virtual_pixel_rect(&self.display_pairs, pr).ok()?;
        if self.annotations.is_empty() {
            return Some((pr, cropped));
        }
        let mut local_doc = self.annotations.clone();
        for item in &mut local_doc.items {
            item.translate(-(pr.x as f32), -(pr.y as f32));
        }
        Some((pr, flatten_annotations(&cropped, &local_doc, None)))
    }

    /// Raw flattened image without outer shadow padding for crisp OCR text recognition.
    pub fn build_ocr_image(&self) -> Option<PixelBuffer> {
        self.build_flattened_selection().map(|(_, buf)| buf)
    }

    /// Final exported/copied/pinned image including annotations, anti-aliased rounded corners,
    /// and transparent-padded elevation drop shadow when enabled.
    pub fn build_exported_image(&self) -> Option<PixelBuffer> {
        let (pr, flattened) = self.build_flattened_selection()?;
        let owner_scale = self
            .displays
            .get(self.hud_owner_display_index(pr))
            .map(|d| d.scale_factor)
            .unwrap_or(1.0);
        let style = CaptureExportStyle {
            corner_radius_px: self.corner_radius as f32 * owner_scale.max(1.0),
            shadow_enabled: self.shadow_enabled,
            shadow_blur_px: self.shadow_blur as f32 * owner_scale.max(1.0),
        };
        Some(apply_export_style(&flattened, style))
    }

    pub fn update_magnifier_at(&mut self, virt_pt: (i32, i32)) -> bool {
        if !self.settings.show_magnifier || self.editor_only {
            return false;
        }
        if self.magnifier_last_px == Some(virt_pt) {
            return false;
        }
        self.magnifier_last_px = Some(virt_pt);
        let (patch, center) =
            extract_virtual_magnifier_patch(&self.display_pairs, virt_pt.0, virt_pt.1, 7);
        self.magnifier_hex = center.to_hex();
        self.magnifier_rgb = format!("{}, {}, {}", center.r, center.g, center.b);
        self.magnifier_patch = Some(patch);
        true
    }

    pub fn cycle_hover_snap_level(&mut self, delta: isize) -> bool {
        if self.annot_mode || self.selection.rect.is_some() || self.hover_snap_stack.len() <= 1 {
            return false;
        }
        let len = self.hover_snap_stack.len() as isize;
        let next = (self.hover_snap_level as isize + delta).clamp(0, len - 1) as usize;
        if next != self.hover_snap_level {
            self.hover_snap_level = next;
            self.selection.hover_snap = self.hover_snap_stack.get(next).copied();
            return true;
        }
        false
    }

    pub fn set_refresh_hud(&mut self, continuous_hold: bool) {
        let (label_key, swatch, ttl_ms) = if continuous_hold {
            (
                TextKey::CaptureSideRefreshActive,
                Some(RgbaColor::rgb(0x38, 0xBD, 0xF8)),
                480u64,
            )
        } else {
            (TextKey::CaptureSideRefreshed, None, 1050u64)
        };
        self.wheel_hud = Some(WheelHudToast {
            label: t(self.locale, label_key).to_string(),
            value: String::new(),
            swatch,
            expires_at: Instant::now() + Duration::from_millis(ttl_ms),
        });
    }

    /// Merges newly probed deep UIA/AX child element rects for `parent_id` into `snap_windows`
    /// (deduplicated) and immediately refreshes `hover_snap_stack` + `hover_snap` under `cursor_phys`.
    pub fn merge_probed_ui_elements(
        &mut self,
        parent_id: u64,
        parent_z: i32,
        display_logical: Rect,
        display_phys: PixelRect,
        probed: Vec<PixelRect>,
    ) -> bool {
        if self.editor_only || self.annot_mode || self.selection.rect.is_some() || probed.is_empty()
        {
            return false;
        }
        let scale =
            (display_phys.width.max(1) as f32 / display_logical.size.width.max(1.0)).max(1.0);
        let wins = Arc::make_mut(&mut self.snap_windows);
        let mut next_id = wins
            .iter()
            .map(|w| w.window_id)
            .max()
            .unwrap_or(0x9000_0000_0000_0000)
            .max(0x9000_0000_0000_0000)
            .wrapping_add(1);
        let mut added = false;
        // `probed` is ordered `[deepest, ..., outer]`, so assign deeper depths to earlier items
        let total = probed.len() as u16;
        for (i, rect) in probed.into_iter().enumerate() {
            let dup = wins.iter().any(|w| {
                w.parent_window_id == Some(parent_id)
                    && w.physical_bounds.is_some_and(|pb| {
                        (pb.x - rect.x).abs() <= 2
                            && (pb.y - rect.y).abs() <= 2
                            && (pb.right() - rect.right()).abs() <= 2
                            && (pb.bottom() - rect.bottom()).abs() <= 2
                    })
            });
            if dup {
                continue;
            }
            let depth = 8u16.saturating_add(total.saturating_sub(i as u16));
            wins.push(WindowSnapRect {
                window_id: next_id,
                parent_window_id: Some(parent_id),
                depth,
                logical_bounds: Rect::new(
                    rect.x as f32 / scale,
                    rect.y as f32 / scale,
                    rect.width as f32 / scale,
                    rect.height as f32 / scale,
                ),
                physical_bounds: Some(rect),
                z_order: parent_z,
                title: None,
            });
            next_id = next_id.wrapping_add(1);
            added = true;
        }
        let next_stack = hit_test_window_stack(
            self.cursor_phys,
            display_logical,
            display_phys,
            self.selection.virtual_bounds,
            &self.snap_windows,
        );
        if added || next_stack != self.hover_snap_stack {
            self.hover_snap_stack = next_stack;
            self.hover_snap_level = 0;
            self.selection.hover_snap = self.hover_snap_stack.first().copied();
            return true;
        }
        false
    }

    pub fn commit_polyline(&mut self, scale_px: f32) {
        if self.polyline_points.len() >= 2 {
            let pts = std::mem::take(&mut self.polyline_points);
            self.annotations.add_item(
                self.active_color,
                self.active_stroke * scale_px.max(1.0),
                AnnotationKind::Polyline { points: pts },
            );
        } else {
            self.polyline_points.clear();
        }
        self.draft_item = None;
    }

    fn update_draft_item(
        &mut self,
        start: (f32, f32),
        cur: (f32, f32),
        pts: &[(f32, f32)],
        scale_px: f32,
    ) {
        let sx = scale_px.max(1.0);
        let kind = match self.active_tool {
            AnnotationTool::Rect => AnnotationKind::Rect {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
                filled: self.shape_filled,
            },
            AnnotationTool::Ellipse => AnnotationKind::Ellipse {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
                filled: self.shape_filled,
            },
            AnnotationTool::Spotlight => AnnotationKind::Spotlight {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
                ellipse: self.spotlight_ellipse,
            },
            AnnotationTool::Arrow => AnnotationKind::Arrow {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
            },
            AnnotationTool::Line => AnnotationKind::Line {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
            },
            AnnotationTool::Magnifier => AnnotationKind::Magnifier {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
                zoom: self.magnifier_zoom,
            },
            AnnotationTool::Brush => AnnotationKind::Brush {
                points: pts.to_vec(),
            },
            AnnotationTool::Highlighter => AnnotationKind::Highlighter {
                points: pts.to_vec(),
            },
            AnnotationTool::Blur => AnnotationKind::Blur {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
                radius: blur_radius_for_stroke(self.active_stroke, sx),
            },
            AnnotationTool::Mosaic => {
                let block_size = mosaic_block_size_for_stroke(self.active_stroke, sx);
                if self.mosaic_brush_mode {
                    AnnotationKind::MosaicStroke {
                        points: pts.to_vec(),
                        brush_width: (self.active_stroke * 5.0 * sx).max(18.0),
                        block_size,
                    }
                } else {
                    AnnotationKind::Mosaic {
                        x0: start.0,
                        y0: start.1,
                        x1: cur.0,
                        y1: cur.1,
                        block_size,
                    }
                }
            }
            AnnotationTool::SolidRedact => AnnotationKind::SolidRedact {
                x0: start.0,
                y0: start.1,
                x1: cur.0,
                y1: cur.1,
            },
            _ => return,
        };
        self.draft_item = Some(AnnotationItem {
            id: self.annotations.allocate_id(),
            color: self.active_color,
            stroke_width: self.active_stroke * sx,
            kind,
        });
    }
}

/// Origin and pixel-to-UI scale transform for `paint_annotation_items`.
/// `source_origin` is the pixel-space origin of `source_image` (`(0.0, 0.0)` for single-image
/// pins/editors, or `(disp_phys.x, disp_phys.y)` for a monitor inside a virtual multi-monitor session).
#[derive(Debug, Clone, Copy)]
pub struct AnnotationViewport {
    pub origin_x: f32,
    pub origin_y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub source_origin_x: f32,
    pub source_origin_y: f32,
    /// Optional UI-space clip bounds `(left, top, right, bottom)` for Spotlight dimming
    /// (matches active selection rectangle so spotlights never double-dim outside selection).
    pub clip_bounds: Option<(f32, f32, f32, f32)>,
}

/// Shared vector preview renderer reused identically by Screenshot Overlay and Pin Window inline annotation.
/// Renders real pixel-averaged Mosaic/MosaicStroke, smooth frosted Gaussian Blur, Spotlight dimming,
/// circular zoomed Magnifier callouts, Polyline, Shapes (hollow & filled), Arrows, Brush, Highlighter,
/// SolidRedact, and Counters matching `flatten_annotations` 1:1.
#[allow(clippy::too_many_arguments)]
pub fn paint_annotation_items(
    window: &mut Window,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<AnnotationId>,
    hovered_id: Option<AnnotationId>,
    viewport: AnnotationViewport,
    source_image: Option<&PixelBuffer>,
) {
    let AnnotationViewport {
        origin_x,
        origin_y,
        scale_x,
        scale_y,
        source_origin_x,
        source_origin_y,
        clip_bounds,
    } = viewport;
    let to_ui = |ix: f32, iy: f32| -> GpuiPoint<Pixels> {
        point(px(origin_x + ix * scale_x), px(origin_y + iy * scale_y))
    };

    // 1. Paint exact geometric Spotlight dimming veil (0.000px offset for any number of rect/ellipse spotlights).
    let spotlights: Vec<(f32, f32, f32, f32, bool, RgbaColor, f32)> = items
        .iter()
        .chain(draft)
        .filter_map(|item| match item.kind {
            AnnotationKind::Spotlight {
                x0,
                y0,
                x1,
                y1,
                ellipse,
            } => Some((x0, y0, x1, y1, ellipse, item.color, item.stroke_width)),
            _ => None,
        })
        .collect();
    if !spotlights.is_empty() {
        let win_sz = window.viewport_size();
        let vw = win_sz.width.as_f32();
        let vh = win_sz.height.as_f32();
        let (clip_l, clip_t, clip_r, clip_b) = clip_bounds
            .map(|(l, t, r, b)| {
                (
                    l.clamp(0.0, vw),
                    t.clamp(0.0, vh),
                    r.clamp(0.0, vw),
                    b.clamp(0.0, vh),
                )
            })
            .unwrap_or((0.0, 0.0, vw, vh));
        let veil = rgba(0x00000094);
        let holes: Vec<SpotlightHole> = spotlights
            .iter()
            .map(|&(x0, y0, x1, y1, ellipse, _, _)| SpotlightHole {
                left: origin_x + x0.min(x1) * scale_x,
                top: origin_y + y0.min(y1) * scale_y,
                right: origin_x + x0.max(x1) * scale_x,
                bottom: origin_y + y0.max(y1) * scale_y,
                ellipse,
            })
            .collect();
        for rect in compute_spotlight_veil_rects(clip_l, clip_t, clip_r, clip_b, &holes) {
            window.paint_quad(gpui::fill(
                Bounds::new(
                    point(px(rect.left), px(rect.top)),
                    gpui::size(px(rect.width), px(rect.height)),
                ),
                veil,
            ));
        }
        for &(x0, y0, x1, y1, ellipse, color, stroke) in &spotlights {
            let col: Hsla = rgba((color.to_u32_rgb() << 8) | u32::from(color.a)).into();
            let sw = (stroke * scale_x.min(scale_y)).clamp(1.5, 5.0);
            if ellipse {
                let cx = origin_x + (x0 + x1) * 0.5 * scale_x;
                let cy = origin_y + (y0 + y1) * 0.5 * scale_y;
                let rx = ((x1 - x0).abs() * 0.5 * scale_x).max(1.0);
                let ry = ((y1 - y0).abs() * 0.5 * scale_y).max(1.0);
                let mut builder = PathBuilder::stroke(px(sw));
                for i in 0..=40 {
                    let ang = (i as f32 / 40.0) * std::f32::consts::TAU;
                    let p = point(px(cx + rx * ang.cos()), px(cy + ry * ang.sin()));
                    if i == 0 {
                        builder.move_to(p);
                    } else {
                        builder.line_to(p);
                    }
                }
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, col);
                }
            } else {
                let lx = origin_x + x0.min(x1) * scale_x;
                let ty = origin_y + y0.min(y1) * scale_y;
                let w = ((x1 - x0).abs() * scale_x).max(1.0);
                let h = ((y1 - y0).abs() * scale_y).max(1.0);
                window.paint_quad(gpui::quad(
                    Bounds::new(point(px(lx), px(ty)), gpui::size(px(w), px(h))),
                    px(2.0),
                    gpui::transparent_black(),
                    gpui::Edges::all(px(sw)),
                    col,
                    gpui::BorderStyle::Solid,
                ));
            }
        }
    }

    for (idx, item) in items.iter().chain(draft).enumerate() {
        let is_draft = idx >= items.len();
        let col: Hsla = rgba((item.color.to_u32_rgb() << 8) | u32::from(item.color.a)).into();
        let sw = (item.stroke_width * scale_x.min(scale_y)).max(1.2);

        match &item.kind {
            AnnotationKind::Spotlight { .. } => {}
            AnnotationKind::Rect {
                x0,
                y0,
                x1,
                y1,
                filled,
            } => {
                let lx = origin_x + x0.min(*x1) * scale_x;
                let ty = origin_y + y0.min(*y1) * scale_y;
                let w = ((x1 - x0).abs() * scale_x).max(1.0);
                let h = ((y1 - y0).abs() * scale_y).max(1.0);
                let bounds = Bounds::new(point(px(lx), px(ty)), gpui::size(px(w), px(h)));
                if *filled {
                    window.paint_quad(gpui::fill(bounds, col));
                } else {
                    window.paint_quad(gpui::quad(
                        bounds,
                        px(2.0),
                        gpui::transparent_black(),
                        gpui::Edges::all(px(sw)),
                        col,
                        gpui::BorderStyle::Solid,
                    ));
                }
            }
            AnnotationKind::Ellipse {
                x0,
                y0,
                x1,
                y1,
                filled,
            } => {
                let cx = origin_x + (*x0 + *x1) * 0.5 * scale_x;
                let cy = origin_y + (*y0 + *y1) * 0.5 * scale_y;
                let rx = ((x1 - x0).abs() * 0.5 * scale_x).max(1.0);
                let ry = ((y1 - y0).abs() * 0.5 * scale_y).max(1.0);
                let mut builder = if *filled {
                    PathBuilder::fill()
                } else {
                    PathBuilder::stroke(px(sw))
                };
                let steps = 40;
                for i in 0..=steps {
                    let ang = (i as f32 / steps as f32) * std::f32::consts::TAU;
                    let p = point(px(cx + rx * ang.cos()), px(cy + ry * ang.sin()));
                    if i == 0 {
                        builder.move_to(p);
                    } else {
                        builder.line_to(p);
                    }
                }
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, col);
                }
            }
            AnnotationKind::Line { x0, y0, x1, y1 } => {
                let mut b = PathBuilder::stroke(px(sw));
                b.move_to(to_ui(*x0, *y0));
                b.line_to(to_ui(*x1, *y1));
                if let Ok(path) = b.build() {
                    window.paint_path(path, col);
                }
            }
            AnnotationKind::Arrow { x0, y0, x1, y1 } => {
                let p0 = to_ui(*x0, *y0);
                let p1 = to_ui(*x1, *y1);
                let dx = p1.x.as_f32() - p0.x.as_f32();
                let dy = p1.y.as_f32() - p0.y.as_f32();
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let ux = dx / len;
                let uy = dy / len;
                let head_len = (sw * 4.5).clamp(11.0, 30.0).min(len * 0.65);
                let half_w = head_len * 0.58;
                let shaft_end = point(
                    px(p1.x.as_f32() - ux * head_len * 0.72),
                    px(p1.y.as_f32() - uy * head_len * 0.72),
                );
                let mut shaft = PathBuilder::stroke(px(sw));
                shaft.move_to(p0);
                shaft.line_to(shaft_end);
                if let Ok(path) = shaft.build() {
                    window.paint_path(path, col);
                }
                let mut head = PathBuilder::fill();
                head.move_to(p1);
                head.line_to(point(
                    px(p1.x.as_f32() - ux * head_len - uy * half_w),
                    px(p1.y.as_f32() - uy * head_len + ux * half_w),
                ));
                head.line_to(point(
                    px(p1.x.as_f32() - ux * head_len + uy * half_w),
                    px(p1.y.as_f32() - uy * head_len - ux * half_w),
                ));
                head.close();
                if let Ok(path) = head.build() {
                    window.paint_path(path, col);
                }
            }
            AnnotationKind::Polyline { points } | AnnotationKind::Brush { points } => {
                if points.len() >= 2 {
                    let mut b = PathBuilder::stroke(px(sw));
                    for (i, &(px_x, px_y)) in points.iter().enumerate() {
                        if i == 0 {
                            b.move_to(to_ui(px_x, px_y));
                        } else {
                            b.line_to(to_ui(px_x, px_y));
                        }
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, col);
                    }
                }
                if is_draft && matches!(item.kind, AnnotationKind::Polyline { .. }) {
                    for &(vx, vy) in points {
                        let p = to_ui(vx, vy);
                        let dot = Bounds::new(
                            point(px(p.x.as_f32() - 3.5), px(p.y.as_f32() - 3.5)),
                            gpui::size(px(7.0), px(7.0)),
                        );
                        window.paint_quad(gpui::quad(
                            dot,
                            px(3.5),
                            rgb(0xFFFFFF),
                            gpui::Edges::all(px(1.5)),
                            col,
                            gpui::BorderStyle::Solid,
                        ));
                    }
                }
            }
            AnnotationKind::Highlighter { points } => {
                if points.len() >= 2 {
                    let hi: Hsla = rgba((item.color.to_u32_rgb() << 8) | 0x5C).into();
                    let mut b = PathBuilder::stroke(px((sw * 3.5).max(11.0)));
                    for (i, &(px_x, px_y)) in points.iter().enumerate() {
                        if i == 0 {
                            b.move_to(to_ui(px_x, px_y));
                        } else {
                            b.line_to(to_ui(px_x, px_y));
                        }
                    }
                    if let Ok(path) = b.build() {
                        window.paint_path(path, hi);
                    }
                }
            }
            AnnotationKind::Blur {
                x0,
                y0,
                x1,
                y1,
                radius,
            } => {
                if let Some(src) = source_image {
                    let blocks = compute_blur_preview_blocks(
                        src,
                        *x0 - source_origin_x,
                        *y0 - source_origin_y,
                        *x1 - source_origin_x,
                        *y1 - source_origin_y,
                        *radius,
                        1800,
                    );
                    for b in &blocks {
                        let bx = origin_x + (b.x as f32 + source_origin_x) * scale_x;
                        let by = origin_y + (b.y as f32 + source_origin_y) * scale_y;
                        let bw = (b.width as f32 * scale_x).max(1.0);
                        let bh = (b.height as f32 * scale_y).max(1.0);
                        window.paint_quad(gpui::fill(
                            Bounds::new(
                                point(px(bx), px(by)),
                                gpui::size(px(bw + 0.6), px(bh + 0.6)),
                            ),
                            rgb(b.color.to_u32_rgb()),
                        ));
                    }
                }
                if is_draft {
                    let lx = origin_x + x0.min(*x1) * scale_x;
                    let ty = origin_y + y0.min(*y1) * scale_y;
                    let w = ((x1 - x0).abs() * scale_x).max(2.0);
                    let h = ((y1 - y0).abs() * scale_y).max(2.0);
                    window.paint_quad(gpui::quad(
                        Bounds::new(point(px(lx), px(ty)), gpui::size(px(w), px(h))),
                        px(2.0),
                        gpui::transparent_black(),
                        gpui::Edges::all(px(1.2)),
                        rgba(0x38BDF8DD),
                        gpui::BorderStyle::Dashed,
                    ));
                }
            }
            AnnotationKind::Mosaic {
                x0,
                y0,
                x1,
                y1,
                block_size,
            } => {
                if let Some(src) = source_image {
                    let blocks = compute_mosaic_blocks(
                        src,
                        *x0 - source_origin_x,
                        *y0 - source_origin_y,
                        *x1 - source_origin_x,
                        *y1 - source_origin_y,
                        *block_size,
                        Some(2400),
                    );
                    let mut min_x = f32::MAX;
                    let mut min_y = f32::MAX;
                    let mut max_x = f32::MIN;
                    let mut max_y = f32::MIN;
                    for b in &blocks {
                        let bx = origin_x + (b.x as f32 + source_origin_x) * scale_x;
                        let by = origin_y + (b.y as f32 + source_origin_y) * scale_y;
                        let bw = (b.width as f32 * scale_x).max(1.0);
                        let bh = (b.height as f32 * scale_y).max(1.0);
                        min_x = min_x.min(bx);
                        min_y = min_y.min(by);
                        max_x = max_x.max(bx + bw);
                        max_y = max_y.max(by + bh);
                        let cb = Bounds::new(
                            point(px(bx), px(by)),
                            gpui::size(px(bw + 0.5), px(bh + 0.5)),
                        );
                        window.paint_quad(gpui::fill(cb, rgb(b.color.to_u32_rgb())));
                    }
                    if is_draft && max_x > min_x && max_y > min_y {
                        let outline = Bounds::new(
                            point(px(min_x), px(min_y)),
                            gpui::size(px(max_x - min_x), px(max_y - min_y)),
                        );
                        window.paint_quad(gpui::quad(
                            outline,
                            px(1.0),
                            gpui::transparent_black(),
                            gpui::Edges::all(px(1.2)),
                            rgba(0x38BDF8DD),
                            gpui::BorderStyle::Dashed,
                        ));
                    }
                }
            }
            AnnotationKind::MosaicStroke {
                points,
                brush_width,
                block_size,
            } => {
                if let Some(src) = source_image {
                    let local_pts: Vec<(f32, f32)> = points
                        .iter()
                        .map(|&(px_x, px_y)| (px_x - source_origin_x, px_y - source_origin_y))
                        .collect();
                    let blocks = compute_mosaic_stroke_blocks(
                        src,
                        &local_pts,
                        *brush_width,
                        *block_size,
                        Some(2400),
                    );
                    for b in &blocks {
                        let bx = origin_x + (b.x as f32 + source_origin_x) * scale_x;
                        let by = origin_y + (b.y as f32 + source_origin_y) * scale_y;
                        let bw = (b.width as f32 * scale_x).max(1.0);
                        let bh = (b.height as f32 * scale_y).max(1.0);
                        window.paint_quad(gpui::fill(
                            Bounds::new(
                                point(px(bx), px(by)),
                                gpui::size(px(bw + 0.5), px(bh + 0.5)),
                            ),
                            rgb(b.color.to_u32_rgb()),
                        ));
                    }
                }
            }
            AnnotationKind::Magnifier {
                x0,
                y0,
                x1,
                y1,
                zoom,
            } => {
                let cx = origin_x + (*x0 + *x1) * 0.5 * scale_x;
                let cy = origin_y + (*y0 + *y1) * 0.5 * scale_y;
                let r =
                    (((x1 - x0).abs().min((y1 - y0).abs()) * 0.5) * scale_x.min(scale_y)).max(6.0);
                if let Some(src) = source_image
                    && let Some(patch) = extract_magnifier_callout_patch(
                        src,
                        *x0 - source_origin_x,
                        *y0 - source_origin_y,
                        *x1 - source_origin_x,
                        *y1 - source_origin_y,
                        *zoom,
                        36,
                    )
                {
                    let side = patch.width.max(1);
                    let cell = (r * 2.0) / side as f32;
                    let left = cx - r;
                    let top = cy - r;
                    for py in 0..side {
                        for px_i in 0..side {
                            let i = (py as usize * side as usize + px_i as usize) * 4;
                            if patch.rgba[i + 3] > 0 {
                                let c = ((patch.rgba[i] as u32) << 16)
                                    | ((patch.rgba[i + 1] as u32) << 8)
                                    | (patch.rgba[i + 2] as u32);
                                window.paint_quad(gpui::fill(
                                    Bounds::new(
                                        point(
                                            px(left + px_i as f32 * cell),
                                            px(top + py as f32 * cell),
                                        ),
                                        gpui::size(px(cell + 0.6), px(cell + 0.6)),
                                    ),
                                    rgb(c),
                                ));
                            }
                        }
                    }
                }
                let outer = Bounds::new(
                    point(px(cx - r - 1.5), px(cy - r - 1.5)),
                    gpui::size(px((r + 1.5) * 2.0), px((r + 1.5) * 2.0)),
                );
                window.paint_quad(gpui::quad(
                    outer,
                    px(r + 1.5),
                    gpui::transparent_black(),
                    gpui::Edges::all(px((sw + 1.5).clamp(2.5, 6.0))),
                    rgb(0xFFFFFF),
                    gpui::BorderStyle::Solid,
                ));
                let inner = Bounds::new(
                    point(px(cx - r), px(cy - r)),
                    gpui::size(px(r * 2.0), px(r * 2.0)),
                );
                window.paint_quad(gpui::quad(
                    inner,
                    px(r),
                    gpui::transparent_black(),
                    gpui::Edges::all(px(sw.clamp(1.8, 4.5))),
                    col,
                    gpui::BorderStyle::Solid,
                ));
            }
            AnnotationKind::SolidRedact { x0, y0, x1, y1 } => {
                let lx = origin_x + x0.min(*x1) * scale_x;
                let ty = origin_y + y0.min(*y1) * scale_y;
                let w = ((x1 - x0).abs() * scale_x).max(2.0);
                let h = ((y1 - y0).abs() * scale_y).max(2.0);
                let opaque: Hsla = rgb(item.color.to_u32_rgb()).into();
                window.paint_quad(gpui::fill(
                    Bounds::new(point(px(lx), px(ty)), gpui::size(px(w), px(h))),
                    opaque,
                ));
            }
            AnnotationKind::Counter { x, y, radius, .. } => {
                let r = (*radius * scale_x.min(scale_y)).max(10.0);
                let p = to_ui(*x, *y);
                let outer = Bounds::new(
                    point(px(p.x.as_f32() - r - 1.5), px(p.y.as_f32() - r - 1.5)),
                    gpui::size(px((r + 1.5) * 2.0), px((r + 1.5) * 2.0)),
                );
                let inner = Bounds::new(
                    point(px(p.x.as_f32() - r), px(p.y.as_f32() - r)),
                    gpui::size(px(r * 2.0), px(r * 2.0)),
                );
                window.paint_quad(gpui::quad(
                    outer,
                    px(r + 1.5),
                    rgb(0xFFFFFF),
                    gpui::Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    gpui::BorderStyle::Solid,
                ));
                window.paint_quad(gpui::quad(
                    inner,
                    px(r),
                    col,
                    gpui::Edges::all(px(0.0)),
                    gpui::transparent_black(),
                    gpui::BorderStyle::Solid,
                ));
            }
            AnnotationKind::Text { .. } => {}
        }

        if selected_id == Some(item.id) {
            let (bx0, by0, bx1, by1) = item.bounding_box();
            let sb = Bounds::new(
                point(px(origin_x + bx0 * scale_x), px(origin_y + by0 * scale_y)),
                gpui::size(
                    px(((bx1 - bx0) * scale_x).max(6.0)),
                    px(((by1 - by0) * scale_y).max(6.0)),
                ),
            );
            window.paint_quad(gpui::quad(
                sb,
                px(3.0),
                gpui::transparent_black(),
                gpui::Edges::all(px(1.5)),
                rgba(0x3B82F6EE),
                gpui::BorderStyle::Dashed,
            ));
        } else if !is_draft && hovered_id == Some(item.id) {
            let (bx0, by0, bx1, by1) = item.bounding_box();
            let hb = Bounds::new(
                point(
                    px(origin_x + bx0 * scale_x - 2.0),
                    px(origin_y + by0 * scale_y - 2.0),
                ),
                gpui::size(
                    px(((bx1 - bx0) * scale_x + 4.0).max(8.0)),
                    px(((by1 - by0) * scale_y + 4.0).max(8.0)),
                ),
            );
            window.paint_quad(gpui::quad(
                hb,
                px(4.0),
                gpui::transparent_black(),
                gpui::Edges::all(px(1.3)),
                rgba(0x38BDF8CC),
                gpui::BorderStyle::Dashed,
            ));
        }
    }
}

fn sample_image_region_luma(buf: &PixelBuffer, region_px: Rect) -> f32 {
    if buf.width == 0 || buf.height == 0 || buf.rgba.len() < 4 {
        return 0.5;
    }
    let cols = 4u32;
    let rows = 4u32;
    let max_x = (buf.width - 1) as f32;
    let max_y = (buf.height - 1) as f32;
    let mut sum = 0.0f32;
    for ry in 0..rows {
        let fy = (region_px.origin.y + region_px.size.height * ((ry as f32 + 0.5) / rows as f32))
            .clamp(0.0, max_y) as usize;
        for rx in 0..cols {
            let fx = (region_px.origin.x + region_px.size.width * ((rx as f32 + 0.5) / cols as f32))
                .clamp(0.0, max_x) as usize;
            let idx = (fy * buf.width as usize + fx) * 4;
            let r = buf.rgba[idx] as f32 / 255.0;
            let g = buf.rgba[idx + 1] as f32 / 255.0;
            let b = buf.rgba[idx + 2] as f32 / 255.0;
            sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
        }
    }
    sum / (cols * rows) as f32
}

/// Per-monitor borderless fullscreen screenshot & annotation overlay (`G01–G04`, `G06`, `G08`, `D09`),
/// synchronized in real time with all sibling monitor overlays via `Entity<CaptureSessionState>`.
pub struct CaptureOverlayView {
    coordinator: Entity<CaptureCoordinator>,
    session: Entity<CaptureSessionState>,
    display_index: usize,
    display_logical_bounds: Rect,
    display_physical_bounds: PixelRect,
    display_scale_factor: f32,
    display_image: Arc<PixelBuffer>,
    /// Live desktop backdrop cropped behind the standalone editor window (`editor_only == true`)
    /// so scrolling/history editing renders as Settings-grade frosted Liquid Glass (zero black box!).
    editor_backdrop: Option<Arc<PixelBuffer>>,
    /// Displayed image bounds inside this window (`(0, 0, win_w, win_h)` for fullscreen capture;
    /// centered uniform-aspect canvas in `editor_only` mode so tall stitched images never distort).
    image_rect: Rect,
    editor_only: bool,

    bg_image: Option<Arc<RenderImage>>,
    editor_shell_glass: CachedDockGlass,
    main_dock_glass: CachedDockGlass,
    prop_dock_glass: CachedDockGlass,
    side_dock_glass: CachedDockGlass,
    dropdown_glass: CachedDockGlass,
    sel_shadow_img: Option<(Arc<RenderImage>, f32, f32, f32)>,
    sel_shadow_key: Option<(i32, i32, i32, i32)>,
    ui_drag_epoch: u64,
    ui_drag: CaptureUiDrag,
    hover_cursor: CursorStyle,
    wheel_hud_task: Option<Task<()>>,
    refresh_hold_task: Option<Task<()>>,
    uia_probe_task: Option<Task<()>>,
    uia_last_probe_pt: Option<(i32, i32)>,
    focus_handle: FocusHandle,
    text_input: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

impl CaptureOverlayView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        coordinator: Entity<CaptureCoordinator>,
        session: Entity<CaptureSessionState>,
        display_index: usize,
        image_rect: Rect,
        editor_backdrop: Option<Arc<PixelBuffer>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (meta, locale, theme_mode, editor_only) = {
            let s = session.read(cx);
            let m = s.displays[display_index].clone();
            (m, s.locale, s.theme_mode, s.editor_only)
        };
        let bg_image =
            bgra_to_render_image(meta.image.width, meta.image.height, meta.image.to_bgra8());
        let text_input = cx.new(|cx| {
            let mut ti = TextInput::new(
                t(locale, TextKey::CaptureTextPlaceholder),
                false,
                theme_mode,
                cx,
            );
            ti.set_frameless(true);
            ti
        });
        let self_weak_submit = cx.entity().downgrade();
        let self_weak_esc = cx.entity().downgrade();
        text_input.update(cx, |ti, _| {
            ti.set_on_submit(move |text, win, cx| {
                let text = text.to_string();
                let _ =
                    self_weak_submit.update(cx, |v, cx| v.commit_text_annotation(text, win, cx));
            });
            ti.set_on_escape(move |win, cx| {
                let _ = self_weak_esc.update(cx, |v, cx| {
                    v.session.update(cx, |s, cx| {
                        s.pending_text_pos = None;
                        s.pending_text_display_idx = None;
                        s.editing_text_id = None;
                        cx.notify();
                    });
                    v.focus_handle.focus(win, cx);
                    cx.notify();
                });
            });
        });

        let sub = cx.observe(&session, |_, _, cx| cx.notify());
        let text_sub = cx.observe(&text_input, |_, _, cx| cx.notify());

        Self {
            coordinator,
            session,
            display_index,
            display_logical_bounds: meta.logical_bounds,
            display_physical_bounds: meta.physical_bounds,
            display_scale_factor: meta.scale_factor,
            display_image: meta.image,
            editor_backdrop,
            image_rect,
            editor_only,
            bg_image,
            editor_shell_glass: CachedDockGlass::default(),
            main_dock_glass: CachedDockGlass::default(),
            prop_dock_glass: CachedDockGlass::default(),
            side_dock_glass: CachedDockGlass::default(),
            dropdown_glass: CachedDockGlass::default(),
            sel_shadow_img: None,
            sel_shadow_key: None,
            ui_drag_epoch: 0,
            ui_drag: CaptureUiDrag::None,
            hover_cursor: CursorStyle::Crosshair,
            wheel_hud_task: None,
            refresh_hold_task: None,
            uia_probe_task: None,
            uia_last_probe_pt: None,
            focus_handle: cx.focus_handle(),
            text_input,
            _subs: vec![sub, text_sub],
        }
    }

    pub fn session_entity(&self) -> Entity<CaptureSessionState> {
        self.session.clone()
    }

    /// Hot-swaps the frozen display pixels and invalidates cached Liquid Glass island surfaces
    /// after `CaptureCoordinator::request_refresh_overlay_displays` recaptures live pixels behind
    /// the overlay.
    pub fn reload_display_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_buf = {
            let s = self.session.read(cx);
            s.displays.get(self.display_index).map(|m| m.image.clone())
        };
        let Some(next_buf) = next_buf else {
            return;
        };
        let next_bg = bgra_to_render_image(next_buf.width, next_buf.height, next_buf.to_bgra8());
        self.display_image = next_buf;
        replace_render_image(&mut self.bg_image, next_bg, Some(window), cx);
        self.main_dock_glass.invalidate_key();
        self.prop_dock_glass.invalidate_key();
        self.side_dock_glass.invalidate_key();
        self.dropdown_glass.invalidate_key();
        cx.notify();
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wheel_hud_task = None;
        self.refresh_hold_task = None;
        self.uia_probe_task = None;
        drop_render_image(&mut self.bg_image, Some(window), cx);
        self.editor_shell_glass.release(Some(window), cx);
        self.main_dock_glass.release(Some(window), cx);
        self.prop_dock_glass.release(Some(window), cx);
        self.side_dock_glass.release(Some(window), cx);
        self.dropdown_glass.release(Some(window), cx);
        self.clear_ui_drag(Some(window), cx);
        if let Some((old_sh, _, _, _)) = self.sel_shadow_img.take() {
            let mut opt = Some(old_sh);
            drop_render_image(&mut opt, Some(window), cx);
        }
        self.sel_shadow_key = None;
        self.editor_backdrop = None;
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_cached_dock_glass(
        cache: &mut CachedDockGlass,
        display_image: &PixelBuffer,
        img_rect: Rect,
        sx: f32,
        sy: f32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        theme_mode: ThemeMode,
        os_dark: bool,
        glass: GlassSettings,
        refresh_gen: u64,
        window: &mut Window,
        cx: &mut App,
    ) -> (Option<Arc<RenderImage>>, bool) {
        let region_px = Rect::new(
            (x - DOCK_GLASS_PAD - img_rect.left()) * sx,
            (y - DOCK_GLASS_PAD - img_rect.top()) * sy,
            (w + DOCK_GLASS_PAD * 2.0) * sx,
            (h + DOCK_GLASS_PAD * 2.0) * sy,
        );
        let sampled_luma = sample_image_region_luma(display_image, region_px);
        let is_dark = resolve_adaptive_panel_dark(theme_mode, Some(sampled_luma), os_dark, None);

        if glass.engine == GlassEngine::Solid {
            if cache.image.is_some() {
                cache.release(Some(window), cx);
            }
            return (None, is_dark);
        }

        let key = DockGlassKey {
            x: x.round() as i32,
            y: y.round() as i32,
            w: w.round() as i32,
            h: h.round() as i32,
            r: radius.round() as i32,
            is_dark,
            glass: glass.clamped(),
            refresh_gen,
        };
        if cache.key.as_ref() == Some(&key) && cache.image.is_some() {
            return (cache.image.clone(), is_dark);
        }

        let synthesized = synthesize_dock_glass_surface(
            &display_image.rgba,
            display_image.width,
            display_image.height,
            region_px,
            w,
            h,
            radius,
            DOCK_GLASS_PAD,
            is_dark,
            &glass,
        );
        if let Some((img_arc, luma)) = synthesized {
            cache.luma = luma;
            replace_render_image(&mut cache.image, Some(img_arc.clone()), Some(window), cx);
            cache.key = Some(key);
            (Some(img_arc), is_dark)
        } else {
            cache.release(Some(window), cx);
            (None, is_dark)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_editor_shell_glass(
        &mut self,
        card_w: f32,
        card_h: f32,
        theme_mode: ThemeMode,
        os_dark: bool,
        glass: GlassSettings,
        window: &mut Window,
        cx: &mut App,
    ) -> (Option<Arc<RenderImage>>, bool) {
        let sampled_luma = self.editor_backdrop.as_deref().map(|b| {
            sample_image_region_luma(b, Rect::new(0.0, 0.0, b.width as f32, b.height as f32))
        });
        let is_dark = resolve_adaptive_panel_dark(theme_mode, sampled_luma, os_dark, None);
        if glass.engine == GlassEngine::Solid {
            if self.editor_shell_glass.image.is_some() {
                self.editor_shell_glass.release(Some(window), cx);
            }
            return (None, is_dark);
        }
        let key = DockGlassKey {
            x: 0,
            y: 0,
            w: card_w.round() as i32,
            h: card_h.round() as i32,
            r: 18,
            is_dark,
            glass: glass.clamped(),
            refresh_gen: 0,
        };
        if self.editor_shell_glass.key.as_ref() == Some(&key)
            && self.editor_shell_glass.image.is_some()
        {
            return (self.editor_shell_glass.image.clone(), is_dark);
        }
        let fallback;
        let src_buf: &PixelBuffer = if let Some(b) = self.editor_backdrop.as_deref() {
            b
        } else {
            fallback = synthetic_editor_backdrop(is_dark);
            &fallback
        };
        let region_px = Rect::new(0.0, 0.0, src_buf.width as f32, src_buf.height as f32);
        let synthesized = synthesize_dock_glass_surface(
            &src_buf.rgba,
            src_buf.width,
            src_buf.height,
            region_px,
            card_w,
            card_h,
            18.0,
            EDITOR_GLASS_PAD,
            is_dark,
            &glass,
        );
        if let Some((img_arc, luma)) = synthesized {
            self.editor_shell_glass.luma = luma;
            replace_render_image(
                &mut self.editor_shell_glass.image,
                Some(img_arc.clone()),
                Some(window),
                cx,
            );
            self.editor_shell_glass.key = Some(key);
            (Some(img_arc), is_dark)
        } else {
            self.editor_shell_glass.release(Some(window), cx);
            (None, is_dark)
        }
    }

    fn resolve_selection_exterior_shadow(
        &mut self,
        sel_w: f32,
        sel_h: f32,
        corner_radius: f32,
        blur_px: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<(Arc<RenderImage>, f32, f32, f32)> {
        let key = (
            sel_w.round() as i32,
            sel_h.round() as i32,
            corner_radius.round() as i32,
            blur_px.round() as i32,
        );
        if self.sel_shadow_key == Some(key) && self.sel_shadow_img.is_some() {
            return self.sel_shadow_img.clone();
        }
        let next = synthesize_exterior_selection_shadow(sel_w, sel_h, corner_radius, blur_px);
        if let Some((old_img, _, _, _)) = self.sel_shadow_img.take() {
            let mut opt = Some(old_img);
            drop_render_image(&mut opt, Some(window), cx);
        }
        self.sel_shadow_img = next.clone();
        self.sel_shadow_key = next.is_some().then_some(key);
        next
    }

    fn clear_ui_drag(&mut self, window: Option<&mut Window>, cx: &mut App) {
        if let Some(lens) = self.ui_drag.lens_state_mut() {
            lens.release(window, cx);
        }
        self.ui_drag = CaptureUiDrag::None;
    }

    /// Initiates Settings-page 2-frame pill-free own-window strip capture (`BitBlt` via
    /// `capture_own_window_region_rgba`, `capture_excluded = false` → zero `DwmFlush` flicker)
    /// so Windows renders the real crystal-clear Snell's-law Liquid Glass water droplet ON TOP
    /// of the tool icons, segmented text, or slider bar.
    fn begin_ui_strip_capture(
        &mut self,
        track_rect: Rect,
        pad: f32,
        is_glass: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> UiStripLensState {
        self.clear_ui_drag(Some(window), cx);
        self.ui_drag_epoch = self.ui_drag_epoch.wrapping_add(1);
        let drag_epoch = self.ui_drag_epoch;
        let needs_capture = is_glass && cfg!(target_os = "windows");

        let strip_x = (track_rect.origin.x - pad).max(0.0);
        let strip_y = (track_rect.origin.y - pad).max(0.0);
        let pad_l = track_rect.origin.x - strip_x;
        let pad_t = track_rect.origin.y - strip_y;
        let strip_w = track_rect.size.width + pad_l + pad;
        let strip_h = track_rect.size.height + pad_t + pad;

        if needs_capture {
            let weak_self = cx.entity().downgrade();
            let capture_rect = Rect::new(strip_x, strip_y, strip_w, strip_h);
            // Wait 1 full present cycle so Frame 1 hides the resting pill/knob cleanly before
            // capture_own_window_region_rgba grabs the real frosted track pixels.
            window.on_next_frame(move |window, _cx| {
                window.on_next_frame(move |window, cx| {
                    let still_active = weak_self
                        .read_with(cx, |this, _| {
                            this.ui_drag
                                .lens_state()
                                .is_some_and(|st| st.drag_epoch == drag_epoch)
                        })
                        .unwrap_or(false);
                    if !still_active {
                        return;
                    }
                    let captured = HasWindowHandle::window_handle(window).ok().and_then(|raw| {
                        capture_own_window_region_rgba(
                            raw.as_raw(),
                            0.0,
                            window.scale_factor(),
                            false,
                            Some(capture_rect),
                        )
                    });
                    let _ = weak_self.update(cx, |this, cx| {
                        if let Some(st) = this.ui_drag.lens_state_mut()
                            && st.drag_epoch == drag_epoch
                        {
                            st.strip = captured;
                            st.strip_capture_pending = false;
                            st.lens_key = None;
                            drop_render_image(&mut st.lens_img, Some(window), cx);
                            cx.notify();
                        }
                    });
                });
            });
        }

        UiStripLensState {
            drag_epoch,
            strip_capture_pending: needs_capture,
            strip: None,
            strip_w,
            strip_h,
            pad_l,
            pad_t,
            lens_key: None,
            lens_img: None,
        }
    }

    /// Triggers a debounced off-UI-thread deep UIA/AX probe beneath `virt` inside the frontmost
    /// external OS window so hovering over buttons/tabs/sidebars/cards inside Chrome/Edge/Electron/
    /// VS Code/WinUI3/Explorer snaps accurately down to depth 24 without stalling the UI thread.
    fn schedule_uia_probe_at(&mut self, virt: (i32, i32), cx: &mut Context<Self>) {
        if self.editor_only {
            return;
        }
        if let Some((lx, ly)) = self.uia_last_probe_pt
            && (virt.0 - lx).abs() < 10
            && (virt.1 - ly).abs() < 10
        {
            return;
        }
        let disp_logical = self.display_logical_bounds;
        let disp_phys = self.display_physical_bounds;
        let top_win = {
            let s = self.session.read(cx);
            if s.annot_mode || s.selection.rect.is_some() {
                return;
            }
            frontmost_window_at(virt, disp_logical, disp_phys, &s.snap_windows)
        };
        let Some((parent_id, parent_z, _)) = top_win else {
            return;
        };
        self.uia_last_probe_pt = Some(virt);
        let port = self.coordinator.read(cx).capture_port.clone();
        let session_weak = self.session.downgrade();

        // Replacing `uia_probe_task` cancels any obsolete older debounce/probe automatically.
        self.uia_probe_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(28))
                .await;
            let probed = cx
                .background_executor()
                .spawn(async move { port.probe_ui_elements_at(virt, parent_id) })
                .await;
            if probed.is_empty() {
                return;
            }
            let _ = session_weak.update(cx, |s, cx| {
                if s.merge_probed_ui_elements(parent_id, parent_z, disp_logical, disp_phys, probed)
                {
                    cx.notify();
                }
            });
        }));
    }

    fn show_wheel_hud(
        &mut self,
        label: String,
        value: String,
        swatch: Option<RgbaColor>,
        cx: &mut Context<Self>,
    ) {
        let expires_at = Instant::now() + Duration::from_millis(1150);
        self.session.update(cx, |s, cx| {
            s.wheel_hud = Some(WheelHudToast {
                label,
                value,
                swatch,
                expires_at,
            });
            cx.notify();
        });
        let session_weak = self.session.downgrade();
        self.wheel_hud_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1180))
                .await;
            let _ = session_weak.update(cx, |s, cx| {
                if let Some(toast) = &s.wheel_hud
                    && Instant::now() >= toast.expires_at
                {
                    s.wheel_hud = None;
                    cx.notify();
                }
            });
        }));
    }

    fn start_refresh_hold(&mut self, cx: &mut Context<Self>) {
        if self.editor_only {
            return;
        }
        self.session.update(cx, |s, cx| {
            s.refresh_holding = true;
            cx.notify();
        });
        // IMPORTANT: Defer the initial coordinator refresh so `CaptureOverlayView`'s mutable
        // listener borrow is released first, preventing any GPUI double-lease reentrancy panic.
        let coord_first = self.coordinator.clone();
        cx.defer(move |cx| {
            coord_first.update(cx, |c, cx| c.request_refresh_overlay_displays(false, cx));
        });

        let session_weak = self.session.downgrade();
        let coord_weak = self.coordinator.downgrade();
        self.refresh_hold_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(260))
                .await;
            loop {
                let still_holding = session_weak
                    .read_with(cx, |s, _| s.refresh_holding)
                    .unwrap_or(false);
                if !still_holding {
                    break;
                }
                let _ = coord_weak.update(cx, |c, cx| {
                    c.request_refresh_overlay_displays(true, cx);
                });
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
            }
        }));
    }

    fn stop_refresh_hold(&mut self, cx: &mut Context<Self>) {
        self.refresh_hold_task = None;
        let was_holding = self.session.read(cx).refresh_holding;
        if was_holding {
            self.session.update(cx, |s, cx| {
                s.refresh_holding = false;
                cx.notify();
            });
        }
    }

    fn has_active_ui_interaction(&self, cx: &App) -> bool {
        !matches!(self.ui_drag, CaptureUiDrag::None) || self.session.read(cx).refresh_holding
    }

    fn effective_window_size(&self, window: &Window) -> (f32, f32) {
        let vp = window.viewport_size();
        let w = vp.width.as_f32();
        let h = vp.height.as_f32();
        if w > 8.0 && h > 8.0 {
            (w, h)
        } else {
            (
                self.display_logical_bounds.size.width.max(1.0),
                self.display_logical_bounds.size.height.max(1.0),
            )
        }
    }

    fn active_image_rect(&self, window: &Window) -> Rect {
        if self.editor_only {
            self.image_rect
        } else {
            let (w, h) = self.effective_window_size(window);
            Rect::new(0.0, 0.0, w, h)
        }
    }

    fn scale_xy_for(&self, img_rect: Rect) -> (f32, f32) {
        let sx = self.display_image.width as f32 / img_rect.size.width.max(1.0);
        let sy = self.display_image.height as f32 / img_rect.size.height.max(1.0);
        (sx, sy)
    }

    fn sync_inline_text_style(&self, window: &Window, cx: &mut App) {
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);
        let inv_sx = 1.0 / sx.max(0.01);
        let (fs, col) = {
            let s = self.session.read(cx);
            (
                (s.active_font_size * inv_sx).clamp(12.0, 84.0),
                s.active_color,
            )
        };
        let color_hsla: Hsla = rgb(col.to_u32_rgb()).into();
        self.text_input.update(cx, |ti, cx| {
            ti.set_custom_style(Some(fs), Some(color_hsla), false, cx);
        });
    }

    /// Converts a window-local GPUI mouse position into unified OS **virtual physical pixel**
    /// coordinates across all monitors. During cross-monitor dragging on Windows, queries exact
    /// OS `GetCursorPos` so crossing between monitors with differing DPIs (e.g. 100% -> 150%) has
    /// zero distortion; otherwise projects directly from monitor-local coordinates.
    fn event_to_virt_phys(
        &self,
        ev_pos: GpuiPoint<Pixels>,
        window: &Window,
        cx: &App,
        prefer_os_cursor: bool,
    ) -> (i32, i32) {
        if !self.editor_only
            && prefer_os_cursor
            && let Some(os_pt) = self
                .coordinator
                .read(cx)
                .capture_port
                .current_cursor_physical_pos()
        {
            return os_pt;
        }
        let img_rect = self.active_image_rect(window);
        let (sx, sy) = self.scale_xy_for(img_rect);
        let lx = ev_pos.x.as_f32() - img_rect.left();
        let ly = ev_pos.y.as_f32() - img_rect.top();
        let vx = self.display_physical_bounds.x + (lx * sx).round() as i32;
        let vy = self.display_physical_bounds.y + (ly * sy).round() as i32;
        (vx, vy)
    }

    fn commit_text_annotation(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |s, cx| {
            if let Some(edit_id) = s.editing_text_id.take() {
                s.pending_text_pos = None;
                s.pending_text_display_idx = None;
                s.annotations
                    .update_text_item(edit_id, text, s.active_color, s.active_font_size);
            } else if let Some((px_x, px_y)) = s.pending_text_pos.take() {
                if !text.trim().is_empty() {
                    s.annotations.add_item(
                        s.active_color,
                        s.active_stroke,
                        AnnotationKind::Text {
                            x: px_x,
                            y: px_y,
                            text: text.trim().to_string(),
                            font_size: s.active_font_size.clamp(12.0, 96.0),
                        },
                    );
                }
                s.pending_text_display_idx = None;
            }
            cx.notify();
        });
        let ti = self.text_input.clone();
        window.defer(cx, move |window, cx| {
            ti.update(cx, |ti, cx| ti.clear(window, cx));
        });
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn handle_scroll(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let step = scroll_steps(ev);
        if step == 0 {
            return;
        }
        let virt = self.event_to_virt_phys(ev.position, window, cx, false);
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);

        let (sync_text_style, persist_stroke, hud_info) = self.session.update(cx, |s, cx| {
            let locale = s.locale;
            // 1. Live font-size resize while typing or editing text directly on canvas
            if s.pending_text_pos.is_some() {
                if let Some(next) = s.adjust_tool_size(AnnotationTool::Text, step) {
                    cx.notify();
                    return (
                        true,
                        None,
                        Some((
                            t(locale, TextKey::CaptureToolText).to_string(),
                            AnnotationTool::Text.format_size(next),
                            Some(s.active_color),
                        )),
                    );
                }
                return (false, None, None);
            }

            // 2. Hover directly over ANY drawn annotation on canvas -> adjust THAT element live
            //    (zero prior click needed, single undo checkpoint per hover session).
            if !s.annotations.is_empty()
                && let Some(hit_id) =
                    s.annotations
                        .hit_test_topmost(virt.0 as f32, virt.1 as f32, 8.0 * sx)
            {
                s.hovered_ann_id = Some(hit_id);
                if s.last_wheel_checkpoint_id != Some(hit_id) {
                    s.annotations.checkpoint();
                    s.last_wheel_checkpoint_id = Some(hit_id);
                }
                if let Some(adj) = s.annotations.adjust_item_size(hit_id, step, sx) {
                    let lbl_key = if adj.is_zoom {
                        TextKey::CaptureWheelZoomLabel
                    } else {
                        TextKey::CaptureWheelSizeLabel
                    };
                    cx.notify();
                    return (
                        false,
                        None,
                        Some((
                            t(locale, lbl_key).to_string(),
                            adj.label_value,
                            Some(adj.color),
                        )),
                    );
                }
                return (false, None, None);
            }

            // 3. In annotation mode over empty canvas -> adjust active tool's remembered size
            if s.annot_mode && s.active_tool.uses_stroke() {
                let tool = s.active_tool;
                if let Some(next) = s.adjust_tool_size(tool, step) {
                    if let Some(draft) = s.draft_item.as_mut()
                        && !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier)
                    {
                        draft.stroke_width = next * sx.max(1.0);
                    }
                    let persist =
                        if !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier) {
                            Some(next)
                        } else {
                            None
                        };
                    let swatch = tool.uses_color().then_some(s.active_color);
                    cx.notify();
                    return (
                        false,
                        persist,
                        Some((
                            t(locale, tool_label_key(tool)).to_string(),
                            tool.format_size(next),
                            swatch,
                        )),
                    );
                }
                return (false, None, None);
            }

            // 4. Before selection is created: cycle hovered window-snap hierarchy depth
            if !s.editor_only && s.cycle_hover_snap_level(step as isize) {
                cx.notify();
            }
            (false, None, None)
        });

        if sync_text_style {
            self.sync_inline_text_style(window, cx);
        }
        if let Some(w) = persist_stroke {
            self.coordinator.update(cx, |c, _| c.last_stroke_width = w);
        }
        if let Some((label, value, swatch)) = hud_info {
            self.show_wheel_hud(label, value, swatch, cx);
        }
    }

    fn handle_tool_wheel(
        &mut self,
        tool: AnnotationTool,
        ev: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let step = scroll_steps(ev);
        if step == 0 || !tool.uses_stroke() {
            return;
        }
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);
        let (sync_text, persist_stroke, hud_info) = self.session.update(cx, |s, cx| {
            let locale = s.locale;
            let Some(next) = s.adjust_tool_size(tool, step) else {
                return (false, None, None);
            };
            if s.active_tool == tool
                && let Some(draft) = s.draft_item.as_mut()
                && !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier)
            {
                draft.stroke_width = next * sx.max(1.0);
            }
            let sync_text = tool == AnnotationTool::Text && s.pending_text_pos.is_some();
            let persist = if s.active_tool == tool
                && !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier)
            {
                Some(next)
            } else {
                None
            };
            let swatch = tool.uses_color().then_some(s.active_color);
            cx.notify();
            (
                sync_text,
                persist,
                Some((
                    t(locale, tool_label_key(tool)).to_string(),
                    tool.format_size(next),
                    swatch,
                )),
            )
        });
        if sync_text {
            self.sync_inline_text_style(window, cx);
        }
        if let Some(w) = persist_stroke {
            self.coordinator.update(cx, |c, _| c.last_stroke_width = w);
        }
        if let Some((label, value, swatch)) = hud_info {
            self.show_wheel_hud(label, value, swatch, cx);
        }
    }

    fn handle_corner_radius_wheel(
        &mut self,
        ev: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let step = scroll_steps(ev);
        if step == 0 {
            return;
        }
        let hud = self.session.update(cx, |s, cx| {
            let next = s.adjust_corner_radius(step)?;
            cx.notify();
            Some((
                t(s.locale, TextKey::CaptureWheelRadiusLabel).to_string(),
                format!("{next}px"),
            ))
        });
        if let Some((label, value)) = hud {
            self.show_wheel_hud(label, value, None, cx);
        }
    }

    fn handle_shadow_wheel(
        &mut self,
        ev: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let step = scroll_steps(ev);
        if step == 0 {
            return;
        }
        let hud = self.session.update(cx, |s, cx| {
            let next = s.adjust_shadow_blur(step)?;
            cx.notify();
            Some((
                t(s.locale, TextKey::CaptureWheelShadowLabel).to_string(),
                format!("{next}px"),
            ))
        });
        if let Some((label, value)) = hud {
            self.show_wheel_hud(label, value, None, cx);
        }
    }

    fn handle_ui_drag_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !ev.dragging() {
            self.handle_ui_drag_up(window, cx);
            return;
        }
        let px_x = ev.position.x.as_f32();
        let mut slider_update: Option<(AnnotationTool, f32)> = None;
        let mut changed = false;

        match &mut self.ui_drag {
            CaptureUiDrag::None => return,
            CaptureUiDrag::ToolTrack {
                track_left,
                rects,
                start_x,
                initial_idx,
                hover_idx,
                center_x,
                pill_w,
                moved,
                ..
            } => {
                if (px_x - *start_x).abs() > 2.5 {
                    *moved = true;
                }
                let rel_x = px_x - *track_left;
                let (best, next_cx, next_w) =
                    compute_segment_drag_geometry(rects, rel_x, *moved, *initial_idx, *pill_w);
                if best != *hover_idx
                    || (next_cx - *center_x).abs() > 0.3
                    || (next_w - *pill_w).abs() > 0.3
                {
                    *hover_idx = best;
                    *center_x = next_cx;
                    *pill_w = next_w;
                    changed = true;
                }
            }
            CaptureUiDrag::Segment {
                track_left,
                rects,
                start_x,
                initial_idx,
                hover_idx,
                center_x,
                pill_w,
                moved,
                ..
            } => {
                if (px_x - *start_x).abs() > 2.5 {
                    *moved = true;
                }
                let rel_x = px_x - *track_left;
                let (best, next_cx, next_w) =
                    compute_segment_drag_geometry(rects, rel_x, *moved, *initial_idx, *pill_w);
                if best != *hover_idx
                    || (next_cx - *center_x).abs() > 0.3
                    || (next_w - *pill_w).abs() > 0.3
                {
                    *hover_idx = best;
                    *center_x = next_cx;
                    *pill_w = next_w;
                    changed = true;
                }
            }
            CaptureUiDrag::SizeSlider {
                tool,
                track_left,
                track_width,
                min_val,
                max_val,
                step,
                current_ratio,
                ..
            } => {
                let ratio = ((px_x - *track_left) / (*track_width).max(1.0)).clamp(0.0, 1.0);
                if (ratio - *current_ratio).abs() > 0.002 {
                    *current_ratio = ratio;
                    let raw = *min_val + ratio * (*max_val - *min_val);
                    let snapped = ((*min_val) + ((raw - *min_val) / (*step)).round() * (*step))
                        .clamp(*min_val, *max_val);
                    slider_update = Some((*tool, snapped));
                    changed = true;
                }
            }
        }

        if let Some((tool, val)) = slider_update {
            let sync_text = self.session.update(cx, |s, cx| {
                s.set_tool_size(tool, val);
                cx.notify();
                tool == AnnotationTool::Text && s.pending_text_pos.is_some()
            });
            if !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier) {
                self.coordinator
                    .update(cx, |c, _| c.last_stroke_width = val);
            }
            if sync_text {
                self.sync_inline_text_style(window, cx);
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn handle_ui_drag_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_refresh_hold(cx);
        let mut taken = std::mem::replace(&mut self.ui_drag, CaptureUiDrag::None);
        if let Some(lens) = taken.lens_state_mut() {
            lens.release(Some(window), cx);
        }
        match taken {
            CaptureUiDrag::None => {}
            CaptureUiDrag::ToolTrack {
                initial_idx,
                hover_idx,
                moved,
                clicked_caret,
                ..
            } => {
                let target_idx = if moved { hover_idx } else { initial_idx };
                if let Some(&group) = AnnotationToolGroup::ALL.get(target_idx) {
                    if moved {
                        let tool = self.session.read(cx).group_last_tool[group.index()];
                        self.select_tool(tool, cx);
                    } else {
                        self.click_tool_group(group, clicked_caret, cx);
                    }
                }
                cx.notify();
            }
            CaptureUiDrag::Segment {
                control_id,
                initial_idx,
                hover_idx,
                moved,
                ..
            } => {
                let idx = if moved { hover_idx } else { initial_idx };
                self.session.update(cx, |s, cx| {
                    match control_id {
                        "shape-fill" => s.shape_filled = idx == 1,
                        "spot-shape" => s.spotlight_ellipse = idx == 1,
                        "mosaic-mode" => s.mosaic_brush_mode = idx == 1,
                        "mag-zoom" => {
                            let z = match idx {
                                1 => 3.0,
                                2 => 4.0,
                                _ => 2.0,
                            };
                            s.set_tool_size(AnnotationTool::Magnifier, z);
                        }
                        _ => {}
                    }
                    cx.notify();
                });
                cx.notify();
            }
            CaptureUiDrag::SizeSlider {
                tool,
                min_val,
                max_val,
                step,
                current_ratio,
                ..
            } => {
                let raw = min_val + current_ratio * (max_val - min_val);
                let snapped =
                    (min_val + ((raw - min_val) / step).round() * step).clamp(min_val, max_val);
                let sync_text = self.session.update(cx, |s, cx| {
                    s.set_tool_size(tool, snapped);
                    cx.notify();
                    tool == AnnotationTool::Text && s.pending_text_pos.is_some()
                });
                if !matches!(tool, AnnotationTool::Text | AnnotationTool::Magnifier) {
                    self.coordinator
                        .update(cx, |c, _| c.last_stroke_width = snapped);
                }
                if sync_text {
                    self.sync_inline_text_style(window, cx);
                }
                cx.notify();
            }
        }
    }

    fn handle_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        let virt = self.event_to_virt_phys(ev.position, window, cx, !self.editor_only);
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);

        if ev.button == MouseButton::Right {
            // Layered PixPin-style right-click step-back (NEVER nukes annotations on accidental click!):
            // 1) Close open tool dropdown
            // 2) Commit active inline text editor
            // 3) Finish active polyline
            // 4) Close OCR/translation card
            // 5) Deselect selected annotation
            // 6) Exit annotation mode back to selection adjustment (keeping all annotations)
            // 7) Clear empty selection (only when no annotations exist yet!)
            // 8) Close overlay ONLY when no selection exists and not in standalone editor mode
            if self.session.read(cx).pending_text_pos.is_some() {
                let existing = self.text_input.read(cx).text().to_string();
                self.commit_text_annotation(existing, window, cx);
                return;
            }
            let should_close_overlay = self.session.update(cx, |s, cx| {
                if s.open_tool_dropdown.take().is_some() {
                    cx.notify();
                    return false;
                }
                if !s.polyline_points.is_empty() {
                    s.commit_polyline(sx);
                    cx.notify();
                    return false;
                }
                if s.ocr_result.is_some() {
                    s.ocr_result = None;
                    s.translation_state = InlineTranslationState::Idle;
                    cx.notify();
                    return false;
                }
                if s.annotations.selected_id.is_some() {
                    s.annotations.selected_id = None;
                    cx.notify();
                    return false;
                }
                if s.annot_mode && !s.editor_only {
                    s.annot_mode = false;
                    cx.notify();
                    return false;
                }
                if s.selection.rect.is_some() && !s.editor_only {
                    if s.annotations.is_empty() {
                        s.selection.rect = None;
                        s.selection.hover_snap =
                            s.hover_snap_stack.get(s.hover_snap_level).copied();
                        cx.notify();
                    }
                    return false;
                }
                !s.editor_only && s.selection.rect.is_none()
            });
            if should_close_overlay {
                let coord = self.coordinator.clone();
                coord.update(cx, |c, cx| c.close_all_overlays(cx));
            }
            return;
        }

        if ev.button != MouseButton::Left {
            return;
        }

        // Double-click finishes active polyline, opens existing Text annotation for inline editing,
        // OR copies selection immediately like PixPin.
        if ev.click_count >= 2 {
            let handled_poly = self.session.update(cx, |s, cx| {
                if s.annot_mode
                    && s.active_tool == AnnotationTool::Polyline
                    && !s.polyline_points.is_empty()
                {
                    s.commit_polyline(sx);
                    cx.notify();
                    true
                } else {
                    false
                }
            });
            if handled_poly {
                return;
            }

            // Double-click any existing Text annotation while in Select (or non-drawing) mode to re-edit in place!
            let disp_idx = self.display_index;
            let reedit_text: Option<String> = self.session.update(cx, |s, cx| {
                if s.annot_mode
                    && matches!(s.active_tool, AnnotationTool::Select | AnnotationTool::Text)
                    && let Some((id, tx, ty, existing, col, fs)) =
                        s.annotations
                            .text_item_at(virt.0 as f32, virt.1 as f32, 8.0 * sx)
                {
                    s.editing_text_id = Some(id);
                    s.pending_text_pos = Some((tx, ty));
                    s.pending_text_display_idx = Some(disp_idx);
                    s.active_color = col;
                    s.active_font_size = fs;
                    s.annotations.selected_id = Some(id);
                    s.drag = OverlayDrag::None;
                    cx.notify();
                    Some(existing)
                } else {
                    None
                }
            });
            if let Some(existing) = reedit_text {
                self.sync_inline_text_style(window, cx);
                self.text_input.update(cx, |ti, cx| {
                    ti.set_text(existing, cx);
                    ti.focus_handle(cx).focus(window, cx);
                });
                cx.notify();
                return;
            }

            let copy_img = {
                let s = self.session.read(cx);
                if !s.annot_mode
                    && let Some(sel) = s.selection.rect
                    && sel.contains_point(virt.0, virt.1)
                {
                    s.build_exported_image()
                } else {
                    None
                }
            };
            if let Some(exported) = copy_img {
                let coord = self.coordinator.clone();
                coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                return;
            }
        }

        // Clicking outside an open tool dropdown closes it first without accidentally drawing.
        let closed_dropdown = self.session.update(cx, |s, cx| {
            if s.open_tool_dropdown.take().is_some() {
                cx.notify();
                true
            } else {
                false
            }
        });
        if closed_dropdown {
            return;
        }

        // Clicking outside an open inline text box commits any typed text first.
        let pending_text = self.session.read(cx).pending_text_pos.is_some();
        if pending_text {
            let existing = self.text_input.read(cx).text().to_string();
            self.commit_text_annotation(existing, window, cx);
            if self.session.read(cx).active_tool == AnnotationTool::Text {
                return;
            }
        }

        let display_idx = self.display_index;
        // Returns `Some(initial_text)` if we should open & focus the inline text editor
        let open_text_initial: Option<String> = self.session.update(cx, |s, cx| {
            s.cursor_phys = virt;
            s.active_display_idx = display_idx;
            let rad_px = (HANDLE_HIT_RADIUS_LOGICAL * sx.max(1.0)).round() as i32;

            if s.annot_mode {
                let px_x = virt.0 as f32;
                let px_y = virt.1 as f32;

                // 1. Selected annotation corner/endpoint resize handle always takes priority!
                if let Some(ann_handle) =
                    s.annotations
                        .hit_test_selected_handle(px_x, px_y, 10.0 * sx.max(1.0))
                {
                    s.annotations.checkpoint();
                    s.drag = OverlayDrag::ResizingAnnotation { handle: ann_handle };
                    cx.notify();
                    return None;
                }

                // 2. Capture-box 8 corners & 4 borders remain resizable EVEN during edit mode!
                if !s.editor_only
                    && s.selection
                        .begin_resize_handle_only(virt, rad_px)
                        .is_resize_edge_or_corner()
                {
                    s.drag = OverlayDrag::Selection;
                    cx.notify();
                    return None;
                }

                match s.active_tool {
                    AnnotationTool::Select => {
                        if s.annotations.select_at(px_x, px_y, 8.0 * sx).is_some() {
                            s.annotations.checkpoint();
                            s.drag = OverlayDrag::MovingAnnotation {
                                last_px: (px_x, px_y),
                            };
                        } else if !s.editor_only
                            && s.selection.hit_test_handle(virt, rad_px) == ResizeHandle::Move
                        {
                            // In Select tool, dragging empty area inside selection moves the capture box!
                            s.selection.begin_new_or_adjust(virt, rad_px);
                            s.drag = OverlayDrag::Selection;
                        }
                        cx.notify();
                        None
                    }
                    AnnotationTool::Eraser => {
                        let mut need_cp = true;
                        let tol = ((6.0 + s.active_stroke * 1.8) * sx).clamp(8.0, 64.0);
                        s.annotations.erase_at(px_x, px_y, tol, &mut need_cp);
                        s.drag = OverlayDrag::Erasing {
                            checkpoint_needed: need_cp,
                        };
                        cx.notify();
                        None
                    }
                    AnnotationTool::Polyline => {
                        s.polyline_points.push((px_x, px_y));
                        let mut preview_pts = s.polyline_points.clone();
                        preview_pts.push((px_x, px_y));
                        s.draft_item = Some(AnnotationItem {
                            id: s.annotations.allocate_id(),
                            color: s.active_color,
                            stroke_width: s.active_stroke * sx.max(1.0),
                            kind: AnnotationKind::Polyline {
                                points: preview_pts,
                            },
                        });
                        cx.notify();
                        None
                    }
                    AnnotationTool::Counter => {
                        let num = s.annotations.next_counter_value();
                        s.annotations.add_item(
                            s.active_color,
                            s.active_stroke,
                            AnnotationKind::Counter {
                                x: px_x,
                                y: px_y,
                                number: num,
                                radius: ((9.0 + s.active_stroke * 1.2) * sx).clamp(10.0, 44.0),
                            },
                        );
                        cx.notify();
                        None
                    }
                    AnnotationTool::Text => {
                        // Clicking an existing Text annotation opens it for in-place re-editing!
                        if let Some((id, tx, ty, existing, col, fs)) =
                            s.annotations.text_item_at(px_x, px_y, 8.0 * sx)
                        {
                            s.editing_text_id = Some(id);
                            s.pending_text_pos = Some((tx, ty));
                            s.pending_text_display_idx = Some(display_idx);
                            s.active_color = col;
                            s.active_font_size = fs;
                            s.annotations.selected_id = Some(id);
                            cx.notify();
                            Some(existing)
                        } else {
                            s.editing_text_id = None;
                            s.pending_text_pos = Some((px_x, px_y));
                            s.pending_text_display_idx = Some(display_idx);
                            cx.notify();
                            Some(String::new())
                        }
                    }
                    _ => {
                        s.drag = OverlayDrag::Drawing {
                            start_px: (px_x, px_y),
                            points: vec![(px_x, px_y)],
                        };
                        s.update_draft_item((px_x, px_y), (px_x, px_y), &[(px_x, px_y)], sx);
                        cx.notify();
                        None
                    }
                }
            } else {
                // Even outside annot_mode, clicking an already-drawn selected annotation's handle resizes it!
                let px_x = virt.0 as f32;
                let px_y = virt.1 as f32;
                if let Some(ann_handle) =
                    s.annotations
                        .hit_test_selected_handle(px_x, px_y, 10.0 * sx.max(1.0))
                {
                    s.annotations.checkpoint();
                    s.drag = OverlayDrag::ResizingAnnotation { handle: ann_handle };
                    cx.notify();
                    return None;
                }
                s.selection.begin_new_or_adjust(virt, rad_px);
                s.drag = OverlayDrag::Selection;
                cx.notify();
                None
            }
        });

        if let Some(initial_text) = open_text_initial {
            self.sync_inline_text_style(window, cx);
            self.text_input.update(cx, |ti, cx| {
                if initial_text.is_empty() {
                    ti.clear(window, cx);
                } else {
                    ti.set_text(initial_text, cx);
                }
                ti.focus_handle(cx).focus(window, cx);
            });
            cx.notify();
        }
    }

    fn handle_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dragging = self.session.read(cx).is_dragging();
        let virt = self.event_to_virt_phys(ev.position, window, cx, dragging && !self.editor_only);
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);
        let disp_idx = self.display_index;
        let disp_logical = self.display_logical_bounds;
        let disp_phys = self.display_physical_bounds;
        let rad_px = (HANDLE_HIT_RADIUS_LOGICAL * sx.max(1.0)).round() as i32;

        let (next_cursor, should_probe_uia) = self.session.update(cx, |s, cx| {
            s.cursor_phys = virt;
            s.active_display_idx = if dragging {
                s.display_index_at(virt)
            } else {
                disp_idx
            };

            let mut draft_update = None;
            let mut probe_uia = false;
            let mut cursor_style = CursorStyle::Crosshair;

            match &mut s.drag {
                OverlayDrag::None => {
                    let mut changed = false;
                    let next_hover_ann = if !s.annotations.is_empty() {
                        s.annotations
                            .hit_test_topmost(virt.0 as f32, virt.1 as f32, 8.0 * sx)
                    } else {
                        None
                    };
                    if next_hover_ann != s.hovered_ann_id {
                        s.hovered_ann_id = next_hover_ann;
                        s.last_wheel_checkpoint_id = None;
                        changed = true;
                    }
                    if !s.editor_only && !s.annot_mode && s.selection.rect.is_none() {
                        probe_uia = true;
                        let next_stack = hit_test_window_stack(
                            virt,
                            disp_logical,
                            disp_phys,
                            s.selection.virtual_bounds,
                            &s.snap_windows,
                        );
                        if next_stack != s.hover_snap_stack {
                            s.hover_snap_stack = next_stack;
                            s.hover_snap_level = 0;
                            s.selection.hover_snap = s.hover_snap_stack.first().copied();
                            changed = true;
                        }
                    }
                    // Compute live OS resize/move cursor feedback
                    if let Some(ah) = s.annotations.hit_test_selected_handle(
                        virt.0 as f32,
                        virt.1 as f32,
                        10.0 * sx.max(1.0),
                    ) {
                        cursor_style = match ah {
                            AnnotationHandle::NorthWest | AnnotationHandle::SouthEast => {
                                CursorStyle::ResizeUpLeftDownRight
                            }
                            AnnotationHandle::NorthEast | AnnotationHandle::SouthWest => {
                                CursorStyle::ResizeUpRightDownLeft
                            }
                            AnnotationHandle::Start | AnnotationHandle::End => {
                                CursorStyle::PointingHand
                            }
                        };
                    } else if !s.editor_only && s.selection.rect.is_some() {
                        cursor_style = match s.selection.hit_test_handle(virt, rad_px) {
                            ResizeHandle::North | ResizeHandle::South => CursorStyle::ResizeUpDown,
                            ResizeHandle::East | ResizeHandle::West => CursorStyle::ResizeLeftRight,
                            ResizeHandle::NorthWest | ResizeHandle::SouthEast => {
                                CursorStyle::ResizeUpLeftDownRight
                            }
                            ResizeHandle::NorthEast | ResizeHandle::SouthWest => {
                                CursorStyle::ResizeUpRightDownLeft
                            }
                            ResizeHandle::Move
                                if !s.annot_mode || s.active_tool == AnnotationTool::Select =>
                            {
                                CursorStyle::OpenHand
                            }
                            _ => CursorStyle::Crosshair,
                        };
                    }
                    if s.annot_mode
                        && s.active_tool == AnnotationTool::Polyline
                        && !s.polyline_points.is_empty()
                    {
                        let mut preview_pts = s.polyline_points.clone();
                        preview_pts.push((virt.0 as f32, virt.1 as f32));
                        s.draft_item = Some(AnnotationItem {
                            id: s.annotations.allocate_id(),
                            color: s.active_color,
                            stroke_width: s.active_stroke * sx.max(1.0),
                            kind: AnnotationKind::Polyline {
                                points: preview_pts,
                            },
                        });
                        changed = true;
                    }
                    if !s.annot_mode && s.update_magnifier_at(virt) {
                        changed = true;
                    }
                    if changed || (!s.annot_mode && s.settings.show_magnifier && !s.editor_only) {
                        cx.notify();
                    }
                }
                OverlayDrag::Selection => {
                    cursor_style = match s.selection.active_handle {
                        ResizeHandle::North | ResizeHandle::South => CursorStyle::ResizeUpDown,
                        ResizeHandle::East | ResizeHandle::West => CursorStyle::ResizeLeftRight,
                        ResizeHandle::NorthWest | ResizeHandle::SouthEast => {
                            CursorStyle::ResizeUpLeftDownRight
                        }
                        ResizeHandle::NorthEast | ResizeHandle::SouthWest => {
                            CursorStyle::ResizeUpRightDownLeft
                        }
                        ResizeHandle::Move => CursorStyle::ClosedHand,
                        ResizeHandle::None => CursorStyle::Crosshair,
                    };
                    s.selection.update_drag(virt);
                    s.update_magnifier_at(virt);
                    cx.notify();
                }
                OverlayDrag::MovingAnnotation { last_px } => {
                    cursor_style = CursorStyle::ClosedHand;
                    let cur_x = virt.0 as f32;
                    let cur_y = virt.1 as f32;
                    let dx = cur_x - last_px.0;
                    let dy = cur_y - last_px.1;
                    *last_px = (cur_x, cur_y);
                    s.annotations.move_selected(dx, dy);
                    cx.notify();
                }
                OverlayDrag::ResizingAnnotation { handle } => {
                    cursor_style = match handle {
                        AnnotationHandle::NorthWest | AnnotationHandle::SouthEast => {
                            CursorStyle::ResizeUpLeftDownRight
                        }
                        AnnotationHandle::NorthEast | AnnotationHandle::SouthWest => {
                            CursorStyle::ResizeUpRightDownLeft
                        }
                        AnnotationHandle::Start | AnnotationHandle::End => CursorStyle::ClosedHand,
                    };
                    s.annotations
                        .resize_selected_handle(*handle, virt.0 as f32, virt.1 as f32);
                    cx.notify();
                }
                OverlayDrag::Erasing { checkpoint_needed } => {
                    let tol = ((6.0 + s.active_stroke * 1.8) * sx).clamp(8.0, 64.0);
                    if s.annotations
                        .erase_at(virt.0 as f32, virt.1 as f32, tol, checkpoint_needed)
                    {
                        cx.notify();
                    }
                }
                OverlayDrag::Drawing { start_px, points } => {
                    let cur_x = virt.0 as f32;
                    let cur_y = virt.1 as f32;
                    let start = *start_px;
                    points.push((cur_x, cur_y));
                    draft_update = Some((start, (cur_x, cur_y), points.clone()));
                }
            }
            if let Some((start, cur, pts)) = draft_update {
                s.update_draft_item(start, cur, &pts, sx);
                cx.notify();
            }
            (cursor_style, probe_uia)
        });

        if self.hover_cursor != next_cursor {
            self.hover_cursor = next_cursor;
            cx.notify();
        }
        if should_probe_uia {
            self.schedule_uia_probe_at(virt, cx);
        }
    }

    fn handle_mouse_up(
        &mut self,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_refresh_hold(cx);
        self.session.update(cx, |s, cx| {
            match std::mem::replace(&mut s.drag, OverlayDrag::None) {
                OverlayDrag::Selection => {
                    s.selection.end_drag();
                    cx.notify();
                }
                OverlayDrag::Drawing { .. } => {
                    if let Some(item) = s.draft_item.take() {
                        s.annotations
                            .add_item(item.color, item.stroke_width, item.kind);
                    }
                    cx.notify();
                }
                OverlayDrag::MovingAnnotation { .. }
                | OverlayDrag::ResizingAnnotation { .. }
                | OverlayDrag::Erasing { .. }
                | OverlayDrag::None => {}
            }
        });
    }

    fn dismiss_step(&mut self, cx: &mut Context<Self>) {
        self.stop_refresh_hold(cx);
        let should_close_all = self.session.update(cx, |s, cx| {
            if s.open_tool_dropdown.take().is_some() {
                cx.notify();
                false
            } else if !s.polyline_points.is_empty() {
                s.polyline_points.clear();
                s.draft_item = None;
                cx.notify();
                false
            } else if s.pending_text_pos.is_some() {
                s.pending_text_pos = None;
                s.pending_text_display_idx = None;
                s.editing_text_id = None;
                cx.notify();
                false
            } else if s.ocr_result.is_some() {
                s.ocr_result = None;
                s.translation_state = InlineTranslationState::Idle;
                cx.notify();
                false
            } else if s.annotations.selected_id.is_some() {
                s.annotations.selected_id = None;
                cx.notify();
                false
            } else {
                true
            }
        });
        if should_close_all {
            let coord = self.coordinator.clone();
            coord.update(cx, |c, cx| c.close_all_overlays(cx));
        }
    }

    fn handle_dismiss_action(
        &mut self,
        _: &DismissPanel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_step(cx);
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.read(cx).pending_text_pos.is_some() {
            return;
        }
        let ks = &ev.keystroke;
        let key = ks.key.to_ascii_lowercase();
        let ctrl_or_cmd = ks.modifiers.control || ks.modifiers.platform;
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);

        match key.as_str() {
            "escape" => {
                self.dismiss_step(cx);
            }
            "tab" if !self.editor_only => {
                let delta = if ks.modifiers.shift { -1 } else { 1 };
                self.session.update(cx, |s, cx| {
                    if s.cycle_hover_snap_level(delta) {
                        cx.notify();
                    }
                });
            }
            "a" if ctrl_or_cmd && !self.editor_only => {
                let disp_phys = self.display_physical_bounds;
                self.session.update(cx, |s, cx| {
                    s.selection.toggle_display_or_all(disp_phys);
                    cx.notify();
                });
            }
            "enter" | "return" => {
                let committed_poly = self.session.update(cx, |s, cx| {
                    if !s.polyline_points.is_empty() {
                        s.commit_polyline(sx);
                        cx.notify();
                        true
                    } else {
                        false
                    }
                });
                if !committed_poly
                    && let Some(exported) = self.session.read(cx).build_exported_image()
                {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                }
            }
            "c" if !ctrl_or_cmd && !self.session.read(cx).annot_mode => {
                let hex = self.session.read(cx).magnifier_hex.clone();
                let coord = self.coordinator.clone();
                coord.update(cx, |c, cx| {
                    c.copy_raw_text(hex, TextKey::ToastOcrCopied, cx);
                });
            }
            "c" if ctrl_or_cmd => {
                if let Some(exported) = self.session.read(cx).build_exported_image() {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                }
            }
            "s" if ctrl_or_cmd => {
                if let Some(exported) = self.session.read(cx).build_exported_image() {
                    let coord = self.coordinator.clone();
                    coord.update(cx, |c, cx| c.handle_save_image(exported, true, cx));
                }
            }
            "z" if ctrl_or_cmd && ks.modifiers.shift => {
                self.session.update(cx, |s, cx| {
                    s.annotations.redo();
                    cx.notify();
                });
            }
            "z" if ctrl_or_cmd => {
                self.session.update(cx, |s, cx| {
                    s.annotations.undo();
                    cx.notify();
                });
            }
            "delete" | "backspace" => {
                self.session.update(cx, |s, cx| {
                    if s.annot_mode {
                        s.annotations.delete_selected();
                        cx.notify();
                    }
                });
            }
            "l" if !ctrl_or_cmd && !self.editor_only => {
                self.trigger_scroll_mode(cx);
            }
            "up" | "arrowup" => {
                let step = if ks.modifiers.shift { -10 } else { -1 };
                self.session.update(cx, |s, cx| {
                    s.selection.nudge(0, step);
                    cx.notify();
                });
            }
            "down" | "arrowdown" => {
                let step = if ks.modifiers.shift { 10 } else { 1 };
                self.session.update(cx, |s, cx| {
                    s.selection.nudge(0, step);
                    cx.notify();
                });
            }
            "left" | "arrowleft" => {
                let step = if ks.modifiers.shift { -10 } else { -1 };
                self.session.update(cx, |s, cx| {
                    s.selection.nudge(step, 0);
                    cx.notify();
                });
            }
            "right" | "arrowright" => {
                let step = if ks.modifiers.shift { 10 } else { 1 };
                self.session.update(cx, |s, cx| {
                    s.selection.nudge(step, 0);
                    cx.notify();
                });
            }
            _ => {}
        }
    }

    fn trigger_scroll_mode(&mut self, cx: &mut Context<Self>) {
        if self.editor_only {
            return;
        }
        let params = {
            let s = self.session.read(cx);
            let Some(sel_phys) = s.selection.rect else {
                return;
            };
            if sel_phys.is_empty() {
                return;
            }
            let owner_idx = s.hud_owner_display_index(sel_phys);
            let meta = &s.displays[owner_idx];
            // Clamp scrolling capture region to the anchor display so live capture & HUD stay clean.
            let clamped_phys = sel_phys
                .intersection(meta.physical_bounds)
                .unwrap_or(sel_phys);
            let inv_sx = meta.logical_bounds.size.width / meta.physical_bounds.width.max(1) as f32;
            let inv_sy =
                meta.logical_bounds.size.height / meta.physical_bounds.height.max(1) as f32;
            let abs_logical = Rect::new(
                meta.logical_bounds.origin.x
                    + (clamped_phys.x - meta.physical_bounds.x) as f32 * inv_sx,
                meta.logical_bounds.origin.y
                    + (clamped_phys.y - meta.physical_bounds.y) as f32 * inv_sy,
                clamped_phys.width as f32 * inv_sx,
                clamped_phys.height as f32 * inv_sy,
            );
            (
                clamped_phys,
                abs_logical,
                meta.logical_bounds,
                meta.scale_factor,
            )
        };
        let (abs_phys, abs_logical, disp_logical, scale) = params;
        let coord = self.coordinator.clone();
        coord.update(cx, |c, cx| {
            c.start_scroll_capture(abs_phys, abs_logical, disp_logical, scale, cx);
        });
    }

    pub fn trigger_ocr(&mut self, translate: bool, cx: &mut Context<Self>) {
        let (exported, src_ref) = {
            let s = self.session.read(cx);
            let Some(img) = s.build_ocr_image() else {
                return;
            };
            (img, s.source_entry_ref.clone())
        };
        self.session.update(cx, |s, cx| {
            s.ocr_loading = true;
            s.translation_state = InlineTranslationState::Idle;
            cx.notify();
        });
        let weak_session = self.session.downgrade();
        let weak_view = cx.entity().downgrade();
        self.coordinator.update(cx, |c, cx| {
            c.run_ocr_async(
                exported,
                src_ref,
                translate,
                move |res, cx| {
                    let mut text_to_translate = None;
                    let _ = weak_session.update(cx, |s, cx| {
                        s.ocr_loading = false;
                        if let Some(r) = res {
                            if translate {
                                text_to_translate = Some(r.full_text.clone());
                            }
                            s.ocr_result = Some(r);
                        } else {
                            s.ocr_result = None;
                        }
                        cx.notify();
                    });
                    if let Some(full) = text_to_translate {
                        let _ = weak_view.update(cx, |v, cx| v.start_inline_translation(full, cx));
                    }
                },
                cx,
            );
        });
    }

    fn start_inline_translation(&mut self, text: String, cx: &mut Context<Self>) {
        let weak_session = self.session.downgrade();
        let initial = self.coordinator.update(cx, |c, cx| {
            c.start_translation_async(
                text,
                move |state, cx| {
                    let _ = weak_session.update(cx, |s, cx| {
                        s.translation_state = state;
                        cx.notify();
                    });
                },
                cx,
            )
        });
        self.session.update(cx, |s, cx| {
            s.translation_state = initial;
            cx.notify();
        });
    }

    fn select_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        let scale = self.display_scale_factor;
        self.session.update(cx, |s, cx| {
            if !s.polyline_points.is_empty() && tool != AnnotationTool::Polyline {
                s.commit_polyline(scale);
            }
            s.annot_mode = true;
            s.active_tool = tool;
            s.group_last_tool[tool.group().index()] = tool;
            s.sync_active_tool_size_from_memory();
            s.open_tool_dropdown = None;
            cx.notify();
        });
        self.coordinator.update(cx, |c, _| {
            c.last_tool = tool;
        });
    }

    fn click_tool_group(
        &mut self,
        group: AnnotationToolGroup,
        toggle_dropdown_only: bool,
        cx: &mut Context<Self>,
    ) {
        let scale = self.display_scale_factor;
        let selected_tool = self.session.update(cx, |s, cx| {
            let remembered = s.group_last_tool[group.index()];
            let already_active = s.annot_mode && s.active_tool.group() == group;
            if group.has_dropdown() && (toggle_dropdown_only || already_active) {
                if !s.annot_mode {
                    s.annot_mode = true;
                    s.active_tool = remembered;
                    s.sync_active_tool_size_from_memory();
                }
                s.open_tool_dropdown = if s.open_tool_dropdown == Some(group) {
                    None
                } else {
                    Some(group)
                };
                cx.notify();
                return Some(s.active_tool);
            }
            if !s.polyline_points.is_empty() && remembered != AnnotationTool::Polyline {
                s.commit_polyline(scale);
            }
            s.annot_mode = true;
            s.active_tool = remembered;
            s.sync_active_tool_size_from_memory();
            s.open_tool_dropdown = None;
            cx.notify();
            Some(remembered)
        });
        if let Some(tool) = selected_tool {
            self.coordinator.update(cx, |c, _| {
                c.last_tool = tool;
            });
        }
    }
}

fn tool_icon(tool: AnnotationTool) -> Icon {
    match tool {
        AnnotationTool::Select => Icon::MousePointer,
        AnnotationTool::Rect => Icon::Square,
        AnnotationTool::Ellipse => Icon::Circle,
        AnnotationTool::Spotlight => Icon::Lightbulb,
        AnnotationTool::Arrow => Icon::ArrowUpRight,
        AnnotationTool::Line => Icon::Minus,
        AnnotationTool::Polyline => Icon::Polyline,
        AnnotationTool::Magnifier => Icon::Search,
        AnnotationTool::Brush => Icon::Pencil,
        AnnotationTool::Highlighter => Icon::Highlighter,
        AnnotationTool::Text => Icon::TypeTool,
        AnnotationTool::Blur => Icon::Droplet,
        AnnotationTool::Mosaic => Icon::GridMosaic,
        AnnotationTool::SolidRedact => Icon::SquareSolid,
        AnnotationTool::Counter => Icon::Hash,
        AnnotationTool::Eraser => Icon::Eraser,
    }
}

fn tool_label_key(tool: AnnotationTool) -> TextKey {
    match tool {
        AnnotationTool::Select => TextKey::CaptureToolSelect,
        AnnotationTool::Rect => TextKey::CaptureToolRect,
        AnnotationTool::Ellipse => TextKey::CaptureToolEllipse,
        AnnotationTool::Spotlight => TextKey::CaptureToolSpotlight,
        AnnotationTool::Arrow => TextKey::CaptureToolArrow,
        AnnotationTool::Line => TextKey::CaptureToolLine,
        AnnotationTool::Polyline => TextKey::CaptureToolPolyline,
        AnnotationTool::Magnifier => TextKey::CaptureToolMagnifier,
        AnnotationTool::Brush => TextKey::CaptureToolBrush,
        AnnotationTool::Highlighter => TextKey::CaptureToolHighlighter,
        AnnotationTool::Text => TextKey::CaptureToolText,
        AnnotationTool::Blur => TextKey::CaptureToolBlur,
        AnnotationTool::Mosaic => TextKey::CaptureToolMosaic,
        AnnotationTool::SolidRedact => TextKey::CaptureToolRedact,
        AnnotationTool::Counter => TextKey::CaptureToolCounter,
        AnnotationTool::Eraser => TextKey::CaptureToolEraser,
    }
}

impl Drop for CaptureOverlayView {
    fn drop(&mut self) {
        self.wheel_hud_task = None;
        self.refresh_hold_task = None;
        self.uia_probe_task = None;
        self.bg_image = None;
        self.editor_shell_glass.image = None;
        self.main_dock_glass.image = None;
        self.prop_dock_glass.image = None;
        self.side_dock_glass.image = None;
        self.dropdown_glass.image = None;
        self.ui_drag = CaptureUiDrag::None;
        self.sel_shadow_img = None;
        self.editor_backdrop = None;
    }
}

impl Focusable for CaptureOverlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_rounded_corner_scrims(
    window: &mut Window,
    l: f32,
    t: f32,
    r: f32,
    b: f32,
    rad: f32,
    tl: bool,
    tr: bool,
    br: bool,
    bl: bool,
    scrim: Hsla,
) {
    if rad <= 0.5 || r - l < 2.0 || b - t < 2.0 {
        return;
    }
    let rad = rad.min((r - l) * 0.5).min((b - t) * 0.5);
    let steps = 10usize;
    let corners = [
        (
            tl,
            l,
            t,
            l + rad,
            t + rad,
            std::f32::consts::FRAC_PI_2 * 3.0,
            std::f32::consts::PI,
        ),
        (
            tr,
            r,
            t,
            r - rad,
            t + rad,
            0.0,
            -std::f32::consts::FRAC_PI_2,
        ),
        (br, r, b, r - rad, b - rad, std::f32::consts::FRAC_PI_2, 0.0),
        (
            bl,
            l,
            b,
            l + rad,
            b - rad,
            std::f32::consts::PI,
            std::f32::consts::FRAC_PI_2,
        ),
    ];
    for (enabled, cx_corner, cy_corner, arc_cx, arc_cy, a0, a1) in corners {
        if !enabled {
            continue;
        }
        let mut pb = PathBuilder::fill();
        pb.move_to(point(px(cx_corner), px(cy_corner)));
        for i in 0..=steps {
            let frac = i as f32 / steps as f32;
            let ang = a0 + (a1 - a0) * frac;
            pb.line_to(point(
                px(arc_cx + rad * ang.cos()),
                px(arc_cy + rad * ang.sin()),
            ));
        }
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, scrim);
        }
    }
}

impl Render for CaptureOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (win_w, win_h) = self.effective_window_size(window);
        let img_rect = self.active_image_rect(window);
        let (sx, sy) = self.scale_xy_for(img_rect);
        let inv_sx = 1.0 / sx.max(0.01);
        let inv_sy = 1.0 / sy.max(0.01);
        let disp_phys = self.display_physical_bounds;
        let disp_idx = self.display_index;
        let os_dark = ThemeTokens::is_dark_mode(ThemeMode::System, window.appearance());

        let s = self.session.read(cx);
        let theme_mode = s.theme_mode;
        let theme = ThemeTokens::resolve(theme_mode, window.appearance());
        let glass = s.glass.clamped();
        let locale = s.locale;
        let is_dragging = s.is_dragging();
        let annot_mode = s.annot_mode;
        let active_tool = s.active_tool;
        let active_color = s.active_color;
        let active_stroke = s.active_stroke;
        let active_font_size = s.active_font_size;
        let tool_sizes = s.tool_sizes.clone();
        let shape_filled = s.shape_filled;
        let spotlight_ellipse = s.spotlight_ellipse;
        let mosaic_brush_mode = s.mosaic_brush_mode;
        let magnifier_zoom = s.magnifier_zoom;
        let group_last_tool = s.group_last_tool;
        let open_tool_dropdown = s.open_tool_dropdown;
        let corner_radius = s.corner_radius;
        let shadow_enabled = s.shadow_enabled;
        let shadow_blur = s.shadow_blur;
        let aspect_locked = s.selection.aspect_locked;
        let refresh_holding = s.refresh_holding;
        let refresh_count = s.refresh_count;
        let can_undo = s.annotations.can_undo();
        let can_redo = s.annotations.can_redo();
        let has_selected_ann = s.annotations.selected_id.is_some();
        let show_magnifier = s.settings.show_magnifier;
        let active_display_idx = s.active_display_idx;
        let cursor_phys = s.cursor_phys;
        let magnifier_patch = s.magnifier_patch.clone();
        let magnifier_hex = s.magnifier_hex.clone();
        let magnifier_rgb = s.magnifier_rgb.clone();
        let sel_phys_opt = s.selection.rect;
        let hover_phys_opt = if sel_phys_opt.is_none() {
            s.selection.hover_snap
        } else {
            None
        };
        let hud_owner = sel_phys_opt.map(|r| s.hud_owner_display_index(r));
        let side_owner = sel_phys_opt.map(|r| s.side_owner_display_index(r));
        let tb_owner = sel_phys_opt.map(|r| s.toolbar_owner_display_index(r));
        let ann_items = s.annotations.items.clone();
        let draft_clone = s.draft_item.clone();
        let selected_ann_id = s.annotations.selected_id;
        let selected_ann_handles = s.annotations.selected_handles();
        let hovered_ann_id = s.hovered_ann_id;
        let wheel_hud = s
            .wheel_hud
            .clone()
            .filter(|t| Instant::now() < t.expires_at);
        let editing_text_id = s.editing_text_id;
        let pending_text_pos = if s.pending_text_display_idx == Some(disp_idx) {
            s.pending_text_pos
        } else {
            None
        };
        let ocr_loading = s.ocr_loading;
        let ocr_result_clone = if tb_owner.unwrap_or(0) == disp_idx {
            s.ocr_result.clone()
        } else {
            None
        };
        let translation_state = s.translation_state.clone();
        let src_entry_ref = s.source_entry_ref.clone();
        let _ = s;

        let src_pixels = self.display_image.clone();
        let view_weak_drag = cx.entity().downgrade();
        let phys_to_ui_x = |vx: f32| img_rect.left() + (vx - disp_phys.x as f32) * inv_sx;
        let phys_to_ui_y = |vy: f32| img_rect.top() + (vy - disp_phys.y as f32) * inv_sy;

        let mut editor_shell_dark = theme.is_dark;
        let mut root = div()
            .id("capture-overlay-root")
            .relative()
            .size_full()
            .bg(if self.editor_only {
                gpui::transparent_black()
            } else {
                rgb(0x0B0F17).into()
            })
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .cursor(self.hover_cursor)
            .on_scroll(cx.listener(Self::handle_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_key_down(cx.listener(Self::handle_key_down));

        // 0. Standalone scrolling-screenshot / image editor: rounded 18px Settings-grade frosted
        //    Liquid Glass studio window floating over the real desktop backdrop (ZERO black box!).
        if self.editor_only {
            let card_w = (win_w - EDITOR_GLASS_PAD * 2.0).max(200.0);
            let card_h = (win_h - EDITOR_GLASS_PAD * 2.0).max(200.0);
            let (shell_glass, is_ed_dark) = self
                .resolve_editor_shell_glass(card_w, card_h, theme_mode, os_dark, glass, window, cx);
            editor_shell_dark = is_ed_dark;
            let mut shell = div()
                .absolute()
                .left(px(EDITOR_GLASS_PAD))
                .top(px(EDITOR_GLASS_PAD))
                .w(px(card_w))
                .h(px(card_h))
                .rounded(px(18.0));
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
                let st = if is_ed_dark {
                    ThemeTokens::dark()
                } else {
                    ThemeTokens::light()
                };
                shell = shell
                    .bg(st.solid_card_bg)
                    .border_1()
                    .border_color(st.border)
                    .shadow(st.popover_shadow());
            }
            root = root.child(shell);
        }

        // 1. Frozen screenshot: 1:1 `.inset_0().size_full()` in capture mode (ZERO pixel shift!),
        //    or elevated hairline-framed stitched image inside the Liquid Glass studio in editor_only mode.
        if let Some(bg) = self.bg_image.clone() {
            if self.editor_only {
                let frame_border = if editor_shell_dark {
                    rgba(0xFFFFFF2E)
                } else {
                    rgba(0x0F172A1E)
                };
                let frame_shadow = if editor_shell_dark {
                    ThemeTokens::dark().popover_shadow()
                } else {
                    ThemeTokens::light().popover_shadow()
                };
                root = root.child(
                    div()
                        .absolute()
                        .left(px(img_rect.left()))
                        .top(px(img_rect.top()))
                        .w(px(img_rect.size.width))
                        .h(px(img_rect.size.height))
                        .rounded(px(8.0))
                        .overflow_hidden()
                        .border_1()
                        .border_color(frame_border)
                        .shadow(frame_shadow)
                        .child(img(bg).size_full().object_fit(ObjectFit::Fill)),
                );
            } else {
                root = root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .size_full()
                        .child(img(bg).size_full().object_fit(ObjectFit::Fill)),
                );
            }
        }

        // 2. Dark dim scrim outside the active cross-monitor selection (4 crisp non-overlapping strips
        //    plus live concave corner masks when `corner_radius > 0`).
        //    Rendered strictly BELOW annotations so out-of-bounds annotations remain visible and
        //    grab-able when dragged partially outside the selection box!
        let scrim = rgba(0x0000007A);
        let active_phys = sel_phys_opt.or(hover_phys_opt);
        let visible_sel_ui = active_phys.and_then(|full_phys| {
            full_phys.intersection(disp_phys).map(|vis_phys| {
                let l = phys_to_ui_x(vis_phys.x as f32).clamp(0.0, win_w);
                let t_y = phys_to_ui_y(vis_phys.y as f32).clamp(0.0, win_h);
                let ri = phys_to_ui_x(vis_phys.right() as f32).clamp(l, win_w);
                let b = phys_to_ui_y(vis_phys.bottom() as f32).clamp(t_y, win_h);
                (full_phys, vis_phys, l, t_y, ri, b)
            })
        });
        if !self.editor_only {
            if let Some((full_phys, vis_phys, l, t_y, ri, b)) = visible_sel_ui {
                root = root
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .w(px(win_w))
                            .h(px(t_y))
                            .bg(scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(b))
                            .w(px(win_w))
                            .h(px((win_h - b).max(0.0)))
                            .bg(scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(t_y))
                            .w(px(l))
                            .h(px((b - t_y).max(0.0)))
                            .bg(scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(ri))
                            .top(px(t_y))
                            .w(px((win_w - ri).max(0.0)))
                            .h(px((b - t_y).max(0.0)))
                            .bg(scrim),
                    );
                if sel_phys_opt.is_some() && corner_radius > 0 {
                    let tl = vis_phys.x == full_phys.x && vis_phys.y == full_phys.y;
                    let tr = vis_phys.right() == full_phys.right() && vis_phys.y == full_phys.y;
                    let br = vis_phys.right() == full_phys.right()
                        && vis_phys.bottom() == full_phys.bottom();
                    let bl = vis_phys.x == full_phys.x && vis_phys.bottom() == full_phys.bottom();
                    let rad_ui = corner_radius as f32;
                    let scrim_hsla: Hsla = scrim.into();
                    root = root.child(
                        canvas(
                            |_, _, _| (),
                            move |_, _, window, _| {
                                paint_rounded_corner_scrims(
                                    window, l, t_y, ri, b, rad_ui, tl, tr, br, bl, scrim_hsla,
                                );
                            },
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    );
                }
            } else {
                root = root.child(div().absolute().inset_0().size_full().bg(scrim));
            }
        }

        // 3. Vector annotation canvas layer + global capture-phase drag forwarding
        //    Placed STRICTLY BELOW our own UI (selection border, handles, W×H HUD, loupe, toolbar)
        //    so Blur/Mosaic/Shapes can extend outside the selection box without ever covering UI!
        let canvas_ox = img_rect.left() - disp_phys.x as f32 * inv_sx;
        let canvas_oy = img_rect.top() - disp_phys.y as f32 * inv_sy;
        let src_ox = disp_phys.x as f32;
        let src_oy = disp_phys.y as f32;
        let spotlight_clip = if self.editor_only {
            (
                img_rect.left(),
                img_rect.top(),
                img_rect.right(),
                img_rect.bottom(),
            )
        } else if let Some(vis_phys) = sel_phys_opt.and_then(|s| s.intersection(disp_phys)) {
            let l = phys_to_ui_x(vis_phys.x as f32).clamp(0.0, win_w);
            let t_y = phys_to_ui_y(vis_phys.y as f32).clamp(0.0, win_h);
            let ri = phys_to_ui_x(vis_phys.right() as f32).clamp(l, win_w);
            let b = phys_to_ui_y(vis_phys.bottom() as f32).clamp(t_y, win_h);
            (l, t_y, ri, b)
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        let text_items = ann_items.clone();
        root = root.child(
            canvas(
                |_, _, _| (),
                move |_bounds, _, window, _| {
                    paint_annotation_items(
                        window,
                        &ann_items,
                        draft_clone.as_ref(),
                        selected_ann_id,
                        hovered_ann_id,
                        AnnotationViewport {
                            origin_x: canvas_ox,
                            origin_y: canvas_oy,
                            scale_x: inv_sx,
                            scale_y: inv_sy,
                            source_origin_x: src_ox,
                            source_origin_y: src_oy,
                            clip_bounds: Some(spotlight_clip),
                        },
                        Some(src_pixels.as_ref()),
                    );
                    let weak_move = view_weak_drag.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let handled = weak_move
                                .update(cx, |v, cx| {
                                    if !matches!(v.ui_drag, CaptureUiDrag::None) {
                                        v.handle_ui_drag_move(ev, window, cx);
                                        true
                                    } else if v.session.read(cx).is_dragging() {
                                        v.handle_mouse_move(ev, window, cx);
                                        true
                                    } else {
                                        false
                                    }
                                })
                                .unwrap_or(false);
                            if handled {
                                cx.stop_propagation();
                            }
                        }
                    });
                    let weak_up = view_weak_drag.clone();
                    window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                            let handled = weak_up
                                .update(cx, |v, cx| {
                                    if v.has_active_ui_interaction(cx) {
                                        v.handle_ui_drag_up(window, cx);
                                        true
                                    } else if v.session.read(cx).is_dragging() {
                                        v.handle_mouse_up(ev, window, cx);
                                        true
                                    } else {
                                        false
                                    }
                                })
                                .unwrap_or(false);
                            if handled {
                                cx.stop_propagation();
                            }
                        }
                    });
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        );

        // 3b. Render committed text & counter labels crisply via GPUI text elements (full CJK!).
        //     Skips whichever text annotation is currently being edited inline to avoid ghosting.
        for item in &text_items {
            if editing_text_id == Some(item.id) {
                continue;
            }
            match &item.kind {
                AnnotationKind::Text {
                    x,
                    y,
                    text,
                    font_size,
                } => {
                    let ux = phys_to_ui_x(*x);
                    let uy = phys_to_ui_y(*y);
                    if ux > -400.0 && ux < win_w + 100.0 && uy > -100.0 && uy < win_h + 100.0 {
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(ux))
                                .top(px(uy))
                                .text_size(px((*font_size * inv_sx).max(12.0)))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(item.color.to_u32_rgb()))
                                .child(text.clone()),
                        );
                    }
                }
                AnnotationKind::Counter {
                    x,
                    y,
                    number,
                    radius,
                } => {
                    let r = (*radius * inv_sx).max(10.0);
                    let ux = phys_to_ui_x(*x);
                    let uy = phys_to_ui_y(*y);
                    if ux > -r * 2.0
                        && ux < win_w + r * 2.0
                        && uy > -r * 2.0
                        && uy < win_h + r * 2.0
                    {
                        let luma = 0.299 * item.color.r as f32
                            + 0.587 * item.color.g as f32
                            + 0.114 * item.color.b as f32;
                        let ink = if luma > 180.0 {
                            rgb(0x111827)
                        } else {
                            rgb(0xFFFFFF)
                        };
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(ux - r))
                                .top(px(uy - r))
                                .w(px(r * 2.0))
                                .h(px(r * 2.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px((r * 1.1).max(10.0)))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(ink)
                                .child(number.to_string()),
                        );
                    }
                }
                _ => {}
            }
        }

        // 4. Selection border (live rounded corner + STRICTLY EXTERIOR hollow shadow),
        //    8 always-visible resize handles (active EVEN while annotating!), Dimensions HUD,
        //    OR sleek draggable Liquid Glass studio header in `editor_only` mode.
        if !self.editor_only
            && let Some((full_phys, vis_phys, l, t_y, ri, b)) = visible_sel_ui
        {
            let border_color = if sel_phys_opt.is_some() {
                rgb(0x3B82F6)
            } else {
                rgb(0x60A5FA)
            };
            let live_r = if sel_phys_opt.is_some() {
                (corner_radius as f32)
                    .min((ri - l) * 0.5)
                    .min((b - t_y) * 0.5)
            } else {
                0.0
            };

            // Strictly hollow exterior drop shadow (`sd_fg <= 0 -> alpha == 0`):
            // NEVER leaks inside the transparent selection box!
            if sel_phys_opt.is_some() && shadow_enabled {
                let sel_w_ui = (ri - l).max(1.0);
                let sel_h_ui = (b - t_y).max(1.0);
                if let Some((sh_img, pad_x, pad_top, pad_bottom)) = self
                    .resolve_selection_exterior_shadow(
                        sel_w_ui,
                        sel_h_ui,
                        live_r,
                        shadow_blur as f32,
                        window,
                        cx,
                    )
                {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(l - pad_x))
                            .top(px(t_y - pad_top))
                            .w(px(sel_w_ui + pad_x * 2.0))
                            .h(px(sel_h_ui + pad_top + pad_bottom))
                            .child(img(sh_img).size_full().object_fit(ObjectFit::Fill)),
                    );
                }
            }

            let mut border_div = div()
                .absolute()
                .left(px(l))
                .top(px(t_y))
                .w(px((ri - l).max(1.0)))
                .h(px((b - t_y).max(1.0)))
                .when(live_r > 0.5, |el| el.rounded(px(live_r)))
                .border_color(border_color);
            if vis_phys.x == full_phys.x {
                border_div = border_div.border_l_2();
            }
            if vis_phys.right() == full_phys.right() {
                border_div = border_div.border_r_2();
            }
            if vis_phys.y == full_phys.y {
                border_div = border_div.border_t_2();
            }
            if vis_phys.bottom() == full_phys.bottom() {
                border_div = border_div.border_b_2();
            }
            root = root.child(border_div);

            // Always show all 8 selection resize handles (including during edit/annotation mode!)
            if sel_phys_opt.is_some() {
                let fl = full_phys.x;
                let ft = full_phys.y;
                let fr = full_phys.right();
                let fb = full_phys.bottom();
                let fmx = fl + (full_phys.width as i32) / 2;
                let fmy = ft + (full_phys.height as i32) / 2;
                for (hx_p, hy_p) in [
                    (fl, ft),
                    (fmx, ft),
                    (fr, ft),
                    (fl, fmy),
                    (fr, fmy),
                    (fl, fb),
                    (fmx, fb),
                    (fr, fb),
                ] {
                    let on_this_disp = hx_p >= disp_phys.x
                        && hx_p <= disp_phys.right()
                        && hy_p >= disp_phys.y
                        && hy_p <= disp_phys.bottom();
                    if on_this_disp {
                        let hx = phys_to_ui_x(hx_p as f32).clamp(0.0, win_w);
                        let hy = phys_to_ui_y(hy_p as f32).clamp(0.0, win_h);
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(hx - HANDLE_VISUAL_SIZE * 0.5))
                                .top(px(hy - HANDLE_VISUAL_SIZE * 0.5))
                                .w(px(HANDLE_VISUAL_SIZE))
                                .h(px(HANDLE_VISUAL_SIZE))
                                .rounded(px(2.5))
                                .bg(rgb(0xFFFFFF))
                                .border_1()
                                .border_color(rgb(0x1D4ED8))
                                .shadow(ThemeTokens::dark().control_lift_shadow()),
                        );
                    }
                }
            }

            if sel_phys_opt.is_some() && hud_owner == Some(disp_idx) {
                let hud_y = if t_y >= 30.0 { t_y - 28.0 } else { t_y + 6.0 };
                let mut hud_row = div()
                    .absolute()
                    .left(px(l.min((win_w - 220.0).max(0.0))))
                    .top(px(hud_y))
                    .px(px(9.0))
                    .py(px(3.5))
                    .rounded(px(8.0))
                    .bg(rgba(0x0F172AE0))
                    .border_1()
                    .border_color(rgba(0xFFFFFF20))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .text_color(rgb(0xF8FAFC))
                    .child(format!("{} × {} px", full_phys.width, full_phys.height));
                if corner_radius > 0 {
                    hud_row = hud_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(rgba(0x38BDF82A))
                            .text_size(px(10.0))
                            .text_color(rgb(0x7DD3FC))
                            .child(format!("R{corner_radius}")),
                    );
                }
                if aspect_locked {
                    hud_row = hud_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(rgba(0x60A5FA2E))
                            .text_size(px(10.0))
                            .text_color(rgb(0x93C5FD))
                            .child(t(locale, TextKey::CaptureSideAspectLocked)),
                    );
                }
                if shadow_enabled {
                    hud_row = hud_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(rgba(0xA855F72E))
                            .text_size(px(10.0))
                            .text_color(rgb(0xD8B4FE))
                            .child(format!(
                                "{} {shadow_blur}",
                                t(locale, TextKey::CaptureSideShadowShort)
                            )),
                    );
                }
                root = root.child(hud_row);
            }
        }

        // 4a. Selected annotation corner / endpoint resize handles (strictly above canvas, below docks)
        for (handle, hx_p, hy_p) in &selected_ann_handles {
            let hx = phys_to_ui_x(*hx_p);
            let hy = phys_to_ui_y(*hy_p);
            if hx >= -12.0 && hx <= win_w + 12.0 && hy >= -12.0 && hy <= win_h + 12.0 {
                let h_cur = match handle {
                    AnnotationHandle::NorthWest | AnnotationHandle::SouthEast => {
                        CursorStyle::ResizeUpLeftDownRight
                    }
                    AnnotationHandle::NorthEast | AnnotationHandle::SouthWest => {
                        CursorStyle::ResizeUpRightDownLeft
                    }
                    AnnotationHandle::Start | AnnotationHandle::End => CursorStyle::PointingHand,
                };
                root = root.child(
                    div()
                        .absolute()
                        .left(px(hx - 5.0))
                        .top(px(hy - 5.0))
                        .w(px(10.0))
                        .h(px(10.0))
                        .rounded_full()
                        .bg(rgb(0x06B6D4))
                        .border_2()
                        .border_color(rgb(0xFFFFFF))
                        .shadow(ThemeTokens::dark().control_lift_shadow())
                        .cursor(h_cur),
                );
            }
        }

        // 4a-bis. Standalone Liquid Glass studio draggable 38px header bar (`editor_only`)
        if self.editor_only {
            let card_w = (win_w - EDITOR_GLASS_PAD * 2.0).max(200.0);
            let ed_pal =
                GlassControlPalette::resolve(editor_shell_dark, glass.engine != GlassEngine::Solid);
            let ed_hover = ed_pal.hover_bg;
            let ed_close_tint: Hsla = if editor_shell_dark {
                rgb(0xFCA5A5).into()
            } else {
                rgb(0xDC2626).into()
            };
            let dims_text = format!(
                "{} × {} px",
                self.display_image.width, self.display_image.height
            );
            let header = div()
                .id("cap-editor-header")
                .absolute()
                .left(px(EDITOR_GLASS_PAD))
                .top(px(EDITOR_GLASS_PAD))
                .w(px(card_w))
                .h(px(38.0))
                .px(px(14.0))
                .flex()
                .items_center()
                .justify_between()
                .occlude()
                .window_control_area(WindowControlArea::Drag)
                .on_mouse_down(MouseButton::Left, |_, window, _| {
                    #[cfg(target_os = "macos")]
                    window.start_window_move();
                    #[cfg(not(target_os = "macos"))]
                    let _ = window;
                })
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .px(px(9.0))
                                .py(px(3.0))
                                .rounded_full()
                                .bg(ed_pal.track_bg)
                                .text_size(px(11.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(ed_pal.ink_primary)
                                .child(dims_text),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(ed_pal.ink_muted)
                                .child(t(locale, tool_label_key(active_tool))),
                        ),
                )
                .child(
                    div()
                        .id("cap-editor-close")
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded_full()
                        .hover(move |st| st.bg(ed_hover))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|v, _, _, cx| {
                            let coord = v.coordinator.clone();
                            coord.update(cx, |c, cx| c.close_all_overlays(cx));
                        }))
                        .tooltip(move |_w, cx| {
                            let lbl = t(locale, TextKey::CaptureActionCancel);
                            cx.new(|_| CaptureTooltip(lbl)).into()
                        })
                        .child(icon(Icon::Close, 13.5, ed_close_tint)),
                );
            root = root.child(header);
        }

        // 4b. PixPin-style direct-on-canvas transparent inline text editor (actual color & font size!)
        if let Some((tx, ty)) = pending_text_pos {
            let live_font_sz = (active_font_size * inv_sx).clamp(12.0, 84.0);
            let live_text = self.text_input.read(cx).text().to_string();
            let est_chars_w: f32 = live_text
                .chars()
                .map(|c| if c.is_ascii() { 0.65 } else { 1.08 })
                .sum::<f32>()
                * live_font_sz;
            let raw_left = (phys_to_ui_x(tx) - 6.0).clamp(4.0, (win_w - 140.0).max(4.0));
            let max_box_w = (win_w - raw_left - 8.0).max(120.0);
            let box_w = (est_chars_w + 48.0).clamp(140.0, max_box_w);
            let box_h = (live_font_sz * 1.4 + 8.0).max(28.0);
            let raw_top = (phys_to_ui_y(ty) - 4.0).clamp(4.0, (win_h - box_h - 4.0).max(4.0));

            root = root.child(
                div()
                    .absolute()
                    .left(px(raw_left))
                    .top(px(raw_top))
                    .w(px(box_w))
                    .h(px(box_h))
                    .px(px(5.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(rgba(0x0B0F1733))
                    .border_1()
                    .border_dashed()
                    .border_color(rgba(0x38BDF8DD))
                    .flex()
                    .items_center()
                    .occlude()
                    .on_scroll(cx.listener(Self::handle_scroll))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(self.text_input.clone()),
            );
        }

        // 4. Zero-GPU-churn pixel magnifier + color picker loupe ONLY on the monitor holding the cursor
        if show_magnifier && !annot_mode && !self.editor_only && active_display_idx == disp_idx {
            let cur_x = phys_to_ui_x(cursor_phys.0 as f32).clamp(0.0, win_w);
            let cur_y = phys_to_ui_y(cursor_phys.1 as f32).clamp(0.0, win_h);
            let loupe_x = if cur_x + 150.0 > win_w {
                cur_x - 146.0
            } else {
                cur_x + 18.0
            };
            let loupe_y = if cur_y + 180.0 > win_h {
                cur_y - 176.0
            } else {
                cur_y + 20.0
            };
            let mut loupe = div()
                .absolute()
                .left(px(loupe_x.max(4.0)))
                .top(px(loupe_y.max(4.0)))
                .w(px(120.0))
                .rounded(px(8.0))
                .overflow_hidden()
                .bg(rgba(0x111827E8))
                .border_1()
                .border_color(rgba(0xFFFFFF2E))
                .flex()
                .flex_col();
            if let Some(patch) = magnifier_patch {
                loupe = loupe.child(
                    div().relative().w(px(120.0)).h(px(120.0)).child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let side = patch.width.min(patch.height).max(1);
                                let cell_w = bounds.size.width.as_f32() / side as f32;
                                let cell_h = bounds.size.height.as_f32() / side as f32;
                                let ox = bounds.origin.x.as_f32();
                                let oy = bounds.origin.y.as_f32();
                                for py in 0..side {
                                    for px_i in 0..side {
                                        let idx = (py as usize * patch.width as usize
                                            + px_i as usize)
                                            * 4;
                                        if idx + 3 < patch.rgba.len() {
                                            let col_u32 = ((patch.rgba[idx] as u32) << 16)
                                                | ((patch.rgba[idx + 1] as u32) << 8)
                                                | (patch.rgba[idx + 2] as u32);
                                            let cb = Bounds::new(
                                                point(
                                                    px(ox + px_i as f32 * cell_w),
                                                    px(oy + py as f32 * cell_h),
                                                ),
                                                gpui::size(px(cell_w + 0.5), px(cell_h + 0.5)),
                                            );
                                            window.paint_quad(gpui::fill(cb, rgb(col_u32)));
                                        }
                                    }
                                }
                                let mid = (side / 2) as f32;
                                let center_b = Bounds::new(
                                    point(px(ox + mid * cell_w), px(oy + mid * cell_h)),
                                    gpui::size(px(cell_w), px(cell_h)),
                                );
                                window.paint_quad(gpui::quad(
                                    center_b,
                                    px(0.0),
                                    gpui::transparent_black(),
                                    gpui::Edges::all(px(1.5)),
                                    rgb(0x38BDF8),
                                    gpui::BorderStyle::Solid,
                                ));
                            },
                        )
                        .size_full(),
                    ),
                );
            }
            loupe = loupe.child(
                div()
                    .px(px(8.0))
                    .py(px(5.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0xF9FAFB))
                            .child(magnifier_hex),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb(0x9CA3AF))
                            .child(format!("RGB({magnifier_rgb})")),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(rgb(0x6B7280))
                            .child(t(locale, TextKey::CaptureMagnifierHint)),
                    ),
            );
            root = root.child(loupe);
        }

        // 5. Right-Side 4-Control Vertical Liquid Glass Pill (Corner Radius, Aspect Lock, Shadow,
        //    Click/Hold Refresh) anchored outside top-right of the active selection box.
        if !is_dragging
            && !self.editor_only
            && let Some(sel_phys) = sel_phys_opt
            && sel_phys.width >= 24
            && sel_phys.height >= 24
            && side_owner == Some(disp_idx)
        {
            let vis = sel_phys.intersection(disp_phys).unwrap_or(disp_phys);
            let sel_r = phys_to_ui_x(vis.right() as f32);
            let sel_t = phys_to_ui_y(vis.y as f32);

            let side_x = if sel_r + 10.0 + SIDE_PILL_W <= win_w - 8.0 {
                sel_r + 10.0
            } else {
                (sel_r - SIDE_PILL_W - 10.0).max(8.0)
            };
            let side_y = sel_t.clamp(8.0, (win_h - SIDE_PILL_H - 8.0).max(8.0));

            let (side_glass, side_dark) = Self::resolve_cached_dock_glass(
                &mut self.side_dock_glass,
                &self.display_image,
                img_rect,
                sx,
                sy,
                side_x,
                side_y,
                SIDE_PILL_W,
                SIDE_PILL_H,
                SIDE_PILL_W * 0.5,
                theme_mode,
                os_dark,
                glass,
                refresh_count,
                window,
                cx,
            );

            let side_ink: Hsla = if side_dark {
                rgb(0xF1F5F9).into()
            } else {
                rgb(0x0F172A).into()
            };
            let side_hover_bg = if side_dark {
                rgba(0xFFFFFF22)
            } else {
                rgba(0x0F172A14)
            };
            let side_active_bg = if side_dark {
                rgba(0x38BDF838)
            } else {
                rgba(0x2563EB24)
            };
            let side_active_ink: Hsla = if side_dark {
                rgb(0x7DD3FC).into()
            } else {
                rgb(0x1D4ED8).into()
            };
            let refresh_active_bg = if side_dark {
                rgba(0x38BDF848)
            } else {
                rgba(0x0284C72E)
            };

            let side_btn = |id: &'static str, ic: Icon, active: bool, tip: TextKey| {
                div()
                    .id(id)
                    .relative()
                    .w(px(32.0))
                    .h(px(32.0))
                    .rounded_full()
                    .bg(if active {
                        side_active_bg.into()
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(move |st| {
                        st.bg(if active {
                            side_active_bg
                        } else {
                            side_hover_bg
                        })
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(move |_w, cx| {
                        let lbl = t(locale, tip);
                        cx.new(|_| CaptureTooltip(lbl)).into()
                    })
                    .child(icon(
                        ic,
                        15.0,
                        if active { side_active_ink } else { side_ink },
                    ))
            };

            let mut side_pill = div()
                .id("cap-side-pill")
                .absolute()
                .left(px(side_x))
                .top(px(side_y))
                .w(px(SIDE_PILL_W))
                .h(px(SIDE_PILL_H))
                .rounded_full()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation());

            if let Some(glass_img) = side_glass {
                side_pill = side_pill.child(
                    div()
                        .absolute()
                        .left(px(-DOCK_GLASS_PAD))
                        .top(px(-DOCK_GLASS_PAD))
                        .w(px(SIDE_PILL_W + DOCK_GLASS_PAD * 2.0))
                        .h(px(SIDE_PILL_H + DOCK_GLASS_PAD * 2.0))
                        .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
                );
            } else {
                let st = if side_dark {
                    ThemeTokens::dark()
                } else {
                    ThemeTokens::light()
                };
                side_pill = side_pill
                    .bg(st.solid_card_bg)
                    .border_1()
                    .border_color(st.border)
                    .shadow(st.popover_shadow());
            }

            let radius_btn = side_btn(
                "cap-side-radius",
                Icon::CornerRadius,
                corner_radius > 0,
                TextKey::CaptureSideCornerRadius,
            )
            .on_scroll(cx.listener(Self::handle_corner_radius_wheel))
            .on_click(cx.listener(|v, _, _, cx| {
                let (next_r, lbl) = v.session.update(cx, |s, cx| {
                    let r = s.toggle_corner_radius();
                    cx.notify();
                    (r, t(s.locale, TextKey::CaptureWheelRadiusLabel).to_string())
                });
                v.show_wheel_hud(lbl, format!("{next_r}px"), None, cx);
            }))
            .when(corner_radius > 0, |el| {
                el.child(
                    div()
                        .absolute()
                        .right(px(1.0))
                        .bottom(px(0.0))
                        .px(px(3.0))
                        .rounded(px(4.0))
                        .bg(if side_dark {
                            rgba(0x0F172AE0)
                        } else {
                            rgba(0xFFFFFFE6)
                        })
                        .text_size(px(8.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(side_active_ink)
                        .child(format!("{corner_radius}")),
                )
            });

            let aspect_btn = side_btn(
                "cap-side-aspect",
                Icon::AspectRatio,
                aspect_locked,
                TextKey::CaptureSideAspectRatio,
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.session.update(cx, |s, cx| {
                    let next = !s.selection.aspect_locked;
                    s.selection.set_aspect_locked(next);
                    cx.notify();
                });
            }));

            let shadow_btn = side_btn(
                "cap-side-shadow",
                Icon::DropShadow,
                shadow_enabled,
                TextKey::CaptureSideShadow,
            )
            .on_scroll(cx.listener(Self::handle_shadow_wheel))
            .on_click(cx.listener(|v, _, _, cx| {
                let (enabled, blur, lbl) = v.session.update(cx, |s, cx| {
                    let en = s.toggle_shadow();
                    cx.notify();
                    (
                        en,
                        s.shadow_blur,
                        t(s.locale, TextKey::CaptureWheelShadowLabel).to_string(),
                    )
                });
                let val = if enabled {
                    format!("{blur}px")
                } else {
                    "0px".to_string()
                };
                v.show_wheel_hud(lbl, val, None, cx);
            }));

            let refresh_btn = div()
                .id("cap-side-refresh")
                .w(px(32.0))
                .h(px(32.0))
                .rounded_full()
                .bg(if refresh_holding {
                    refresh_active_bg.into()
                } else {
                    gpui::transparent_black()
                })
                .hover(move |st| {
                    st.bg(if refresh_holding {
                        refresh_active_bg
                    } else {
                        side_hover_bg
                    })
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .tooltip(move |_w, cx| {
                    let lbl = t(locale, TextKey::CaptureSideRefresh);
                    cx.new(|_| CaptureTooltip(lbl)).into()
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|v, _, _, cx| {
                        cx.stop_propagation();
                        v.start_refresh_hold(cx);
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|v, _, _, cx| {
                        cx.stop_propagation();
                        v.stop_refresh_hold(cx);
                    }),
                )
                .child(icon(
                    Icon::Refresh,
                    15.0,
                    if refresh_holding {
                        side_active_ink
                    } else {
                        side_ink
                    },
                ));

            side_pill = side_pill.child(
                div()
                    .relative()
                    .size_full()
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_between()
                    .gap(px(4.0))
                    .child(radius_btn)
                    .child(aspect_btn)
                    .child(shadow_btn)
                    .child(refresh_btn),
            );

            root = root.child(side_pill);
        }

        // 6. Unified Liquid Glass Main Dock + Floating Secondary Property Island +
        //    Floating Liquid Glass Tool Dropdown (ZERO hard vertical divider lines,
        //    shared Settings-page Liquid Glass control primitives, ZERO right-end clipping!)
        if !is_dragging
            && let Some(sel_phys) = sel_phys_opt
            && sel_phys.width >= 24
            && sel_phys.height >= 24
            && tb_owner == Some(disp_idx)
        {
            let vis = sel_phys.intersection(disp_phys).unwrap_or(disp_phys);
            let sel_l = phys_to_ui_x(vis.x as f32);
            let sel_r = phys_to_ui_x(vis.right() as f32);
            let sel_t = phys_to_ui_y(vis.y as f32);
            let sel_b = phys_to_ui_y(vis.bottom() as f32);

            let dock_src_arc: Arc<PixelBuffer> = if self.editor_only {
                self.editor_backdrop
                    .clone()
                    .unwrap_or_else(|| Arc::new(synthetic_editor_backdrop(editor_shell_dark)))
            } else {
                self.display_image.clone()
            };
            let dock_src_buf: &PixelBuffer = dock_src_arc.as_ref();
            let (dock_src_rect, dock_sx, dock_sy) = if self.editor_only {
                (
                    Rect::new(0.0, 0.0, win_w, win_h),
                    dock_src_buf.width as f32 / win_w.max(1.0),
                    dock_src_buf.height as f32 / win_h.max(1.0),
                )
            } else {
                (img_rect, sx, sy)
            };

            let outer_margin = if self.editor_only {
                EDITOR_GLASS_PAD + 10.0
            } else {
                8.0
            };
            let max_avail_w = (win_w - outer_margin * 2.0).max(360.0);
            let action_count = if self.editor_only { 5usize } else { 7usize };

            // Exact unclipped geometry with graceful narrow-screen compaction so the right-end
            // Cancel / Copy buttons NEVER clip on narrow displays or small editor windows.
            let full_tool_rects =
                tool_slot_rects_with_dims(TOOL_SLOT_SINGLE_W, TOOL_SLOT_DROP_W, TOOL_SLOT_GAP);
            let full_track_outer =
                full_tool_rects.last().map(|&(x, w)| x + w).unwrap_or(310.0) + 4.0;
            let full_actions_w =
                (action_count as f32) * 30.0 + (action_count as f32) * 2.0 + 4.0 + 32.0;
            let full_main_w = 7.0 * 2.0 + full_track_outer + 10.0 + full_actions_w + 4.0;

            let compact = (max_avail_w / full_main_w).clamp(0.70, 1.0);
            let (
                slot_single_w,
                slot_drop_w,
                slot_gap,
                act_btn_w,
                act_gap,
                copy_ml,
                copy_w,
                dock_px,
                cluster_gap,
            ) = if full_main_w <= max_avail_w {
                (
                    TOOL_SLOT_SINGLE_W,
                    TOOL_SLOT_DROP_W,
                    TOOL_SLOT_GAP,
                    30.0f32,
                    2.0f32,
                    4.0f32,
                    32.0f32,
                    7.0f32,
                    10.0f32,
                )
            } else {
                (
                    (TOOL_SLOT_SINGLE_W * compact).floor().max(22.0),
                    (TOOL_SLOT_DROP_W * compact).floor().max(30.0),
                    if compact < 0.88 { 1.0 } else { TOOL_SLOT_GAP },
                    (30.0 * compact).floor().max(22.0),
                    if compact < 0.88 { 1.0 } else { 2.0 },
                    if compact < 0.88 { 2.0 } else { 4.0 },
                    (32.0 * compact).floor().max(24.0),
                    if compact < 0.88 { 5.0 } else { 7.0 },
                    (10.0 * compact).floor().max(4.0),
                )
            };
            let drop_caret_w = (slot_drop_w * 0.33).floor().clamp(10.0, 14.0);
            let drop_main_w = (slot_drop_w - drop_caret_w).max(18.0);

            let tool_rects = tool_slot_rects_with_dims(slot_single_w, slot_drop_w, slot_gap);
            let track_inner_w = tool_rects.last().map(|&(x, w)| x + w).unwrap_or(310.0);
            let track_outer_w = track_inner_w + 4.0;
            let actions_w = (action_count as f32) * act_btn_w
                + (action_count as f32) * act_gap
                + copy_ml
                + copy_w;
            let main_w =
                (dock_px * 2.0 + track_outer_w + cluster_gap + actions_w + 4.0).min(max_avail_w);
            let main_x = if self.editor_only {
                ((win_w - main_w) * 0.5).max(outer_margin)
            } else {
                (sel_r - main_w).max(sel_l).clamp(
                    outer_margin,
                    (win_w - main_w - outer_margin).max(outer_margin),
                )
            };
            let stacked_h = if annot_mode {
                MAIN_DOCK_H + 8.0 + PROP_DOCK_H
            } else {
                MAIN_DOCK_H
            };
            let (main_y, prop_above) = if self.editor_only {
                (
                    (win_h - EDITOR_GLASS_PAD - MAIN_DOCK_H - 12.0).max(EDITOR_GLASS_PAD + 44.0),
                    true,
                )
            } else if sel_b + 10.0 + stacked_h <= win_h - 6.0 {
                (sel_b + 10.0, false)
            } else if sel_t - 10.0 - stacked_h >= 6.0 {
                (sel_t - 10.0 - MAIN_DOCK_H, true)
            } else {
                ((win_h - MAIN_DOCK_H - 14.0).max(8.0), true)
            };

            let (main_glass, dock_dark) = Self::resolve_cached_dock_glass(
                &mut self.main_dock_glass,
                dock_src_buf,
                dock_src_rect,
                dock_sx,
                dock_sy,
                main_x,
                main_y,
                main_w,
                MAIN_DOCK_H,
                MAIN_DOCK_H * 0.5,
                theme_mode,
                os_dark,
                glass,
                refresh_count,
                window,
                cx,
            );

            let is_glass = glass.engine != GlassEngine::Solid;
            let main_pal = GlassControlPalette::resolve(dock_dark, is_glass);
            let ink_primary = main_pal.ink_primary;
            let ink_muted = main_pal.ink_muted;
            let hover_pill_bg = main_pal.hover_bg;

            let track_x = main_x + dock_px;
            let track_y = main_y + (MAIN_DOCK_H - TOOL_TRACK_H) * 0.5;
            let tool_track_rect = Rect::new(track_x, track_y, track_outer_w, TOOL_TRACK_H);
            let track_left_abs = track_x + 2.0;
            let active_group_idx = active_tool.group().index();

            struct ToolDragRender {
                hover_idx: usize,
                center_x: f32,
                lens_w: f32,
                lens: Option<Arc<RenderImage>>,
                has_strip: bool,
                hide_rest: bool,
            }
            let tool_drag_render: Option<ToolDragRender> = match &mut self.ui_drag {
                CaptureUiDrag::ToolTrack {
                    hover_idx,
                    center_x,
                    pill_w,
                    lens,
                    ..
                } => {
                    let lens_w = (*pill_w + 12.0).max(46.0);
                    let has_strip = lens.strip.is_some();
                    let hide_rest = is_glass
                        && (lens.strip_capture_pending
                            || has_strip
                            || !cfg!(target_os = "windows"));
                    let lens_img = if is_glass && !lens.strip_capture_pending {
                        let strip_cx = lens.pad_l + 2.0 + *center_x;
                        let strip_cy = lens.pad_t + TOOL_TRACK_H * 0.5;
                        let key = (
                            (strip_cx * 2.0).round() as i32,
                            (lens_w * 2.0).round() as i32,
                            has_strip,
                            dock_dark,
                            glass.clamped(),
                        );
                        if lens.lens_key != Some(key) {
                            let next = synthesize_segmented_lens_droplet(
                                lens.strip.as_ref(),
                                lens.strip_w,
                                lens.strip_h,
                                strip_cx,
                                strip_cy,
                                lens_w,
                                TOOL_LENS_H,
                                dock_dark,
                                None,
                                &glass,
                                false,
                            );
                            replace_render_image(&mut lens.lens_img, next, Some(window), cx);
                            lens.lens_key = Some(key);
                        }
                        lens.lens_img.clone()
                    } else {
                        None
                    };
                    Some(ToolDragRender {
                        hover_idx: *hover_idx,
                        center_x: *center_x,
                        lens_w,
                        lens: lens_img,
                        has_strip,
                        hide_rest,
                    })
                }
                _ => None,
            };

            let dragging_tool = tool_drag_render.is_some();
            let rest_slot_idx = tool_drag_render
                .as_ref()
                .map(|r| r.hover_idx)
                .unwrap_or(active_group_idx);
            let (rest_x, rest_w) = tool_rects
                .get(rest_slot_idx)
                .copied()
                .unwrap_or((0.0, slot_single_w));
            let tool_top_px = (TOOL_TRACK_H - 4.0 - TOOL_LENS_H) * 0.5;

            let mut tool_inner = div()
                .relative()
                .h(px(TOOL_TRACK_H - 4.0))
                .flex()
                .items_center();

            if annot_mode || dragging_tool {
                let hide_rest = tool_drag_render.as_ref().is_some_and(|r| r.hide_rest);
                tool_inner = tool_inner.child(glass_resting_pill(
                    "cap-tool-cap",
                    rest_x,
                    rest_w,
                    TOOL_TRACK_H - 4.0,
                    0.0,
                    dragging_tool,
                    hide_rest,
                    &main_pal,
                ));
            }

            // Fallback behind-icon capsule (macOS/Linux without own-window strip capture)
            if let Some(ref td) = tool_drag_render
                && !td.has_strip
                && let Some(ref lens_arc) = td.lens
            {
                tool_inner = tool_inner.child(glass_drag_capsule_layer(
                    "cap-tool-drag-pop",
                    td.center_x,
                    tool_top_px,
                    td.lens_w,
                    TOOL_LENS_H,
                    lens_arc.clone(),
                ));
            }

            let mut slots_row = div().relative().flex().items_center().gap(px(slot_gap));

            for &group in AnnotationToolGroup::ALL {
                let gidx = group.index();
                let (slot_x, slot_w) = tool_rects[gidx];
                let remembered = group_last_tool[gidx];
                let is_open = open_tool_dropdown == Some(group);
                let is_highlighted = match tool_drag_render.as_ref() {
                    Some(td) => td.hover_idx == gidx,
                    None => annot_mode && active_group_idx == gidx,
                };
                let ic = tool_icon(remembered);
                let label_key = tool_label_key(remembered);
                let slot_ink = if is_highlighted {
                    ink_primary
                } else if dock_dark {
                    rgba(0xF8FAFCC8).into()
                } else {
                    rgba(0x0F172ACC).into()
                };

                let rects_for_main = tool_rects.clone();
                if group.has_dropdown() {
                    let rects_for_caret = tool_rects.clone();
                    slots_row = slots_row.child(
                        div()
                            .id(("cap-slot-drop", gidx))
                            .w(px(slot_w))
                            .h(px(TOOL_TRACK_H - 4.0))
                            .rounded_full()
                            .hover(move |st| {
                                if is_highlighted || dragging_tool {
                                    st
                                } else {
                                    st.bg(hover_pill_bg)
                                }
                            })
                            .flex()
                            .items_center()
                            .on_scroll(cx.listener(move |v, ev, window, cx| {
                                v.handle_tool_wheel(remembered, ev, window, cx);
                            }))
                            .child(
                                div()
                                    .id(("cap-grp-main", gidx))
                                    .w(px(drop_main_w))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .tooltip(move |_w, cx| {
                                        let lbl = t(locale, label_key);
                                        cx.new(|_| CaptureTooltip(lbl)).into()
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            let lens = v.begin_ui_strip_capture(
                                                tool_track_rect,
                                                CAPTURE_STRIP_PAD,
                                                is_glass,
                                                window,
                                                cx,
                                            );
                                            v.ui_drag = CaptureUiDrag::ToolTrack {
                                                track_left: track_left_abs,
                                                rects: rects_for_main.clone(),
                                                start_x: ev.position.x.as_f32(),
                                                initial_idx: gidx,
                                                hover_idx: gidx,
                                                center_x: slot_x + slot_w * 0.5,
                                                pill_w: slot_w,
                                                moved: false,
                                                clicked_caret: false,
                                                lens,
                                            };
                                            cx.notify();
                                        }),
                                    )
                                    .child(icon(ic, 14.5, slot_ink)),
                            )
                            .child(
                                div()
                                    .id(("cap-grp-caret", gidx))
                                    .w(px(drop_caret_w))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            let lens = v.begin_ui_strip_capture(
                                                tool_track_rect,
                                                CAPTURE_STRIP_PAD,
                                                is_glass,
                                                window,
                                                cx,
                                            );
                                            v.ui_drag = CaptureUiDrag::ToolTrack {
                                                track_left: track_left_abs,
                                                rects: rects_for_caret.clone(),
                                                start_x: ev.position.x.as_f32(),
                                                initial_idx: gidx,
                                                hover_idx: gidx,
                                                center_x: slot_x + slot_w * 0.5,
                                                pill_w: slot_w,
                                                moved: false,
                                                clicked_caret: true,
                                                lens,
                                            };
                                            cx.notify();
                                        }),
                                    )
                                    .child(icon(
                                        if is_open {
                                            Icon::ChevronUp
                                        } else {
                                            Icon::ChevronDown
                                        },
                                        9.0,
                                        if is_highlighted || is_open {
                                            slot_ink
                                        } else {
                                            ink_muted
                                        },
                                    )),
                            ),
                    );
                } else {
                    slots_row = slots_row.child(
                        div()
                            .id(("cap-grp-single", gidx))
                            .w(px(slot_w))
                            .h(px(TOOL_TRACK_H - 4.0))
                            .rounded_full()
                            .hover(move |st| {
                                if is_highlighted || dragging_tool {
                                    st
                                } else {
                                    st.bg(hover_pill_bg)
                                }
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .tooltip(move |_w, cx| {
                                let lbl = t(locale, label_key);
                                cx.new(|_| CaptureTooltip(lbl)).into()
                            })
                            .on_scroll(cx.listener(move |v, ev, window, cx| {
                                v.handle_tool_wheel(remembered, ev, window, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let lens = v.begin_ui_strip_capture(
                                        tool_track_rect,
                                        CAPTURE_STRIP_PAD,
                                        is_glass,
                                        window,
                                        cx,
                                    );
                                    v.ui_drag = CaptureUiDrag::ToolTrack {
                                        track_left: track_left_abs,
                                        rects: rects_for_main.clone(),
                                        start_x: ev.position.x.as_f32(),
                                        initial_idx: gidx,
                                        hover_idx: gidx,
                                        center_x: slot_x + slot_w * 0.5,
                                        pill_w: slot_w,
                                        moved: false,
                                        clicked_caret: false,
                                        lens,
                                    };
                                    cx.notify();
                                }),
                            )
                            .child(icon(ic, 14.5, slot_ink)),
                    );
                }
            }
            tool_inner = tool_inner.child(slots_row);

            // Real Settings-grade Snell's-law Liquid Glass water droplet ON TOP of icons
            // (`center_magnify = false`: exact 1.00x crystal center + curved-rim Snell refraction!)
            if let Some(td) = tool_drag_render
                && td.has_strip
                && let Some(lens_arc) = td.lens
            {
                tool_inner = tool_inner.child(glass_snell_droplet_layer(
                    "cap-tool-snell-pop",
                    td.center_x,
                    tool_top_px,
                    td.lens_w,
                    TOOL_LENS_H,
                    lens_arc,
                ));
            }

            // 6a. Build Q-elastic draggable 8-slot Tool Group Track (shared Settings glass_controls!)
            let tool_track = div()
                .id("cap-tool-track")
                .relative()
                .w(px(track_outer_w))
                .h(px(TOOL_TRACK_H))
                .p(px(2.0))
                .rounded_full()
                .bg(main_pal.track_bg)
                .flex()
                .items_center()
                .child(tool_inner);

            // 6b. Action cluster + refined pure-icon circular monochrome Copy button (ZERO divider lines!)
            let action_btn = |id: &'static str, ic: Icon, tint: Hsla, tip: TextKey| {
                div()
                    .id(id)
                    .w(px(act_btn_w))
                    .h(px(act_btn_w))
                    .rounded_full()
                    .hover(move |st| st.bg(hover_pill_bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(move |_w, cx| {
                        let lbl = t(locale, tip);
                        cx.new(|_| CaptureTooltip(lbl)).into()
                    })
                    .child(icon(ic, 14.5, tint))
            };

            let mut action_group = div().flex().items_center().gap(px(act_gap));
            if !self.editor_only {
                action_group = action_group
                    .child(
                        action_btn(
                            "cap-full",
                            Icon::Maximize,
                            ink_primary,
                            TextKey::CaptureActionFullscreen,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            let dp = v.display_physical_bounds;
                            v.session.update(cx, |s, cx| {
                                s.open_tool_dropdown = None;
                                s.selection.toggle_display_or_all(dp);
                                cx.notify();
                            });
                        })),
                    )
                    .child(
                        action_btn(
                            "cap-scroll",
                            Icon::ScrollVertical,
                            ink_primary,
                            TextKey::CaptureActionScroll,
                        )
                        .on_click(cx.listener(|v, _, _, cx| v.trigger_scroll_mode(cx))),
                    );
            }
            let copy_circle_bg: Hsla = if dock_dark {
                rgb(0xF8FAFC).into()
            } else {
                rgb(0x0F172A).into()
            };
            let copy_circle_hover: Hsla = if dock_dark {
                rgb(0xE2E8F0).into()
            } else {
                rgb(0x1E293B).into()
            };
            let copy_icon_ink: Hsla = if dock_dark {
                rgb(0x0F172A).into()
            } else {
                rgb(0xF8FAFC).into()
            };
            let cancel_tint: Hsla = if dock_dark {
                rgb(0xFCA5A5).into()
            } else {
                rgb(0xDC2626).into()
            };
            let ocr_tint: Hsla = if ocr_loading {
                rgb(0x38BDF8).into()
            } else {
                ink_primary
            };

            action_group = action_group
                .child(
                    action_btn(
                        "cap-ocr",
                        Icon::ScanText,
                        ocr_tint,
                        TextKey::CaptureActionOcr,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.trigger_ocr(false, cx))),
                )
                .child(
                    action_btn(
                        "cap-translate",
                        Icon::Languages,
                        ink_primary,
                        TextKey::CaptureActionTranslate,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.trigger_ocr(true, cx))),
                )
                .child(
                    action_btn("cap-pin", Icon::Pin, ink_primary, TextKey::CaptureActionPin)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let exported = v.session.read(cx).build_exported_image();
                            if let Some(exported) = exported {
                                let anchor = Some(Rect::new(
                                    v.display_logical_bounds.origin.x + sel_l,
                                    v.display_logical_bounds.origin.y + sel_t,
                                    (sel_r - sel_l).max(64.0),
                                    (sel_b - sel_t).max(48.0),
                                ));
                                let src = src_entry_ref.clone();
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| {
                                    c.pin_image(exported, anchor, src, cx);
                                    c.close_all_overlays(cx);
                                });
                            }
                        })),
                )
                .child(
                    action_btn(
                        "cap-save",
                        Icon::Save,
                        ink_primary,
                        TextKey::CaptureActionSave,
                    )
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(exported) = v.session.read(cx).build_exported_image() {
                            let coord = v.coordinator.clone();
                            coord.update(cx, |c, cx| c.handle_save_image(exported, true, cx));
                        }
                    })),
                )
                .child(
                    action_btn(
                        "cap-cancel",
                        Icon::Close,
                        cancel_tint,
                        TextKey::CaptureActionCancel,
                    )
                    .on_click(cx.listener(|v, _, _, cx| {
                        let coord = v.coordinator.clone();
                        coord.update(cx, |c, cx| c.close_all_overlays(cx));
                    })),
                )
                .child(
                    div()
                        .id("cap-copy")
                        .ml(px(copy_ml))
                        .w(px(copy_w))
                        .h(px(copy_w))
                        .rounded_full()
                        .bg(copy_circle_bg)
                        .hover(move |st| st.bg(copy_circle_hover))
                        .shadow(main_pal.control_shadow.clone())
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(move |_w, cx| {
                            let lbl = t(locale, TextKey::CaptureActionCopy);
                            cx.new(|_| CaptureTooltip(lbl)).into()
                        })
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(exported) = v.session.read(cx).build_exported_image() {
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                            }
                        }))
                        .child(icon(Icon::Copy, 15.0, copy_icon_ink)),
                );

            let mut main_dock = div()
                .id("cap-main-dock")
                .absolute()
                .left(px(main_x))
                .top(px(main_y))
                .w(px(main_w))
                .h(px(MAIN_DOCK_H))
                .rounded_full()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation());

            if let Some(glass_img) = main_glass {
                main_dock = main_dock.child(
                    div()
                        .absolute()
                        .left(px(-DOCK_GLASS_PAD))
                        .top(px(-DOCK_GLASS_PAD))
                        .w(px(main_w + DOCK_GLASS_PAD * 2.0))
                        .h(px(MAIN_DOCK_H + DOCK_GLASS_PAD * 2.0))
                        .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
                );
            } else {
                let st = if dock_dark {
                    ThemeTokens::dark()
                } else {
                    ThemeTokens::light()
                };
                main_dock = main_dock
                    .bg(st.solid_card_bg)
                    .border_1()
                    .border_color(st.border)
                    .shadow(st.popover_shadow());
            }

            main_dock = main_dock.child(
                div()
                    .relative()
                    .size_full()
                    .px(px(dock_px))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(cluster_gap))
                    .child(tool_track)
                    .child(action_group),
            );
            root = root.child(main_dock);

            // 6c. Secondary Floating Property Liquid Glass Island (8px air gap, ZERO dividers,
            //     shared Settings glass_controls, exact unclipped localized width math!)
            if annot_mode {
                let seg_spec: Option<(&'static str, Vec<&'static str>, usize)> = match active_tool {
                    AnnotationTool::Rect | AnnotationTool::Ellipse => Some((
                        "shape-fill",
                        vec![
                            t(locale, TextKey::CaptureStyleHollow),
                            t(locale, TextKey::CaptureStyleFilled),
                        ],
                        usize::from(shape_filled),
                    )),
                    AnnotationTool::Spotlight => Some((
                        "spot-shape",
                        vec![
                            t(locale, TextKey::CaptureToolRect),
                            t(locale, TextKey::CaptureToolEllipse),
                        ],
                        usize::from(spotlight_ellipse),
                    )),
                    AnnotationTool::Mosaic => Some((
                        "mosaic-mode",
                        vec![
                            t(locale, TextKey::CaptureMosaicRect),
                            t(locale, TextKey::CaptureMosaicBrush),
                        ],
                        usize::from(mosaic_brush_mode),
                    )),
                    AnnotationTool::Magnifier => Some((
                        "mag-zoom",
                        vec!["2×", "3×", "4×"],
                        if magnifier_zoom >= 3.5 {
                            2
                        } else if magnifier_zoom >= 2.5 {
                            1
                        } else {
                            0
                        },
                    )),
                    _ => None,
                };
                let has_colors = active_tool.uses_color()
                    || (active_tool == AnnotationTool::Select && has_selected_ann);
                let slider_tool = if pending_text_pos.is_some() {
                    Some(AnnotationTool::Text)
                } else if active_tool.uses_stroke() && active_tool != AnnotationTool::Magnifier {
                    Some(active_tool)
                } else {
                    None
                };

                // Exact localized width for each control group so ZERO button/label clips.
                let base_seg_slot_w = seg_spec
                    .as_ref()
                    .map(|(_, labels, _)| {
                        let max_lbl_px = labels
                            .iter()
                            .map(|lbl| {
                                lbl.chars()
                                    .map(|c| if c.is_ascii() { 6.6 } else { 11.5 })
                                    .sum::<f32>()
                            })
                            .fold(0.0f32, f32::max);
                        (max_lbl_px + 18.0).clamp(36.0, 74.0).ceil()
                    })
                    .unwrap_or(0.0);
                let seg_count = seg_spec.as_ref().map(|(_, l, _)| l.len()).unwrap_or(0);
                let mut seg_slot_w = base_seg_slot_w;
                let mut sw_sz = 16.0f32;
                let mut sw_gap = 5.0f32;
                let mut slider_w = SIZE_SLIDER_W;
                let val_pill_w = 42.0f32;
                let mut prop_px = 10.0f32;
                let mut prop_gap = 10.0f32;
                let edit_ops_w = 88.0f32; // 3 * 28px + 2 * 2px

                let calc_prop_w =
                    |s_slot: f32, sw_s: f32, sw_g: f32, sl_w: f32, p_px: f32, p_gap: f32| -> f32 {
                        let mut left_w = 0.0f32;
                        let mut left_groups = 0usize;
                        if seg_count > 0 {
                            left_w += s_slot * seg_count as f32 + 4.0;
                            left_groups += 1;
                        }
                        if has_colors {
                            let n = DEFAULT_PALETTE.len() as f32;
                            left_w += n * sw_s + (n - 1.0) * sw_g;
                            left_groups += 1;
                        }
                        if slider_tool.is_some() {
                            left_w += sl_w + 6.0 + val_pill_w;
                            left_groups += 1;
                        }
                        if left_groups > 1 {
                            left_w += (left_groups - 1) as f32 * p_gap;
                        }
                        let between_gap = if left_groups > 0 { p_gap } else { 0.0 };
                        p_px * 2.0 + left_w + between_gap + edit_ops_w + 6.0
                    };

                let mut needed_prop_w =
                    calc_prop_w(seg_slot_w, sw_sz, sw_gap, slider_w, prop_px, prop_gap);
                if needed_prop_w > max_avail_w {
                    slider_w = 74.0;
                    sw_sz = 14.0;
                    sw_gap = 3.0;
                    prop_px = 7.0;
                    prop_gap = 6.0;
                    if seg_count > 0 {
                        seg_slot_w = (seg_slot_w - 6.0).max(34.0);
                    }
                    needed_prop_w =
                        calc_prop_w(seg_slot_w, sw_sz, sw_gap, slider_w, prop_px, prop_gap);
                }

                let seg_track_w = if seg_count > 0 {
                    seg_slot_w * seg_count as f32 + 4.0
                } else {
                    0.0
                };
                let swatches_w = if has_colors {
                    let n = DEFAULT_PALETTE.len() as f32;
                    n * sw_sz + (n - 1.0) * sw_gap
                } else {
                    0.0
                };

                let prop_w = needed_prop_w.clamp(140.0, max_avail_w);
                let prop_x = (main_x + (main_w - prop_w) * 0.5).clamp(
                    outer_margin,
                    (win_w - prop_w - outer_margin).max(outer_margin),
                );
                let prop_y = if prop_above {
                    (main_y - PROP_DOCK_H - 8.0).max(8.0)
                } else {
                    (main_y + MAIN_DOCK_H + 8.0).min((win_h - PROP_DOCK_H - 8.0).max(8.0))
                };

                let (prop_glass, prop_dark) = Self::resolve_cached_dock_glass(
                    &mut self.prop_dock_glass,
                    dock_src_buf,
                    dock_src_rect,
                    dock_sx,
                    dock_sy,
                    prop_x,
                    prop_y,
                    prop_w,
                    PROP_DOCK_H,
                    PROP_DOCK_H * 0.5,
                    theme_mode,
                    os_dark,
                    glass,
                    refresh_count,
                    window,
                    cx,
                );

                let prop_pal = GlassControlPalette::resolve(prop_dark, is_glass);
                let p_ink = prop_pal.ink_primary;
                let p_muted = prop_pal.ink_muted;
                let p_hover = prop_pal.hover_bg;
                let p_disabled = prop_pal.ink_disabled;

                struct SegDragRender {
                    hover_idx: usize,
                    center_x: f32,
                    lens_w: f32,
                    lens: Option<Arc<RenderImage>>,
                    has_strip: bool,
                    hide_rest: bool,
                }
                let seg_drag_render: Option<SegDragRender> = match (&mut self.ui_drag, &seg_spec) {
                    (
                        CaptureUiDrag::Segment {
                            control_id,
                            hover_idx,
                            center_x,
                            pill_w,
                            lens,
                            ..
                        },
                        Some((spec_id, _, _)),
                    ) if control_id == spec_id => {
                        let lens_w = (*pill_w + 10.0).max(46.0);
                        let has_strip = lens.strip.is_some();
                        let hide_rest = is_glass
                            && (lens.strip_capture_pending
                                || has_strip
                                || !cfg!(target_os = "windows"));
                        let lens_img = if is_glass && !lens.strip_capture_pending {
                            let strip_cx = lens.pad_l + 2.0 + *center_x;
                            let strip_cy = lens.pad_t + 14.0;
                            let key = (
                                (strip_cx * 2.0).round() as i32,
                                (lens_w * 2.0).round() as i32,
                                has_strip,
                                prop_dark,
                                glass.clamped(),
                            );
                            if lens.lens_key != Some(key) {
                                let next = synthesize_segmented_lens_droplet(
                                    lens.strip.as_ref(),
                                    lens.strip_w,
                                    lens.strip_h,
                                    strip_cx,
                                    strip_cy,
                                    lens_w,
                                    SEG_LENS_H,
                                    prop_dark,
                                    None,
                                    &glass,
                                    false,
                                );
                                replace_render_image(&mut lens.lens_img, next, Some(window), cx);
                                lens.lens_key = Some(key);
                            }
                            lens.lens_img.clone()
                        } else {
                            None
                        };
                        Some(SegDragRender {
                            hover_idx: *hover_idx,
                            center_x: *center_x,
                            lens_w,
                            lens: lens_img,
                            has_strip,
                            hide_rest,
                        })
                    }
                    _ => None,
                };

                let mut prop_left = div().flex().items_center().gap(px(prop_gap));
                let mut cursor_x_in_prop = prop_x + prop_px;

                if let Some((seg_id, labels, active_seg_idx)) = seg_spec {
                    let count = labels.len();
                    let rects: Vec<(f32, f32)> = (0..count)
                        .map(|i| (i as f32 * seg_slot_w, seg_slot_w))
                        .collect();
                    let seg_track_rect = Rect::new(
                        cursor_x_in_prop,
                        prop_y + (PROP_DOCK_H - 28.0) * 0.5,
                        seg_track_w,
                        28.0,
                    );
                    let seg_track_left = cursor_x_in_prop + 2.0;
                    cursor_x_in_prop += seg_track_w + prop_gap;

                    let display_idx = seg_drag_render
                        .as_ref()
                        .map(|r| r.hover_idx)
                        .unwrap_or(active_seg_idx);
                    let (rx, rw) = rects[display_idx.min(count - 1)];
                    let dragging_seg = seg_drag_render.is_some();
                    let hide_seg_rest = seg_drag_render.as_ref().is_some_and(|r| r.hide_rest);
                    let seg_top_px = (24.0 - SEG_LENS_H) * 0.5;

                    let mut seg_inner = div().relative().h(px(24.0)).flex().items_center().child(
                        glass_resting_pill(
                            &format!("cap-seg-{seg_id}"),
                            rx,
                            rw,
                            24.0,
                            0.0,
                            dragging_seg,
                            hide_seg_rest,
                            &prop_pal,
                        ),
                    );

                    // Fallback behind-text capsule (macOS/Linux without own-window strip capture)
                    if let Some(ref sd) = seg_drag_render
                        && !sd.has_strip
                        && let Some(ref lens_arc) = sd.lens
                    {
                        seg_inner = seg_inner.child(glass_drag_capsule_layer(
                            format!("cap-seg-drag-{seg_id}"),
                            sd.center_x,
                            seg_top_px,
                            sd.lens_w,
                            SEG_LENS_H,
                            lens_arc.clone(),
                        ));
                    }

                    let mut seg_items = div().relative().flex().items_center();
                    for (idx, lbl) in labels.into_iter().enumerate() {
                        let is_act = idx == display_idx;
                        let rects_c = rects.clone();
                        seg_items = seg_items.child(
                            div()
                                .id(("cap-seg-opt", idx + (seg_id.len() * 16)))
                                .w(px(seg_slot_w))
                                .h(px(24.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.0))
                                .font_weight(if is_act {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .text_color(if is_act { p_ink } else { p_muted })
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        let (ix, iw) = rects_c[idx];
                                        let lens = v.begin_ui_strip_capture(
                                            seg_track_rect,
                                            CAPTURE_STRIP_PAD,
                                            is_glass,
                                            window,
                                            cx,
                                        );
                                        v.ui_drag = CaptureUiDrag::Segment {
                                            control_id: seg_id,
                                            track_left: seg_track_left,
                                            rects: rects_c.clone(),
                                            start_x: ev.position.x.as_f32(),
                                            initial_idx: idx,
                                            hover_idx: idx,
                                            center_x: ix + iw * 0.5,
                                            pill_w: iw,
                                            moved: false,
                                            lens,
                                        };
                                        cx.notify();
                                    }),
                                )
                                .child(lbl),
                        );
                    }
                    seg_inner = seg_inner.child(seg_items);

                    // Real Settings-grade Snell's-law Liquid Glass water droplet ON TOP of labels
                    // (`center_magnify = false`: exact 1.00x crystal center + curved-rim Snell refraction!)
                    if let Some(sd) = seg_drag_render
                        && sd.has_strip
                        && let Some(lens_arc) = sd.lens
                    {
                        seg_inner = seg_inner.child(glass_snell_droplet_layer(
                            format!("cap-seg-snell-{seg_id}"),
                            sd.center_x,
                            seg_top_px,
                            sd.lens_w,
                            SEG_LENS_H,
                            lens_arc,
                        ));
                    }

                    let mut seg_track = div()
                        .id(SharedString::from(format!("cap-seg-track-{seg_id}")))
                        .relative()
                        .w(px(seg_track_w))
                        .h(px(28.0))
                        .p(px(2.0))
                        .rounded_full()
                        .bg(prop_pal.track_bg)
                        .flex()
                        .items_center()
                        .child(seg_inner);
                    if active_tool == AnnotationTool::Magnifier {
                        seg_track = seg_track.on_scroll(cx.listener(|v, ev, window, cx| {
                            v.handle_tool_wheel(AnnotationTool::Magnifier, ev, window, cx);
                        }));
                    }
                    prop_left = prop_left.child(seg_track);
                }

                if has_colors {
                    cursor_x_in_prop += swatches_w + prop_gap;
                    let mut swatches = div().flex().items_center().gap(px(sw_gap));
                    for &col in &DEFAULT_PALETTE {
                        let is_sel = col == active_color;
                        swatches = swatches.child(
                            div()
                                .id(("cap-color", col.to_u32_rgb() as usize))
                                .w(px(sw_sz))
                                .h(px(sw_sz))
                                .rounded_full()
                                .bg(rgb(col.to_u32_rgb()))
                                .border_2()
                                .border_color(if is_sel {
                                    if prop_dark {
                                        rgb(0xFFFFFF)
                                    } else {
                                        rgb(0x0F172A)
                                    }
                                } else if prop_dark {
                                    rgba(0xFFFFFF38)
                                } else {
                                    rgba(0x0F172A24)
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |v, _, window, cx| {
                                    let typing = v.session.update(cx, |s, cx| {
                                        s.active_color = col;
                                        if s.active_tool == AnnotationTool::Select
                                            && s.pending_text_pos.is_none()
                                        {
                                            s.annotations.set_selected_color(col);
                                        }
                                        cx.notify();
                                        s.pending_text_pos.is_some()
                                    });
                                    v.coordinator.update(cx, |c, _| c.last_color = col);
                                    if typing {
                                        v.sync_inline_text_style(window, cx);
                                        v.text_input.update(cx, |ti, cx| {
                                            ti.focus_handle(cx).focus(window, cx);
                                        });
                                    }
                                })),
                        );
                    }
                    prop_left = prop_left.child(swatches);
                }

                if let Some(st_tool) = slider_tool {
                    let (min_v, max_v) = st_tool.size_range();
                    let step_v = st_tool.size_step();
                    let cur_v = match st_tool {
                        AnnotationTool::Text => active_font_size,
                        AnnotationTool::Magnifier => magnifier_zoom,
                        _ => active_stroke,
                    };
                    let slider_left_abs = cursor_x_in_prop;
                    let slider_track_rect = Rect::new(
                        slider_left_abs,
                        prop_y + (PROP_DOCK_H - 24.0) * 0.5,
                        slider_w,
                        24.0,
                    );
                    let rest_ratio = ((cur_v - min_v) / (max_v - min_v).max(1.0)).clamp(0.0, 1.0);
                    let (dragging_slider, ratio, hide_rest_knob, slider_droplet) =
                        match &mut self.ui_drag {
                            CaptureUiDrag::SizeSlider {
                                tool,
                                current_ratio,
                                lens,
                                ..
                            } if *tool == st_tool => {
                                let pending = is_glass && lens.strip_capture_pending;
                                let droplet = if is_glass && !lens.strip_capture_pending {
                                    let has_strip = lens.strip.is_some();
                                    let key = (
                                        (*current_ratio * 200.0).round() as i32,
                                        (slider_w * 2.0).round() as i32,
                                        has_strip,
                                        prop_dark,
                                        glass.clamped(),
                                    );
                                    if lens.lens_key != Some(key) {
                                        let strip_arg = lens.strip.as_ref().map(|s| {
                                            (s, lens.strip_w, lens.strip_h, lens.pad_l, lens.pad_t)
                                        });
                                        let next = synthesize_slider_lens_droplet(
                                            slider_w,
                                            24.0,
                                            *current_ratio,
                                            SLIDER_LENS_W,
                                            SLIDER_LENS_H,
                                            prop_dark,
                                            &glass,
                                            strip_arg,
                                            false,
                                        );
                                        replace_render_image(
                                            &mut lens.lens_img,
                                            next,
                                            Some(window),
                                            cx,
                                        );
                                        lens.lens_key = Some(key);
                                    }
                                    lens.lens_img.clone()
                                } else {
                                    None
                                };
                                (true, *current_ratio, pending, droplet)
                            }
                            _ => (false, rest_ratio, false, None),
                        };

                    let slider_group = div()
                        .id("cap-size-slider-wrap")
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .on_scroll(cx.listener(move |v, ev, window, cx| {
                            v.handle_tool_wheel(st_tool, ev, window, cx);
                        }))
                        .child(
                            div()
                                .id("cap-size-slider")
                                .w(px(slider_w))
                                .h(px(24.0))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        let r = ((ev.position.x.as_f32() - slider_left_abs)
                                            / slider_w.max(1.0))
                                        .clamp(0.0, 1.0);
                                        let raw = min_v + r * (max_v - min_v);
                                        let snapped = (min_v
                                            + ((raw - min_v) / step_v).round() * step_v)
                                            .clamp(min_v, max_v);
                                        let lens = v.begin_ui_strip_capture(
                                            slider_track_rect,
                                            SLIDER_STRIP_PAD,
                                            is_glass,
                                            window,
                                            cx,
                                        );
                                        v.ui_drag = CaptureUiDrag::SizeSlider {
                                            tool: st_tool,
                                            track_left: slider_left_abs,
                                            track_width: slider_w,
                                            min_val: min_v,
                                            max_val: max_v,
                                            step: step_v,
                                            current_ratio: r,
                                            lens,
                                        };
                                        let sync_text = v.session.update(cx, |s, cx| {
                                            s.set_tool_size(st_tool, snapped);
                                            cx.notify();
                                            st_tool == AnnotationTool::Text
                                                && s.pending_text_pos.is_some()
                                        });
                                        if !matches!(
                                            st_tool,
                                            AnnotationTool::Text | AnnotationTool::Magnifier
                                        ) {
                                            v.coordinator
                                                .update(cx, |c, _| c.last_stroke_width = snapped);
                                        }
                                        if sync_text {
                                            v.sync_inline_text_style(window, cx);
                                        }
                                        cx.notify();
                                    }),
                                )
                                .child(glass_slider_visual(
                                    "cap-size-sl",
                                    slider_w,
                                    24.0,
                                    SLIDER_BAR_H,
                                    SLIDER_KNOB_W,
                                    SLIDER_KNOB_H,
                                    SLIDER_LENS_W,
                                    SLIDER_LENS_H,
                                    ratio,
                                    dragging_slider,
                                    hide_rest_knob,
                                    slider_droplet,
                                    &prop_pal,
                                )),
                        )
                        .child(
                            div()
                                .w(px(val_pill_w))
                                .h(px(22.0))
                                .rounded_full()
                                .bg(prop_pal.track_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p_ink)
                                .child(st_tool.format_size(cur_v)),
                        );
                    prop_left = prop_left.child(slider_group);
                }

                let p_action_btn = |id: &'static str, ic: Icon, tint: Hsla, tip: TextKey| {
                    div()
                        .id(id)
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded_full()
                        .hover(move |st| st.bg(p_hover))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(move |_w, cx| {
                            let lbl = t(locale, tip);
                            cx.new(|_| CaptureTooltip(lbl)).into()
                        })
                        .child(icon(ic, 14.0, tint))
                };
                let del_tint: Hsla = if has_selected_ann {
                    if prop_dark {
                        rgb(0xFCA5A5).into()
                    } else {
                        rgb(0xDC2626).into()
                    }
                } else {
                    p_disabled
                };
                let edit_ops = div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        p_action_btn(
                            "cap-undo",
                            Icon::Undo,
                            if can_undo { p_ink } else { p_disabled },
                            TextKey::CaptureActionUndo,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.session.update(cx, |s, cx| {
                                s.annotations.undo();
                                cx.notify();
                            });
                        })),
                    )
                    .child(
                        p_action_btn(
                            "cap-redo",
                            Icon::Redo,
                            if can_redo { p_ink } else { p_disabled },
                            TextKey::CaptureActionRedo,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.session.update(cx, |s, cx| {
                                s.annotations.redo();
                                cx.notify();
                            });
                        })),
                    )
                    .child(
                        p_action_btn(
                            "cap-del",
                            Icon::Trash,
                            del_tint,
                            TextKey::CaptureActionDelete,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.session.update(cx, |s, cx| {
                                s.annotations.delete_selected();
                                cx.notify();
                            });
                        })),
                    );

                let mut prop_dock = div()
                    .id("cap-prop-dock")
                    .absolute()
                    .left(px(prop_x))
                    .top(px(prop_y))
                    .w(px(prop_w))
                    .h(px(PROP_DOCK_H))
                    .rounded_full()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation());

                if let Some(glass_img) = prop_glass {
                    prop_dock = prop_dock.child(
                        div()
                            .absolute()
                            .left(px(-DOCK_GLASS_PAD))
                            .top(px(-DOCK_GLASS_PAD))
                            .w(px(prop_w + DOCK_GLASS_PAD * 2.0))
                            .h(px(PROP_DOCK_H + DOCK_GLASS_PAD * 2.0))
                            .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
                    );
                } else {
                    let st = if prop_dark {
                        ThemeTokens::dark()
                    } else {
                        ThemeTokens::light()
                    };
                    prop_dock = prop_dock
                        .bg(st.solid_card_bg)
                        .border_1()
                        .border_color(st.border)
                        .shadow(st.popover_shadow());
                }

                prop_dock = prop_dock.child(
                    div()
                        .relative()
                        .size_full()
                        .px(px(prop_px))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(prop_gap))
                        .child(prop_left)
                        .child(edit_ops),
                );
                root = root.child(prop_dock);
            }

            // 6d. Floating Liquid Glass Dropdown anchored directly to the open tool group slot
            //     (supports hover-over-item mouse wheel resizing + displays live remembered size!)
            if let Some(open_group) = open_tool_dropdown
                && open_group.has_dropdown()
            {
                let sub_tools = open_group.tools();
                let menu_w = 178.0f32;
                let menu_h = (sub_tools.len() as f32) * 34.0 + 10.0;
                let slot_offset = tool_rects[open_group.index()].0;
                let menu_x = (track_left_abs + slot_offset).clamp(
                    outer_margin,
                    (win_w - menu_w - outer_margin).max(outer_margin),
                );
                let anchor_bottom = if !prop_above && annot_mode {
                    main_y + MAIN_DOCK_H + 8.0 + PROP_DOCK_H + 6.0
                } else {
                    main_y + MAIN_DOCK_H + 6.0
                };
                let anchor_top = if prop_above && annot_mode {
                    main_y - PROP_DOCK_H - 8.0 - menu_h - 6.0
                } else {
                    main_y - menu_h - 6.0
                };
                let menu_y = if !prop_above && anchor_bottom + menu_h <= win_h - 6.0 {
                    anchor_bottom
                } else if anchor_top >= 6.0 {
                    anchor_top
                } else {
                    (main_y + MAIN_DOCK_H + 6.0).min((win_h - menu_h - 6.0).max(6.0))
                };

                let (dd_glass, dd_dark) = Self::resolve_cached_dock_glass(
                    &mut self.dropdown_glass,
                    dock_src_buf,
                    dock_src_rect,
                    dock_sx,
                    dock_sy,
                    menu_x,
                    menu_y,
                    menu_w,
                    menu_h,
                    14.0,
                    theme_mode,
                    os_dark,
                    glass,
                    refresh_count,
                    window,
                    cx,
                );
                let dd_pal = GlassControlPalette::resolve(dd_dark, is_glass);
                let dd_ink = dd_pal.ink_primary;
                let dd_muted = dd_pal.ink_muted;
                let dd_sel_bg = dd_pal.active_btn_bg;
                let dd_hover_bg = dd_pal.hover_bg;

                let mut dropdown = div()
                    .id("cap-tool-dropdown")
                    .absolute()
                    .left(px(menu_x))
                    .top(px(menu_y))
                    .w(px(menu_w))
                    .h(px(menu_h))
                    .rounded(px(14.0))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation());

                if let Some(glass_img) = dd_glass {
                    dropdown = dropdown.child(
                        div()
                            .absolute()
                            .left(px(-DOCK_GLASS_PAD))
                            .top(px(-DOCK_GLASS_PAD))
                            .w(px(menu_w + DOCK_GLASS_PAD * 2.0))
                            .h(px(menu_h + DOCK_GLASS_PAD * 2.0))
                            .child(img(glass_img).size_full().object_fit(ObjectFit::Fill)),
                    );
                } else {
                    let st = if dd_dark {
                        ThemeTokens::dark()
                    } else {
                        ThemeTokens::light()
                    };
                    dropdown = dropdown
                        .bg(st.solid_card_bg)
                        .border_1()
                        .border_color(st.border)
                        .shadow(st.popover_shadow());
                }

                let mut dd_list = div()
                    .relative()
                    .size_full()
                    .p(px(5.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0));

                for &sub_tool in sub_tools {
                    let is_selected = annot_mode && active_tool == sub_tool;
                    let sub_ic = tool_icon(sub_tool);
                    let sub_lbl = t(locale, tool_label_key(sub_tool));
                    let size_txt = sub_tool
                        .uses_stroke()
                        .then(|| sub_tool.format_size(tool_sizes.get(sub_tool)));
                    dd_list = dd_list.child(
                        div()
                            .id(("cap-dd-item", sub_tool as u8 as usize))
                            .h(px(32.0))
                            .px(px(9.0))
                            .rounded(px(9.0))
                            .bg(if is_selected {
                                dd_sel_bg
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(move |st| {
                                st.bg(if is_selected { dd_sel_bg } else { dd_hover_bg })
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_scroll(cx.listener(move |v, ev, window, cx| {
                                v.handle_tool_wheel(sub_tool, ev, window, cx);
                            }))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.select_tool(sub_tool, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icon(sub_ic, 14.0, dd_ink))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(if is_selected {
                                                gpui::FontWeight::SEMIBOLD
                                            } else {
                                                gpui::FontWeight::NORMAL
                                            })
                                            .text_color(dd_ink)
                                            .child(sub_lbl),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .when_some(size_txt, |el, stxt| {
                                        el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(dd_muted)
                                                .child(stxt),
                                        )
                                    })
                                    .when(is_selected, |el| {
                                        el.child(icon(Icon::Check, 12.5, dd_ink))
                                    }),
                            ),
                    );
                }

                let dropdown = dropdown.child(dd_list).with_spring(
                    SharedString::from(format!("cap-dd-open-{}", open_group.index())),
                    SpringAnimation::new(SPRING_POPOVER_ENTER).to(1.0).from(0.0),
                    move |el, p| {
                        let dy = (1.0 - p) * if prop_above { 6.0 } else { -6.0 };
                        el.top(px(menu_y + dy)).opacity((p * 1.6).clamp(0.0, 1.0))
                    },
                );
                root = root.child(dropdown);
            }
        }

        // 6e. Cursor-adjacent Wheel HUD Pill (instant feedback for canvas, dock, dropdown, & side-pill wheel!)
        if let Some(toast) = wheel_hud
            && active_display_idx == disp_idx
        {
            let cur_x = phys_to_ui_x(cursor_phys.0 as f32).clamp(0.0, win_w);
            let cur_y = phys_to_ui_y(cursor_phys.1 as f32).clamp(0.0, win_h);
            let hud_x = if cur_x + 136.0 > win_w {
                (cur_x - 130.0).max(8.0)
            } else {
                (cur_x + 16.0).min((win_w - 120.0).max(8.0))
            };
            let hud_y = if cur_y >= 40.0 {
                cur_y - 34.0
            } else {
                (cur_y + 18.0).min((win_h - 32.0).max(8.0))
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(hud_x))
                    .top(px(hud_y))
                    .px(px(10.0))
                    .py(px(4.5))
                    .rounded_full()
                    .bg(rgba(0x0F172AE8))
                    .border_1()
                    .border_color(rgba(0xFFFFFF24))
                    .shadow(ThemeTokens::dark().popover_shadow())
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when_some(toast.swatch, |el, sw| {
                        el.child(
                            div()
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded_full()
                                .bg(rgb(sw.to_u32_rgb())),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgba(0xE2E8F0CC))
                            .child(toast.label),
                    )
                    .when(!toast.value.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(0xF8FAFC))
                                .child(toast.value),
                        )
                    }),
            );
        }

        // 7. Inline OCR & Translation result panel when invoked during screenshot
        if let Some(ocr) = ocr_result_clone {
            let full_text = ocr.full_text.clone();
            let text_for_copy = full_text.clone();
            let text_for_trans = full_text.clone();
            let text_for_retry = full_text.clone();
            let text_for_consent = full_text.clone();
            let coord_copy = self.coordinator.clone();
            let coord_consent = self.coordinator.clone();
            let coord_settings = self.coordinator.clone();
            let view_retry = cx.entity().downgrade();
            let view_consent = cx.entity().downgrade();
            let dark_surface = theme.is_dark;

            let mut panel = div()
                .absolute()
                .right(px(18.0))
                .bottom(px(18.0))
                .w(px(380.0))
                .max_h(px(420.0))
                .rounded(px(10.0))
                .bg(theme.solid_card_bg)
                .border_1()
                .border_color(theme.border)
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .child(t(locale, TextKey::CaptureActionOcr)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("ocr-copy-all")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(theme.accent)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_on_accent)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            let txt = text_for_copy.clone();
                                            v.coordinator.update(cx, |c, cx| {
                                                c.copy_raw_text(txt, TextKey::ToastOcrCopied, cx);
                                            });
                                        }))
                                        .child(t(locale, TextKey::CaptureActionCopy)),
                                )
                                .child(
                                    div()
                                        .id("ocr-trans")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(theme.chip_bg)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            v.start_inline_translation(text_for_trans.clone(), cx);
                                        }))
                                        .child(t(locale, TextKey::CaptureActionTranslate)),
                                )
                                .child(
                                    div()
                                        .id("ocr-dismiss")
                                        .w(px(22.0))
                                        .h(px(22.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.session.update(cx, |s, cx| {
                                                s.ocr_result = None;
                                                s.translation_state = InlineTranslationState::Idle;
                                                cx.notify();
                                            });
                                        }))
                                        .child(icon(Icon::Close, 12.0, theme.text_secondary)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("ocr-body-scroll")
                        .max_h(px(170.0))
                        .overflow_y_scroll()
                        .text_size(px(12.5))
                        .text_color(theme.text_primary)
                        .child(full_text),
                );

            if let Some(card) = render_inline_translation_card(
                &translation_state,
                locale,
                dark_surface,
                "ov-tr",
                InlineTranslationActions {
                    on_copy: Box::new(move |txt, cx| {
                        coord_copy.update(cx, |c, cx| {
                            c.copy_raw_text(txt, TextKey::ToastTranslationCopied, cx);
                        });
                    }),
                    on_retry: Box::new(move |cx| {
                        let txt = text_for_retry.clone();
                        let _ = view_retry.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_accept_consent: Box::new(move |cx| {
                        coord_consent.update(cx, |c, cx| c.accept_translation_consent(cx));
                        let txt = text_for_consent.clone();
                        let _ =
                            view_consent.update(cx, |v, cx| v.start_inline_translation(txt, cx));
                    }),
                    on_open_settings: Box::new(move |cx| {
                        coord_settings.update(cx, |c, cx| c.open_settings_from_capture(true, cx));
                    }),
                },
            ) {
                panel = panel.child(card);
            }
            root = root.child(panel);
        }

        root
    }
}
