use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use snipark_capture::{
    AnnotationDocument, AnnotationHandle, AnnotationId, AnnotationItem, AnnotationKind,
    AnnotationTool, AnnotationToolGroup, CaptureExportStyle, DisplaySnapshot, MosaicMode,
    PixelBuffer, PixelRect, RgbaColor, SelectionState, SmartMosaicBox, ToolSizeMemory,
    WindowSnapRect, apply_export_style, composite_virtual_pixel_rect,
    extract_virtual_magnifier_patch, flatten_annotations, hit_test_window_stack,
    padded_mosaic_rect_virtual,
};
use snipark_domain::{CaptureSettings, EntryId, GlassSettings, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t};

use crate::capture::shared_annotation::{
    DraftAnnotationParams, blur_radius_for_stroke, build_draft_annotation_item,
    mosaic_block_size_for_stroke,
};
use crate::shared::glass_controls::StripLensSession;

/// Transparent outer elevation shadow margin around the standalone Liquid Glass editor window.
pub const EDITOR_GLASS_PAD: f32 = 14.0;

pub(super) const HANDLE_HIT_RADIUS_LOGICAL: f32 = 10.0;
pub(super) const HANDLE_VISUAL_SIZE: f32 = 8.0;
pub(super) const DOCK_GLASS_PAD: f32 = 16.0;
pub(super) const CAPTURE_STRIP_PAD: f32 = 10.0;
pub(super) const SLIDER_STRIP_PAD: f32 = 8.0;
pub(super) const TOOL_TRACK_H: f32 = 34.0;
pub(super) const TOOL_LENS_H: f32 = 36.0;
pub(super) const SEG_LENS_H: f32 = 32.0;
pub(super) const SLIDER_BAR_H: f32 = 6.0;
pub(super) const SLIDER_KNOB_W: f32 = 22.0;
pub(super) const SLIDER_KNOB_H: f32 = 14.0;
pub(super) const SLIDER_LENS_W: f32 = 36.0;
pub(super) const SLIDER_LENS_H: f32 = 24.0;
pub(super) const TOOL_SLOT_SINGLE_W: f32 = 32.0;
pub(super) const TOOL_SLOT_DROP_W: f32 = 42.0;
pub(super) const TOOL_SLOT_GAP: f32 = 2.0;
pub(super) const MAIN_DOCK_H: f32 = 44.0;
pub(super) const PROP_DOCK_H: f32 = 40.0;
pub(super) const SIDE_PILL_W: f32 = 40.0;
pub(super) const SIDE_PILL_H: f32 = 148.0;
pub(super) const SIZE_SLIDER_W: f32 = 104.0;

#[derive(Debug, Clone)]
pub(super) enum OverlayDrag {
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

pub(super) enum CaptureUiDrag {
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
        lens: StripLensSession,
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
        lens: StripLensSession,
    },
    SizeSlider {
        tool: AnnotationTool,
        track_left: f32,
        track_width: f32,
        min_val: f32,
        max_val: f32,
        step: f32,
        current_ratio: f32,
        lens: StripLensSession,
    },
}

