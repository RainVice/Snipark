use std::sync::Arc;

use gpui::{
    App, Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Focusable, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    PathBuilder, Pixels, Point as GpuiPoint, Render, RenderImage, ScrollDelta, ScrollEvent,
    Subscription, Window, canvas, div, img, point, prelude::*, px, rgb, rgba,
};
use snipark_capture::{
    AnnotationDocument, AnnotationId, AnnotationItem, AnnotationKind, AnnotationTool,
    AnnotationToolGroup, DEFAULT_PALETTE, DisplaySnapshot, OcrResult, PixelBuffer, PixelRect,
    RgbaColor, SelectionState, SpotlightHole, WindowSnapRect, composite_virtual_pixel_rect,
    compute_blur_preview_blocks, compute_mosaic_blocks, compute_mosaic_stroke_blocks,
    compute_spotlight_veil_rects, extract_magnifier_callout_patch, extract_virtual_magnifier_patch,
    flatten_annotations, hit_test_window_stack,
};
use snipark_domain::{CaptureSettings, EntryId, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t};

use crate::capture::controller::CaptureCoordinator;
use crate::shared::config_store::DismissPanel;
use crate::shared::event_wake::{bgra_to_render_image, drop_render_image};
use crate::shared::icons::{Icon, icon};
use crate::shared::text_input::TextInput;
use crate::shared::theme::ThemeTokens;
use crate::shared::translation::{
    InlineTranslationActions, InlineTranslationState, render_inline_translation_card,
};

const HANDLE_HIT_RADIUS_LOGICAL: f32 = 9.0;
const HANDLE_VISUAL_SIZE: f32 = 8.0;
const STROKE_WIDTH_PRESETS: [f32; 3] = [2.0, 4.0, 7.0];
const FONT_SIZE_PRESETS: [f32; 3] = [16.0, 22.0, 32.0];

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
    Erasing {
        checkpoint_needed: bool,
    },
}

struct CaptureTooltip(&'static str);

impl Render for CaptureTooltip {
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
    pub editor_only: bool,
    pub source_entry_ref: Option<(EntryId, u64)>,

    pub selection: SelectionState,
    pub hover_snap_stack: Vec<PixelRect>,
    pub hover_snap_level: usize,
    pub active_display_idx: usize,
    pub cursor_phys: (i32, i32),

    pub annot_mode: bool,
    pub active_tool: AnnotationTool,
    pub active_color: RgbaColor,
    pub active_stroke: f32,
    pub active_font_size: f32,
    pub shape_filled: bool,
    pub spotlight_ellipse: bool,
    pub mosaic_brush_mode: bool,
    pub magnifier_zoom: f32,
    pub group_last_tool: [AnnotationTool; 8],
    pub open_tool_dropdown: Option<AnnotationToolGroup>,
    pub annotations: AnnotationDocument,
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

        let mut state = Self {
            displays: metas,
            display_pairs,
            snap_windows,
            settings,
            locale,
            theme_mode,
            editor_only,
            source_entry_ref,
            selection,
            hover_snap_stack: Vec::new(),
            hover_snap_level: 0,
            active_display_idx: 0,
            cursor_phys: init_cursor,
            annot_mode: editor_only,
            active_tool: initial_tool,
            active_color: initial_color,
            active_stroke: initial_stroke,
            active_font_size: 22.0,
            shape_filled: false,
            spotlight_ellipse: false,
            mosaic_brush_mode: false,
            magnifier_zoom: 2.0,
            group_last_tool,
            open_tool_dropdown: None,
            annotations: AnnotationDocument::new(),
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

    pub fn build_exported_image(&self) -> Option<PixelBuffer> {
        let pr = self.selection.rect?;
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
pub fn paint_annotation_items(
    window: &mut Window,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<snipark_capture::AnnotationId>,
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
        }
    }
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
    /// Displayed image bounds inside this window (`(0, 0, win_w, win_h)` for fullscreen capture;
    /// centered uniform-aspect canvas in `editor_only` mode so tall stitched images never distort).
    image_rect: Rect,
    editor_only: bool,

    bg_image: Option<Arc<RenderImage>>,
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
            image_rect,
            editor_only,
            bg_image,
            focus_handle: cx.focus_handle(),
            text_input,
            _subs: vec![sub, text_sub],
        }
    }

    pub fn release_gpu_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        drop_render_image(&mut self.bg_image, Some(window), cx);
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
        let dy = match ev.delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => p.y.as_f32() / 24.0,
        };
        if dy.abs() < 0.01 {
            return;
        }
        let step = if dy > 0.0 { 1 } else { -1 };
        let img_rect = self.active_image_rect(window);
        let (sx, _) = self.scale_xy_for(img_rect);

        let (sync_text_style, persist_stroke) = self.session.update(cx, |s, cx| {
            // 1. Live font-size resize while typing or editing text directly on canvas
            if s.pending_text_pos.is_some() {
                let next = (s.active_font_size + step as f32 * 2.0).clamp(12.0, 96.0);
                if (next - s.active_font_size).abs() >= 0.01 {
                    s.active_font_size = next;
                    cx.notify();
                    return (true, None);
                }
                return (false, None);
            }

            // 2. In annotation mode: scroll adjusts selected element OR active tool thickness/size/zoom
            if s.annot_mode {
                if s.active_tool == AnnotationTool::Select && s.annotations.selected_id.is_some() {
                    if s.annotations.adjust_selected_size(step) {
                        cx.notify();
                    }
                    return (false, None);
                }
                match s.active_tool {
                    AnnotationTool::Text => {
                        let next = (s.active_font_size + step as f32 * 2.0).clamp(12.0, 96.0);
                        if (next - s.active_font_size).abs() >= 0.01 {
                            s.active_font_size = next;
                            cx.notify();
                        }
                        return (false, None);
                    }
                    AnnotationTool::Magnifier => {
                        let next = (s.magnifier_zoom + step as f32).clamp(2.0, 4.0);
                        if (next - s.magnifier_zoom).abs() >= 0.01 {
                            s.magnifier_zoom = next;
                            cx.notify();
                        }
                        return (false, None);
                    }
                    _ => {
                        let next = (s.active_stroke + step as f32).clamp(1.0, 24.0);
                        if (next - s.active_stroke).abs() >= 0.01 {
                            s.active_stroke = next;
                            if let Some(draft) = s.draft_item.as_mut() {
                                draft.stroke_width = next * sx.max(1.0);
                            }
                            cx.notify();
                            return (false, Some(next));
                        }
                        return (false, None);
                    }
                }
            }

            // 3. Before selection is created: cycle hovered window-snap hierarchy depth
            if !s.editor_only && s.cycle_hover_snap_level(step as isize) {
                cx.notify();
            }
            (false, None)
        });

        if sync_text_style {
            self.sync_inline_text_style(window, cx);
        }
        if let Some(w) = persist_stroke {
            self.coordinator.update(cx, |c, _| c.last_stroke_width = w);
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

            if s.annot_mode {
                let px_x = virt.0 as f32;
                let px_y = virt.1 as f32;
                match s.active_tool {
                    AnnotationTool::Select => {
                        if s.annotations.select_at(px_x, px_y, 8.0 * sx).is_some() {
                            s.annotations.checkpoint();
                            s.drag = OverlayDrag::MovingAnnotation {
                                last_px: (px_x, px_y),
                            };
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
                let rad_px = (HANDLE_HIT_RADIUS_LOGICAL * sx.max(1.0)).round() as i32;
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

        self.session.update(cx, |s, cx| {
            s.cursor_phys = virt;
            s.active_display_idx = if dragging {
                s.display_index_at(virt)
            } else {
                disp_idx
            };

            let mut draft_update = None;

            match &mut s.drag {
                OverlayDrag::None => {
                    let mut changed = false;
                    if !s.editor_only && !s.annot_mode && s.selection.rect.is_none() {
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
                    s.selection.update_drag(virt);
                    s.update_magnifier_at(virt);
                    cx.notify();
                }
                OverlayDrag::MovingAnnotation { last_px } => {
                    let cur_x = virt.0 as f32;
                    let cur_y = virt.1 as f32;
                    let dx = cur_x - last_px.0;
                    let dy = cur_y - last_px.1;
                    *last_px = (cur_x, cur_y);
                    s.annotations.move_selected(dx, dy);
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
        });
    }

    fn handle_mouse_up(
        &mut self,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                | OverlayDrag::Erasing { .. }
                | OverlayDrag::None => {}
            }
        });
    }

    fn dismiss_step(&mut self, cx: &mut Context<Self>) {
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
            let Some(img) = s.build_exported_image() else {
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
        self.bg_image = None;
    }
}

impl Focusable for CaptureOverlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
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

        let s = self.session.read(cx);
        let theme = ThemeTokens::resolve(s.theme_mode, window.appearance());
        let locale = s.locale;
        let is_dragging = s.is_dragging();
        let annot_mode = s.annot_mode;
        let active_tool = s.active_tool;
        let active_color = s.active_color;
        let active_stroke = s.active_stroke;
        let active_font_size = s.active_font_size;
        let shape_filled = s.shape_filled;
        let spotlight_ellipse = s.spotlight_ellipse;
        let mosaic_brush_mode = s.mosaic_brush_mode;
        let magnifier_zoom = s.magnifier_zoom;
        let group_last_tool = s.group_last_tool;
        let open_tool_dropdown = s.open_tool_dropdown;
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
        let tb_owner = sel_phys_opt.map(|r| s.toolbar_owner_display_index(r));
        let ann_items = s.annotations.items.clone();
        let draft_clone = s.draft_item.clone();
        let selected_ann_id = s.annotations.selected_id;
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

        let mut root = div()
            .id("capture-overlay-root")
            .relative()
            .size_full()
            .bg(rgb(0x0B0F17))
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss_action))
            .cursor(CursorStyle::Crosshair)
            .on_scroll(cx.listener(Self::handle_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_key_down(cx.listener(Self::handle_key_down));

        // 1. Frozen screenshot: 1:1 `.inset_0().size_full()` in capture mode (ZERO pixel shift!),
        //    or centered aspect-ratio-preserved stitched image in editor_only mode.
        if let Some(bg) = self.bg_image.clone() {
            if self.editor_only {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(img_rect.left()))
                        .top(px(img_rect.top()))
                        .w(px(img_rect.size.width))
                        .h(px(img_rect.size.height))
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

        // 2. Dark dim scrim outside the active cross-monitor selection (4 crisp non-overlapping strips).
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
            if let Some((_, _, l, t_y, ri, b)) = visible_sel_ui {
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
                                    if v.session.read(cx).is_dragging() {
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
                                    if v.session.read(cx).is_dragging() {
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

        // 4. Selection border, 8 resize handles, and Dimensions HUD (`W × H px`) — strictly ABOVE
        //    annotations so out-of-bounds blur/mosaic/shapes never obscure our own UI chrome!
        if let Some((full_phys, vis_phys, l, t_y, ri, b)) = visible_sel_ui {
            let border_color = if sel_phys_opt.is_some() {
                rgb(0x3B82F6)
            } else {
                rgb(0x60A5FA)
            };
            let mut border_div = div()
                .absolute()
                .left(px(l))
                .top(px(t_y))
                .w(px((ri - l).max(1.0)))
                .h(px((b - t_y).max(1.0)))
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

            if sel_phys_opt.is_some() && !annot_mode && !self.editor_only {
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
                                .rounded(px(2.0))
                                .bg(rgb(0xFFFFFF))
                                .border_1()
                                .border_color(rgb(0x1D4ED8)),
                        );
                    }
                }
            }

            if sel_phys_opt.is_some() && hud_owner == Some(disp_idx) {
                let hud_y = if t_y >= 28.0 { t_y - 26.0 } else { t_y + 6.0 };
                root = root.child(
                    div()
                        .absolute()
                        .left(px(l.min((win_w - 116.0).max(0.0))))
                        .top(px(hud_y))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(rgba(0x111827E6))
                        .border_1()
                        .border_color(rgba(0xFFFFFF22))
                        .text_size(px(11.5))
                        .text_color(rgb(0xF9FAFB))
                        .child(format!("{} × {} px", full_phys.width, full_phys.height)),
                );
            }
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

        // 5. Floating PixPin-style grouped annotation toolbar + real floating tool dropdown list +
        //    contextual segmented property bar (hidden during drags, rendered ONCE on anchor monitor)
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
            let dark_tokens = ThemeTokens::dark();

            let tb_w = 626.0f32.min((win_w - 16.0).max(380.0));
            let tb_x = if self.editor_only {
                ((win_w - tb_w) * 0.5).max(8.0)
            } else {
                (sel_r - tb_w)
                    .max(sel_l)
                    .clamp(8.0, (win_w - tb_w - 8.0).max(8.0))
            };
            let tb_h = if annot_mode { 80.0 } else { 40.0 };
            let tb_y = if self.editor_only {
                (win_h - tb_h - 10.0).max(8.0)
            } else if sel_b + 8.0 + tb_h <= win_h {
                sel_b + 8.0
            } else if sel_t - 8.0 - tb_h >= 0.0 {
                sel_t - 8.0 - tb_h
            } else {
                (win_h - tb_h - 10.0).max(8.0)
            };

            let mut toolbar = div()
                .absolute()
                .left(px(tb_x))
                .top(px(tb_y))
                .w(px(tb_w))
                .rounded(px(10.0))
                .bg(rgba(0x141923F2))
                .border_1()
                .border_color(rgba(0xFFFFFF2A))
                .shadow(dark_tokens.popover_shadow())
                .px(px(6.0))
                .py(px(5.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

            let mut top_row = div().flex().items_center().justify_between().gap(px(4.0));
            let mut tool_group_row = div().flex().items_center().gap(px(3.0));
            let mut slot_offsets = [0.0f32; 8];
            let mut cur_slot_x = 6.0f32;

            for &group in AnnotationToolGroup::ALL {
                let gidx = group.index();
                slot_offsets[gidx] = cur_slot_x;
                let remembered = group_last_tool[gidx];
                let group_active = annot_mode && active_tool.group() == group;
                let is_open = open_tool_dropdown == Some(group);
                let ic = tool_icon(remembered);
                let label_key = tool_label_key(remembered);

                if group.has_dropdown() {
                    cur_slot_x += 41.0; // 38px split button + 3px gap
                    tool_group_row = tool_group_row.child(
                        div()
                            .h(px(28.0))
                            .rounded(px(6.0))
                            .bg(if group_active {
                                rgb(0x2563EB).into()
                            } else if is_open {
                                rgba(0xFFFFFF24).into()
                            } else {
                                gpui::transparent_black()
                            })
                            .border_1()
                            .border_color(if is_open {
                                rgb(0x60A5FA).into()
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(|s| {
                                s.bg(if group_active {
                                    rgb(0x1D4ED8)
                                } else {
                                    rgba(0xFFFFFF1F)
                                })
                            })
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .id(("cap-grp-main", gidx))
                                    .w(px(24.0))
                                    .h(px(28.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .tooltip(move |_w, cx| {
                                        let lbl = t(locale, label_key);
                                        cx.new(|_| CaptureTooltip(lbl)).into()
                                    })
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.click_tool_group(group, false, cx);
                                    }))
                                    .child(icon(
                                        ic,
                                        14.0,
                                        if group_active {
                                            rgb(0xFFFFFF).into()
                                        } else {
                                            rgb(0xE5E7EB).into()
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .id(("cap-grp-caret", gidx))
                                    .w(px(14.0))
                                    .h(px(28.0))
                                    .rounded_r(px(5.0))
                                    .hover(|s| s.bg(rgba(0xFFFFFF22)))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.click_tool_group(group, true, cx);
                                    }))
                                    .child(icon(
                                        if is_open {
                                            Icon::ChevronUp
                                        } else {
                                            Icon::ChevronDown
                                        },
                                        9.5,
                                        if group_active {
                                            rgba(0xFFFFFFD9).into()
                                        } else {
                                            rgb(0x9CA3AF).into()
                                        },
                                    )),
                            ),
                    );
                } else {
                    cur_slot_x += 31.0; // 28px single button + 3px gap
                    tool_group_row = tool_group_row.child(
                        div()
                            .id(("cap-grp-single", gidx))
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(6.0))
                            .bg(if group_active {
                                rgb(0x2563EB).into()
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(|s| {
                                s.bg(if group_active {
                                    rgb(0x1D4ED8)
                                } else {
                                    rgba(0xFFFFFF1F)
                                })
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .tooltip(move |_w, cx| {
                                let lbl = t(locale, label_key);
                                cx.new(|_| CaptureTooltip(lbl)).into()
                            })
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.select_tool(remembered, cx);
                            }))
                            .child(icon(
                                ic,
                                14.0,
                                if group_active {
                                    rgb(0xFFFFFF).into()
                                } else {
                                    rgb(0xE5E7EB).into()
                                },
                            )),
                    );
                }
            }
            top_row = top_row
                .child(tool_group_row)
                .child(div().w(px(1.0)).h(px(18.0)).bg(rgba(0xFFFFFF22)));

            let mut action_group = div().flex().items_center().gap(px(3.0));
            let action_btn = |id: &'static str, ic: Icon, tint: u32, tip: TextKey| {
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
                        let lbl = t(locale, tip);
                        cx.new(|_| CaptureTooltip(lbl)).into()
                    })
                    .child(icon(ic, 14.0, rgb(tint).into()))
            };

            if !self.editor_only {
                action_group = action_group
                    .child(
                        action_btn(
                            "cap-full",
                            Icon::Maximize,
                            0xE5E7EB,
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
                            0xE5E7EB,
                            TextKey::CaptureActionScroll,
                        )
                        .on_click(cx.listener(|v, _, _, cx| v.trigger_scroll_mode(cx))),
                    );
            }
            action_group = action_group
                .child(
                    action_btn(
                        "cap-ocr",
                        Icon::ScanText,
                        if ocr_loading { 0x60A5FA } else { 0xE5E7EB },
                        TextKey::CaptureActionOcr,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.trigger_ocr(false, cx))),
                )
                .child(
                    action_btn(
                        "cap-translate",
                        Icon::Languages,
                        0xE5E7EB,
                        TextKey::CaptureActionTranslate,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.trigger_ocr(true, cx))),
                )
                .child(
                    action_btn("cap-pin", Icon::Pin, 0xE5E7EB, TextKey::CaptureActionPin).on_click(
                        cx.listener(move |v, _, _, cx| {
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
                        }),
                    ),
                )
                .child(
                    action_btn("cap-save", Icon::Save, 0xE5E7EB, TextKey::CaptureActionSave)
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
                        0xF87171,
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
                        .px(px(10.0))
                        .h(px(28.0))
                        .rounded(px(6.0))
                        .bg(rgb(0x2563EB))
                        .hover(|s| s.bg(rgb(0x1D4ED8)))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(exported) = v.session.read(cx).build_exported_image() {
                                let coord = v.coordinator.clone();
                                coord.update(cx, |c, cx| c.handle_copy_image(exported, true, cx));
                            }
                        }))
                        .child(icon(Icon::Check, 13.0, rgb(0xFFFFFF).into()))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(0xFFFFFF))
                                .child(t(locale, TextKey::CaptureActionCopy)),
                        ),
                );
            top_row = top_row.child(action_group);
            toolbar = toolbar.child(top_row);

            if annot_mode {
                let mut style_row = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(rgba(0xFFFFFF1C))
                    .pt(px(5.0));

                let mut left_controls = div().flex().items_center().gap(px(8.0));

                // Contextual segmented pills (both/all options visible — never a blind cycle toggle!)
                let seg_pill = |id: &'static str, active: bool, label: &'static str| {
                    div()
                        .id(id)
                        .px(px(8.0))
                        .h(px(22.0))
                        .rounded(px(5.0))
                        .bg(if active {
                            rgb(0x2563EB).into()
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(|s| {
                            s.bg(if active {
                                rgb(0x2563EB)
                            } else {
                                rgba(0xFFFFFF18)
                            })
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .font_weight(if active {
                            gpui::FontWeight::MEDIUM
                        } else {
                            gpui::FontWeight::NORMAL
                        })
                        .text_color(if active { rgb(0xFFFFFF) } else { rgb(0xD1D5DB) })
                        .cursor_pointer()
                        .child(label)
                };

                if matches!(active_tool, AnnotationTool::Rect | AnnotationTool::Ellipse) {
                    left_controls = left_controls.child(
                        div()
                            .p(px(2.0))
                            .rounded(px(7.0))
                            .bg(rgba(0xFFFFFF12))
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                seg_pill(
                                    "cap-seg-hollow",
                                    !shape_filled,
                                    t(locale, TextKey::CaptureStyleHollow),
                                )
                                .on_click(cx.listener(
                                    |v, _, _, cx| {
                                        v.session.update(cx, |s, cx| {
                                            s.shape_filled = false;
                                            cx.notify();
                                        });
                                    },
                                )),
                            )
                            .child(
                                seg_pill(
                                    "cap-seg-filled",
                                    shape_filled,
                                    t(locale, TextKey::CaptureStyleFilled),
                                )
                                .on_click(cx.listener(
                                    |v, _, _, cx| {
                                        v.session.update(cx, |s, cx| {
                                            s.shape_filled = true;
                                            cx.notify();
                                        });
                                    },
                                )),
                            ),
                    );
                } else if active_tool == AnnotationTool::Spotlight {
                    left_controls = left_controls.child(
                        div()
                            .p(px(2.0))
                            .rounded(px(7.0))
                            .bg(rgba(0xFFFFFF12))
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                seg_pill(
                                    "cap-seg-spot-rect",
                                    !spotlight_ellipse,
                                    t(locale, TextKey::CaptureToolRect),
                                )
                                .on_click(cx.listener(
                                    |v, _, _, cx| {
                                        v.session.update(cx, |s, cx| {
                                            s.spotlight_ellipse = false;
                                            cx.notify();
                                        });
                                    },
                                )),
                            )
                            .child(
                                seg_pill(
                                    "cap-seg-spot-ellipse",
                                    spotlight_ellipse,
                                    t(locale, TextKey::CaptureToolEllipse),
                                )
                                .on_click(cx.listener(
                                    |v, _, _, cx| {
                                        v.session.update(cx, |s, cx| {
                                            s.spotlight_ellipse = true;
                                            cx.notify();
                                        });
                                    },
                                )),
                            ),
                    );
                } else if active_tool == AnnotationTool::Mosaic {
                    left_controls = left_controls.child(
                        div()
                            .p(px(2.0))
                            .rounded(px(7.0))
                            .bg(rgba(0xFFFFFF12))
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                seg_pill(
                                    "cap-seg-mosaic-box",
                                    !mosaic_brush_mode,
                                    t(locale, TextKey::CaptureMosaicRect),
                                )
                                .on_click(cx.listener(
                                    |v, _, _, cx| {
                                        v.session.update(cx, |s, cx| {
                                            s.mosaic_brush_mode = false;
                                            cx.notify();
                                        });
                                    },
                                )),
                            )
                            .child(
                                seg_pill(
                                    "cap-seg-mosaic-brush",
                                    mosaic_brush_mode,
                                    t(locale, TextKey::CaptureMosaicBrush),
                                )
                                .on_click(cx.listener(
                                    |v, _, _, cx| {
                                        v.session.update(cx, |s, cx| {
                                            s.mosaic_brush_mode = true;
                                            cx.notify();
                                        });
                                    },
                                )),
                            ),
                    );
                } else if active_tool == AnnotationTool::Magnifier {
                    let mut zoom_bar = div()
                        .p(px(2.0))
                        .rounded(px(7.0))
                        .bg(rgba(0xFFFFFF12))
                        .flex()
                        .items_center()
                        .gap(px(2.0));
                    for &(z, zid, zlbl) in &[
                        (2.0f32, "cap-seg-zoom-2x", "2×"),
                        (3.0f32, "cap-seg-zoom-3x", "3×"),
                        (4.0f32, "cap-seg-zoom-4x", "4×"),
                    ] {
                        let is_z = (magnifier_zoom - z).abs() < 0.1;
                        zoom_bar = zoom_bar.child(seg_pill(zid, is_z, zlbl).on_click(cx.listener(
                            move |v, _, _, cx| {
                                v.session.update(cx, |s, cx| {
                                    s.magnifier_zoom = z;
                                    cx.notify();
                                });
                            },
                        )));
                    }
                    left_controls = left_controls.child(zoom_bar);
                }

                if active_tool.uses_color()
                    || (active_tool == AnnotationTool::Select && has_selected_ann)
                {
                    let mut swatches = div().flex().items_center().gap(px(5.0));
                    for &col in &DEFAULT_PALETTE {
                        let is_sel = col == active_color;
                        swatches = swatches.child(
                            div()
                                .id(("cap-color", col.to_u32_rgb() as usize))
                                .w(px(16.0))
                                .h(px(16.0))
                                .rounded(px(8.0))
                                .bg(rgb(col.to_u32_rgb()))
                                .border_2()
                                .border_color(if is_sel {
                                    rgb(0x60A5FA)
                                } else {
                                    rgba(0xFFFFFF40)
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
                    left_controls = left_controls.child(swatches);
                }

                if active_tool == AnnotationTool::Text || pending_text_pos.is_some() {
                    let mut fs_bar = div().flex().items_center().gap(px(4.0));
                    for &fs in &FONT_SIZE_PRESETS {
                        let is_sel = (active_font_size - fs).abs() < 0.5;
                        fs_bar = fs_bar.child(
                            div()
                                .id(("cap-fs", fs as usize))
                                .px(px(6.0))
                                .h(px(22.0))
                                .rounded(px(5.0))
                                .bg(if is_sel {
                                    rgba(0xFFFFFF2E).into()
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(rgba(0xFFFFFF1F)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.5))
                                .text_color(rgb(0xE5E7EB))
                                .cursor_pointer()
                                .on_click(cx.listener(move |v, _, window, cx| {
                                    let typing = v.session.update(cx, |s, cx| {
                                        s.active_font_size = fs;
                                        cx.notify();
                                        s.pending_text_pos.is_some()
                                    });
                                    if typing {
                                        v.sync_inline_text_style(window, cx);
                                        v.text_input.update(cx, |ti, cx| {
                                            ti.focus_handle(cx).focus(window, cx);
                                        });
                                    }
                                }))
                                .child(format!("{}", fs as u32)),
                        );
                    }
                    fs_bar = fs_bar.child(
                        div()
                            .px(px(6.0))
                            .h(px(20.0))
                            .rounded(px(5.0))
                            .bg(rgba(0xFFFFFF14))
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .text_color(rgb(0x93C5FD))
                            .child(format!("{} px", active_font_size.round() as u32)),
                    );
                    left_controls = left_controls.child(fs_bar);
                } else if active_tool.uses_stroke() {
                    let mut strokes = div().flex().items_center().gap(px(4.0));
                    for &w in &STROKE_WIDTH_PRESETS {
                        let is_sel = (active_stroke - w).abs() < 0.1;
                        let dot = (w * 1.9).clamp(6.0, 14.0);
                        strokes = strokes.child(
                            div()
                                .id(("cap-stroke", w as usize))
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(5.0))
                                .bg(if is_sel {
                                    rgba(0xFFFFFF2E).into()
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(rgba(0xFFFFFF1F)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.session.update(cx, |s, cx| {
                                        s.active_stroke = w;
                                        cx.notify();
                                    });
                                    v.coordinator.update(cx, |c, _| c.last_stroke_width = w);
                                }))
                                .child(
                                    div()
                                        .w(px(dot))
                                        .h(px(dot))
                                        .rounded(px(dot * 0.5))
                                        .bg(rgb(0xE5E7EB)),
                                ),
                        );
                    }
                    strokes = strokes.child(
                        div()
                            .px(px(6.0))
                            .h(px(20.0))
                            .rounded(px(5.0))
                            .bg(rgba(0xFFFFFF14))
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .text_color(rgb(0x93C5FD))
                            .child(format!("{} px", active_stroke.round() as u32)),
                    );
                    left_controls = left_controls.child(strokes);
                }

                let edit_ops = div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        action_btn(
                            "cap-undo",
                            Icon::Undo,
                            if can_undo { 0xE5E7EB } else { 0x6B7280 },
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
                        action_btn(
                            "cap-redo",
                            Icon::Redo,
                            if can_redo { 0xE5E7EB } else { 0x6B7280 },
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
                        action_btn(
                            "cap-del",
                            Icon::Trash,
                            if has_selected_ann { 0xF87171 } else { 0x6B7280 },
                            TextKey::CaptureActionDelete,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.session.update(cx, |s, cx| {
                                s.annotations.delete_selected();
                                cx.notify();
                            });
                        })),
                    );

                style_row = style_row.child(left_controls).child(edit_ops);
                toolbar = toolbar.child(style_row);
            }

            root = root.child(toolbar);

            // 5b. Real floating Dropdown List anchored directly to the open tool group slot
            if let Some(open_group) = open_tool_dropdown
                && open_group.has_dropdown()
            {
                let sub_tools = open_group.tools();
                let menu_w = 156.0f32;
                let menu_h = (sub_tools.len() as f32) * 34.0 + 10.0;
                let menu_x = (tb_x + slot_offsets[open_group.index()])
                    .clamp(8.0, (win_w - menu_w - 8.0).max(8.0));
                let menu_y = if tb_y + tb_h + 6.0 + menu_h <= win_h - 6.0 {
                    tb_y + tb_h + 6.0
                } else {
                    (tb_y - menu_h - 6.0).max(6.0)
                };

                let mut dropdown = div()
                    .id("cap-tool-dropdown")
                    .absolute()
                    .left(px(menu_x))
                    .top(px(menu_y))
                    .w(px(menu_w))
                    .rounded(px(10.0))
                    .bg(rgba(0x161B26FA))
                    .border_1()
                    .border_color(rgba(0xFFFFFF2E))
                    .shadow(dark_tokens.popover_shadow())
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

                for &sub_tool in sub_tools {
                    let is_selected = annot_mode && active_tool == sub_tool;
                    let sub_ic = tool_icon(sub_tool);
                    let sub_lbl = t(locale, tool_label_key(sub_tool));
                    dropdown = dropdown.child(
                        div()
                            .id(("cap-dd-item", sub_tool as u8 as usize))
                            .h(px(32.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(if is_selected {
                                rgba(0x2563EB33)
                            } else {
                                gpui::transparent_black().into()
                            })
                            .hover(|s| {
                                s.bg(if is_selected {
                                    rgba(0x2563EB44)
                                } else {
                                    rgba(0xFFFFFF1A)
                                })
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.select_tool(sub_tool, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(icon(
                                        sub_ic,
                                        14.0,
                                        if is_selected {
                                            rgb(0x60A5FA).into()
                                        } else {
                                            rgb(0xD1D5DB).into()
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(if is_selected {
                                                gpui::FontWeight::MEDIUM
                                            } else {
                                                gpui::FontWeight::NORMAL
                                            })
                                            .text_color(rgb(0xF9FAFB))
                                            .child(sub_lbl),
                                    ),
                            )
                            .when(is_selected, |el| {
                                el.child(icon(Icon::Check, 13.0, rgb(0x60A5FA).into()))
                            }),
                    );
                }

                root = root.child(dropdown);
            }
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