impl CaptureUiDrag {
    pub(super) fn lens_state_mut(&mut self) -> Option<&mut StripLensSession> {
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

/// Inline transient toast shown directly on the fullscreen capture canvas for save/copy/OCR
/// confirmation or error feedback (where the hidden clipboard panel toast would be unseen).
#[derive(Debug, Clone)]
pub struct StatusToast {
    pub message: String,
    pub is_error: bool,
    pub expires_at: Instant,
}

pub(super) fn tool_slot_rects_with_dims(single_w: f32, drop_w: f32, gap: f32) -> Vec<(f32, f32)> {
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

/// Metadata for one monitor inside a shared multi-monitor `CaptureSessionState`.
#[derive(Debug, Clone)]
pub struct SessionDisplayMeta {
    pub logical_bounds: Rect,
    pub physical_bounds: PixelRect,
    pub scale_factor: f32,
    pub image: Arc<PixelBuffer>,
}

/// Initialization bundle for [`CaptureSessionState::new`] (eliminates `too_many_arguments`).
pub struct CaptureSessionConfig {
    pub displays: Vec<DisplaySnapshot>,
    pub snap_windows: Arc<Vec<WindowSnapRect>>,
    pub settings: CaptureSettings,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
    pub initial_tool: AnnotationTool,
    pub initial_color: RgbaColor,
    pub initial_stroke: f32,
    pub editor_only: bool,
    pub recording_mode: bool,
    pub source_entry_ref: Option<(EntryId, u64)>,
}

/// Shared state across ALL per-monitor fullscreen `CaptureOverlayView` windows (and single-window
/// `editor_only` sessions), enabling seamless cross-monitor drag selection, moving, resizing,
/// annotating, and composited export while preserving per-monitor borderless native windows (`D09`).
pub struct CaptureSessionState {
    pub displays: Vec<SessionDisplayMeta>,
    pub display_pairs: Vec<(PixelRect, Arc<PixelBuffer>)>,
    pub snap_windows: Arc<Vec<WindowSnapRect>>,
    pub settings: CaptureSettings,
    pub locale: ResolvedLocale,
    pub theme_mode: ThemeMode,
    pub glass: GlassSettings,
    pub editor_only: bool,
    pub recording_mode: bool,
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
    pub mosaic_mode: MosaicMode,
    pub blur_smart_mode: bool,
    pub redact_smart_mode: bool,
    pub magnifier_zoom: f32,
    pub group_last_tool: [AnnotationTool; 8],
    pub open_tool_dropdown: Option<AnnotationToolGroup>,
    pub annotations: AnnotationDocument,
    pub hovered_ann_id: Option<AnnotationId>,
    pub last_wheel_checkpoint_id: Option<AnnotationId>,
    pub wheel_hud: Option<WheelHudToast>,
    pub status_toast: Option<StatusToast>,
    pub(super) drag: OverlayDrag,
    pub draft_item: Option<AnnotationItem>,
    /// Active multi-segment vertices while using `AnnotationTool::Polyline`.
    pub polyline_points: Vec<(f32, f32)>,

    pub smart_mosaic_loading: bool,
    pub smart_mosaic_rect: Option<PixelRect>,
    pub smart_mosaic_boxes: Vec<SmartMosaicBox>,
    pub smart_mosaic_error: Option<String>,
    pub hovered_smart_box: Option<usize>,
    pub smart_mosaic_epoch: u64,
    pub smart_mosaic_links: HashMap<usize, AnnotationId>,

    pub pending_text_pos: Option<(f32, f32)>,
    pub pending_text_display_idx: Option<usize>,
    /// When `Some(id)`, the inline on-canvas editor is modifying an existing `Text` annotation in place.
    pub editing_text_id: Option<AnnotationId>,

    pub magnifier_patch: Option<PixelBuffer>,
    pub magnifier_last_px: Option<(i32, i32)>,
    pub magnifier_color: RgbaColor,
    pub magnifier_hex: String,
    pub magnifier_rgb: String,
}

impl CaptureSessionState {
    pub fn new(cfg: CaptureSessionConfig) -> Self {
        let CaptureSessionConfig {
            displays,
            snap_windows,
            settings,
            locale,
            theme_mode,
            glass,
            initial_tool,
            initial_color,
            initial_stroke,
            editor_only,
            recording_mode,
            source_entry_ref,
        } = cfg;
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
            recording_mode: recording_mode && !editor_only,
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
            mosaic_mode: MosaicMode::Rect,
            blur_smart_mode: false,
            redact_smart_mode: false,
            magnifier_zoom: 2.0,
            group_last_tool,
            open_tool_dropdown: None,
            annotations: AnnotationDocument::new(),
            hovered_ann_id: None,
            last_wheel_checkpoint_id: None,
            wheel_hud: None,
            status_toast: None,
            drag: OverlayDrag::None,
            draft_item: None,
            polyline_points: Vec::new(),
            smart_mosaic_loading: false,
            smart_mosaic_rect: None,
            smart_mosaic_boxes: Vec::new(),
            smart_mosaic_error: None,
            hovered_smart_box: None,
            smart_mosaic_epoch: 0,
            smart_mosaic_links: HashMap::new(),
            pending_text_pos: None,
            pending_text_display_idx: None,
            editing_text_id: None,
            magnifier_patch: None,
            magnifier_last_px: None,
            magnifier_color: RgbaColor::rgb(0, 0, 0),
            magnifier_hex: "#000000".into(),
            magnifier_rgb: "0, 0, 0".into(),
        };
        state.update_magnifier_at(init_cursor);
        state
    }

    pub fn show_status_toast(&mut self, message: String, is_error: bool) {
        self.status_toast = Some(StatusToast {
            message,
            is_error,
            expires_at: Instant::now() + Duration::from_millis(2600),
        });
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

    /// Which monitor owns the floating PixPin toolbar for `sel`.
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

    fn build_flattened_rect(&self, pr: PixelRect) -> Option<PixelBuffer> {
        if pr.is_empty() {
            return None;
        }
        let cropped = composite_virtual_pixel_rect(&self.display_pairs, pr).ok()?;
        if self.annotations.is_empty() {
            return Some(cropped);
        }
        let mut local_doc = self.annotations.clone();
        for item in &mut local_doc.items {
            item.translate(-(pr.x as f32), -(pr.y as f32));
        }
        Some(flatten_annotations(&cropped, &local_doc, None))
    }

    fn build_flattened_selection(&self) -> Option<(PixelRect, PixelBuffer)> {
        let pr = self.selection.rect?;
        let flattened = self.build_flattened_rect(pr)?;
        Some((pr, flattened))
    }

    /// Raw unannotated cropped pixels of the active selection for Smart Mosaic OCR scanning,
    /// ensuring already-placed redactions do not obscure adjacent text on re-scans.
    pub fn build_raw_selection_image(&self) -> Option<(PixelRect, PixelBuffer)> {
        let pr = self.selection.rect?;
        if pr.is_empty() {
            return None;
        }
        let cropped = composite_virtual_pixel_rect(&self.display_pairs, pr).ok()?;
        Some((pr, cropped))
    }

    /// Raw flattened image without outer shadow padding for crisp OCR text recognition.
    pub fn build_ocr_image(&self) -> Option<PixelBuffer> {
        self.build_flattened_selection().map(|(_, buf)| buf)
    }

    /// Exports an arbitrary virtual pixel rectangle (active selection or hover-snapped window)
    /// with annotations, rounded corners, and drop shadow style applied.
    pub fn build_exported_image_for_rect(&self, pr: PixelRect) -> Option<PixelBuffer> {
        let flattened = self.build_flattened_rect(pr)?;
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

    /// Final exported/copied/pinned image including annotations, anti-aliased rounded corners,
    /// and transparent-padded elevation drop shadow when enabled.
    pub fn build_exported_image(&self) -> Option<PixelBuffer> {
        let pr = self.selection.rect?;
        self.build_exported_image_for_rect(pr)
    }

    /// Maps a virtual physical pixel rect into display-aware logical screen coordinates (`Rect`)
    /// so in-place pins land pixel-for-pixel over the captured region across HiDPI monitors.
    pub fn logical_rect_for_pixel_rect(&self, pr: PixelRect) -> Option<Rect> {
        if pr.is_empty() {
            return None;
        }
        let owner_idx = self.hud_owner_display_index(pr);
        let meta = self.displays.get(owner_idx)?;
        let inv_sx = meta.logical_bounds.size.width / meta.physical_bounds.width.max(1) as f32;
        let inv_sy = meta.logical_bounds.size.height / meta.physical_bounds.height.max(1) as f32;
        Some(Rect::new(
            meta.logical_bounds.origin.x + (pr.x - meta.physical_bounds.x) as f32 * inv_sx,
            meta.logical_bounds.origin.y + (pr.y - meta.physical_bounds.y) as f32 * inv_sy,
            (pr.width as f32 * inv_sx).max(1.0),
            (pr.height as f32 * inv_sy).max(1.0),
        ))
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
        self.magnifier_color = center;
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

    pub fn invalidate_smart_mosaic(&mut self) {
        self.smart_mosaic_epoch = self.smart_mosaic_epoch.wrapping_add(1);
        self.smart_mosaic_loading = false;
        self.smart_mosaic_rect = None;
        self.smart_mosaic_boxes.clear();
        self.smart_mosaic_error = None;
        self.hovered_smart_box = None;
        self.smart_mosaic_links.clear();
    }

    /// Returns true if the smart candidate box at `box_idx` currently has a live mosaic annotation
    /// in `self.annotations` (automatically flips back to false after Undo or Eraser removal).
    pub fn is_smart_box_redacted(&self, box_idx: usize) -> bool {
        let Some(&ann_id) = self.smart_mosaic_links.get(&box_idx) else {
            return false;
        };
        self.annotations.items.iter().any(|it| it.id == ann_id)
    }

    pub fn total_sensitive_count(&self) -> usize {
        self.smart_mosaic_boxes
            .iter()
            .filter(|b| b.sensitive.is_some())
            .count()
    }

    pub fn unredacted_sensitive_count(&self) -> usize {
        self.smart_mosaic_boxes
            .iter()
            .enumerate()
            .filter(|(idx, b)| b.sensitive.is_some() && !self.is_smart_box_redacted(*idx))
            .count()
    }

    pub fn is_smart_redact_active(&self) -> bool {
        self.annot_mode
            && matches!(
                (
                    self.active_tool,
                    self.mosaic_mode,
                    self.blur_smart_mode,
                    self.redact_smart_mode,
                ),
                (AnnotationTool::Mosaic, MosaicMode::Smart, _, _)
                    | (AnnotationTool::Blur, _, true, _)
                    | (AnnotationTool::SolidRedact, _, _, true)
            )
    }

    fn build_smart_redact_kind(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        sx: f32,
    ) -> (f32, AnnotationKind) {
        match self.active_tool {
            AnnotationTool::Blur => {
                let stroke = self.tool_sizes.get(AnnotationTool::Blur);
                let radius = blur_radius_for_stroke(stroke, sx);
                (
                    stroke * sx,
                    AnnotationKind::Blur {
                        x0,
                        y0,
                        x1,
                        y1,
                        radius,
                    },
                )
            }
            AnnotationTool::SolidRedact => {
                let stroke = self.tool_sizes.get(AnnotationTool::SolidRedact);
                (stroke * sx, AnnotationKind::SolidRedact { x0, y0, x1, y1 })
            }
            _ => {
                let stroke = self.tool_sizes.get(AnnotationTool::Mosaic);
                let block_size = mosaic_block_size_for_stroke(stroke, sx);
                (
                    stroke * sx,
                    AnnotationKind::Mosaic {
                        x0,
                        y0,
                        x1,
                        y1,
                        block_size,
                    },
                )
            }
        }
    }

    /// Toggles a Smart Redact candidate box: clicking an unredacted box adds the active redaction
    /// annotation (`Mosaic`, `Blur`, or `SolidRedact`) with crisp padding; clicking a redacted box
    /// removes it.
    pub fn toggle_smart_mosaic_box(&mut self, box_idx: usize, scale_px: f32) -> bool {
        let Some(sel) = self.selection.rect else {
            return false;
        };
        let Some(bounds_local) = self.smart_mosaic_boxes.get(box_idx).map(|b| b.bounds) else {
            return false;
        };
        if self.is_smart_box_redacted(box_idx) {
            if let Some(ann_id) = self.smart_mosaic_links.remove(&box_idx) {
                return self.annotations.remove_by_id(ann_id);
            }
            return false;
        }
        let sx = scale_px.max(1.0);
        let (x0, y0, x1, y1) = padded_mosaic_rect_virtual(
            bounds_local,
            sel.x as f32,
            sel.y as f32,
            sel.width as f32,
            sel.height as f32,
            3.0 * sx,
        );
        let (stroke_px, kind) = self.build_smart_redact_kind(x0, y0, x1, y1, sx);
        let id = self
            .annotations
            .add_item(self.active_color, stroke_px, kind);
        self.smart_mosaic_links.insert(box_idx, id);
        true
    }

    /// Batch-redacts every unredacted sensitive candidate box using the active redaction tool
    /// (`Mosaic`, `Blur`, or `SolidRedact`) under a single Undo checkpoint.
    pub fn redact_all_sensitive_boxes(&mut self, scale_px: f32) -> usize {
        let Some(sel) = self.selection.rect else {
            return 0;
        };
        let targets: Vec<(usize, Rect)> = self
            .smart_mosaic_boxes
            .iter()
            .enumerate()
            .filter(|(idx, b)| b.sensitive.is_some() && !self.is_smart_box_redacted(*idx))
            .map(|(idx, b)| (idx, b.bounds))
            .collect();
        if targets.is_empty() {
            return 0;
        }
        self.annotations.checkpoint();
        let sx = scale_px.max(1.0);
        let mut count = 0usize;
        for (idx, bounds_local) in targets {
            let (x0, y0, x1, y1) = padded_mosaic_rect_virtual(
                bounds_local,
                sel.x as f32,
                sel.y as f32,
                sel.width as f32,
                sel.height as f32,
                3.0 * sx,
            );
            let (stroke_px, kind) = self.build_smart_redact_kind(x0, y0, x1, y1, sx);
            let id =
                self.annotations
                    .add_item_without_checkpoint(self.active_color, stroke_px, kind);
            self.smart_mosaic_links.insert(idx, id);
            count += 1;
        }
        count
    }

    pub(super) fn update_draft_item(
        &mut self,
        start: (f32, f32),
        cur: (f32, f32),
        pts: &[(f32, f32)],
        scale_px: f32,
    ) {
        self.draft_item = build_draft_annotation_item(
            &mut self.annotations,
            DraftAnnotationParams {
                tool: self.active_tool,
                color: self.active_color,
                stroke: self.active_stroke,
                scale_px,
                shape_filled: self.shape_filled,
                spotlight_ellipse: self.spotlight_ellipse,
                mosaic_brush_mode: self.mosaic_mode == MosaicMode::Brush,
                magnifier_zoom: self.magnifier_zoom,
                start,
                cur,
                points: pts,
            },
        );
    }
}
