#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AnnotationTool {
    #[default]
    Select,
    Rect,
    Ellipse,
    Spotlight,
    Arrow,
    Line,
    Polyline,
    Magnifier,
    Brush,
    Highlighter,
    Text,
    Blur,
    Mosaic,
    SolidRedact,
    Counter,
    Eraser,
}

/// PixPin-style grouped annotation toolbar slots.
/// Multi-tool groups (`Shapes`, `Draw`, `Lines`, `Redact`) expose a real floating dropdown list
/// and remember the user's last-chosen tool inside each group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnnotationToolGroup {
    Select,
    Shapes,
    Draw,
    Lines,
    Text,
    Redact,
    Counter,
    Eraser,
}

impl AnnotationToolGroup {
    pub const ALL: &'static [Self] = &[
        Self::Select,
        Self::Shapes,
        Self::Draw,
        Self::Lines,
        Self::Text,
        Self::Redact,
        Self::Counter,
        Self::Eraser,
    ];

    pub const fn tools(self) -> &'static [AnnotationTool] {
        match self {
            Self::Select => &[AnnotationTool::Select],
            Self::Shapes => &[
                AnnotationTool::Rect,
                AnnotationTool::Ellipse,
                AnnotationTool::Spotlight,
            ],
            Self::Draw => &[AnnotationTool::Brush, AnnotationTool::Highlighter],
            Self::Lines => &[
                AnnotationTool::Arrow,
                AnnotationTool::Line,
                AnnotationTool::Polyline,
                AnnotationTool::Magnifier,
            ],
            Self::Text => &[AnnotationTool::Text],
            Self::Redact => &[
                AnnotationTool::Mosaic,
                AnnotationTool::Blur,
                AnnotationTool::SolidRedact,
            ],
            Self::Counter => &[AnnotationTool::Counter],
            Self::Eraser => &[AnnotationTool::Eraser],
        }
    }

    pub const fn default_tool(self) -> AnnotationTool {
        self.tools()[0]
    }

    pub const fn has_dropdown(self) -> bool {
        self.tools().len() > 1
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Select => 0,
            Self::Shapes => 1,
            Self::Draw => 2,
            Self::Lines => 3,
            Self::Text => 4,
            Self::Redact => 5,
            Self::Counter => 6,
            Self::Eraser => 7,
        }
    }
}

impl AnnotationTool {
    pub const ALL: &'static [Self] = &[
        Self::Select,
        Self::Rect,
        Self::Ellipse,
        Self::Spotlight,
        Self::Arrow,
        Self::Line,
        Self::Polyline,
        Self::Magnifier,
        Self::Brush,
        Self::Highlighter,
        Self::Text,
        Self::Blur,
        Self::Mosaic,
        Self::SolidRedact,
        Self::Counter,
        Self::Eraser,
    ];

    pub const fn group(self) -> AnnotationToolGroup {
        match self {
            Self::Select => AnnotationToolGroup::Select,
            Self::Rect | Self::Ellipse | Self::Spotlight => AnnotationToolGroup::Shapes,
            Self::Brush | Self::Highlighter => AnnotationToolGroup::Draw,
            Self::Arrow | Self::Line | Self::Polyline | Self::Magnifier => {
                AnnotationToolGroup::Lines
            }
            Self::Text => AnnotationToolGroup::Text,
            Self::Mosaic | Self::Blur | Self::SolidRedact => AnnotationToolGroup::Redact,
            Self::Counter => AnnotationToolGroup::Counter,
            Self::Eraser => AnnotationToolGroup::Eraser,
        }
    }

    pub const fn uses_color(self) -> bool {
        !matches!(
            self,
            Self::Select | Self::Blur | Self::Mosaic | Self::Eraser
        )
    }

    pub const fn uses_stroke(self) -> bool {
        !matches!(self, Self::Select)
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Select => 0,
            Self::Rect => 1,
            Self::Ellipse => 2,
            Self::Spotlight => 3,
            Self::Arrow => 4,
            Self::Line => 5,
            Self::Polyline => 6,
            Self::Magnifier => 7,
            Self::Brush => 8,
            Self::Highlighter => 9,
            Self::Text => 10,
            Self::Blur => 11,
            Self::Mosaic => 12,
            Self::SolidRedact => 13,
            Self::Counter => 14,
            Self::Eraser => 15,
        }
    }

    pub const fn size_range(self) -> (f32, f32) {
        match self {
            Self::Text => (12.0, 72.0),
            Self::Magnifier => (2.0, 4.0),
            _ => (1.0, 24.0),
        }
    }

    pub const fn size_step(self) -> f32 {
        match self {
            Self::Text => 2.0,
            Self::Magnifier => 1.0,
            _ => 1.0,
        }
    }

    pub fn format_size(self, value: f32) -> String {
        match self {
            Self::Magnifier => format!("{}×", value.round().clamp(2.0, 4.0) as u32),
            _ => format!("{}px", value.round().max(1.0) as u32),
        }
    }
}

/// Independent per-tool remembered logical size/thickness/font-size/zoom across all 16 tools.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSizeMemory {
    values: [f32; 16],
}

impl ToolSizeMemory {
    pub fn new(initial_stroke: f32) -> Self {
        let base = initial_stroke.clamp(1.0, 24.0);
        let mut values = [base; 16];
        values[AnnotationTool::Spotlight.index()] = base.min(3.0);
        values[AnnotationTool::Magnifier.index()] = 2.0;
        values[AnnotationTool::Highlighter.index()] = base.clamp(6.0, 24.0);
        values[AnnotationTool::Text.index()] = 22.0;
        values[AnnotationTool::Blur.index()] = 6.0;
        values[AnnotationTool::Mosaic.index()] = 6.0;
        values[AnnotationTool::Eraser.index()] = 8.0;
        Self { values }
    }

    pub fn get(&self, tool: AnnotationTool) -> f32 {
        self.values[tool.index()]
    }

    pub fn set(&mut self, tool: AnnotationTool, value: f32) -> f32 {
        let (min_v, max_v) = tool.size_range();
        let clamped = value.clamp(min_v, max_v);
        self.values[tool.index()] = clamped;
        clamped
    }

    pub fn adjust(&mut self, tool: AnnotationTool, step: i32) -> Option<f32> {
        if step == 0 || !tool.uses_stroke() {
            return None;
        }
        let cur = self.get(tool);
        let next = self.set(tool, cur + (step as f32) * tool.size_step());
        if (next - cur).abs() < 0.01 {
            None
        } else {
            Some(next)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl RgbaColor {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn to_u32_rgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }
}

pub const DEFAULT_PALETTE: [RgbaColor; 8] = [
    RgbaColor::rgb(0xEF, 0x44, 0x44), // Red
    RgbaColor::rgb(0xF9, 0x73, 0x16), // Orange
    RgbaColor::rgb(0xFA, 0xCC, 0x15), // Yellow
    RgbaColor::rgb(0x22, 0xC5, 0x5E), // Green
    RgbaColor::rgb(0x3B, 0x82, 0xF6), // Blue
    RgbaColor::rgb(0xA8, 0x55, 0xF7), // Purple
    RgbaColor::rgb(0xFF, 0xFF, 0xFF), // White
    RgbaColor::rgb(0x11, 0x18, 0x27), // Dark Ink
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnnotationId(pub u64);

#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationKind {
    Rect {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        filled: bool,
    },
    Ellipse {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        filled: bool,
    },
    /// PixPin-style spotlight callout: dims everything outside spotlight regions.
    Spotlight {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        ellipse: bool,
    },
    Arrow {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    Line {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    /// Multi-segment broken line / polyline (`📈` in PixPin).
    Polyline {
        points: Vec<(f32, f32)>,
    },
    /// Zoomed circular loupe magnifying underlying screenshot pixels (`🔍` in PixPin).
    Magnifier {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        zoom: f32,
    },
    Brush {
        points: Vec<(f32, f32)>,
    },
    Highlighter {
        points: Vec<(f32, f32)>,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        font_size: f32,
    },
    /// Smooth separable Gaussian blur (`💧` in PixPin).
    Blur {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: u32,
    },
    Mosaic {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        block_size: u32,
    },
    /// Freehand brush-painted pixelated mosaic covering arbitrary paths.
    MosaicStroke {
        points: Vec<(f32, f32)>,
        brush_width: f32,
        block_size: u32,
    },
    /// Irreversible opaque solid-color redaction for sensitive information (`G03`).
    SolidRedact {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    Counter {
        x: f32,
        y: f32,
        number: u32,
        radius: f32,
    },
}

/// Lossless annotation primitive stored strictly in **original image pixel coordinates** (`G03`).
#[derive(Debug, Clone, PartialEq)]
pub struct AnnotationItem {
    pub id: AnnotationId,
    pub color: RgbaColor,
    pub stroke_width: f32,
    pub kind: AnnotationKind,
}

impl AnnotationItem {
    pub fn bounding_box(&self) -> (f32, f32, f32, f32) {
        let pad = (self.stroke_width * 0.5).max(3.0);
        match &self.kind {
            AnnotationKind::Rect { x0, y0, x1, y1, .. }
            | AnnotationKind::Ellipse { x0, y0, x1, y1, .. }
            | AnnotationKind::Spotlight { x0, y0, x1, y1, .. }
            | AnnotationKind::Arrow { x0, y0, x1, y1 }
            | AnnotationKind::Line { x0, y0, x1, y1 }
            | AnnotationKind::Magnifier { x0, y0, x1, y1, .. }
            | AnnotationKind::Blur { x0, y0, x1, y1, .. }
            | AnnotationKind::Mosaic { x0, y0, x1, y1, .. }
            | AnnotationKind::SolidRedact { x0, y0, x1, y1 } => (
                x0.min(*x1) - pad,
                y0.min(*y1) - pad,
                x0.max(*x1) + pad,
                y0.max(*y1) + pad,
            ),
            AnnotationKind::Polyline { points }
            | AnnotationKind::Brush { points }
            | AnnotationKind::Highlighter { points } => {
                let Some(&(fx, fy)) = points.first() else {
                    return (0.0, 0.0, 0.0, 0.0);
                };
                let (mut min_x, mut min_y, mut max_x, mut max_y) = (fx, fy, fx, fy);
                for &(px, py) in points.iter().skip(1) {
                    min_x = min_x.min(px);
                    min_y = min_y.min(py);
                    max_x = max_x.max(px);
                    max_y = max_y.max(py);
                }
                let p = pad * 2.0;
                (min_x - p, min_y - p, max_x + p, max_y + p)
            }
            AnnotationKind::MosaicStroke {
                points,
                brush_width,
                ..
            } => {
                let Some(&(fx, fy)) = points.first() else {
                    return (0.0, 0.0, 0.0, 0.0);
                };
                let (mut min_x, mut min_y, mut max_x, mut max_y) = (fx, fy, fx, fy);
                for &(px, py) in points.iter().skip(1) {
                    min_x = min_x.min(px);
                    min_y = min_y.min(py);
                    max_x = max_x.max(px);
                    max_y = max_y.max(py);
                }
                let p = (*brush_width * 0.5).max(pad);
                (min_x - p, min_y - p, max_x + p, max_y + p)
            }
            AnnotationKind::Text {
                x,
                text,
                font_size,
                y,
            } => {
                let est_w = text
                    .lines()
                    .map(|line| {
                        line.chars()
                            .map(|c| if c.is_ascii() { 0.62 } else { 1.05 })
                            .sum::<f32>()
                            * *font_size
                    })
                    .fold(*font_size * 1.5, f32::max);
                let lines = text.lines().count().max(1) as f32;
                let est_h = *font_size * 1.35 * lines;
                (*x - 2.0, *y - 2.0, *x + est_w + 6.0, *y + est_h + 4.0)
            }
            AnnotationKind::Counter { x, y, radius, .. } => {
                (*x - *radius, *y - *radius, *x + *radius, *y + *radius)
            }
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match &mut self.kind {
            AnnotationKind::Rect { x0, y0, x1, y1, .. }
            | AnnotationKind::Ellipse { x0, y0, x1, y1, .. }
            | AnnotationKind::Spotlight { x0, y0, x1, y1, .. }
            | AnnotationKind::Arrow { x0, y0, x1, y1 }
            | AnnotationKind::Line { x0, y0, x1, y1 }
            | AnnotationKind::Magnifier { x0, y0, x1, y1, .. }
            | AnnotationKind::Blur { x0, y0, x1, y1, .. }
            | AnnotationKind::Mosaic { x0, y0, x1, y1, .. }
            | AnnotationKind::SolidRedact { x0, y0, x1, y1 } => {
                *x0 += dx;
                *y0 += dy;
                *x1 += dx;
                *y1 += dy;
            }
            AnnotationKind::Polyline { points }
            | AnnotationKind::Brush { points }
            | AnnotationKind::Highlighter { points }
            | AnnotationKind::MosaicStroke { points, .. } => {
                for p in points {
                    p.0 += dx;
                    p.1 += dy;
                }
            }
            AnnotationKind::Text { x, y, .. } | AnnotationKind::Counter { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
        }
    }

    pub fn hit_test(&self, px: f32, py: f32, tolerance: f32) -> bool {
        let hit_tol = (self.stroke_width * 0.5 + tolerance).max(4.0);
        match &self.kind {
            AnnotationKind::Rect {
                x0,
                y0,
                x1,
                y1,
                filled: false,
            } => {
                let lx = x0.min(*x1);
                let rx = x0.max(*x1);
                let ty = y0.min(*y1);
                let by = y0.max(*y1);
                let in_outer = px >= lx - hit_tol
                    && px <= rx + hit_tol
                    && py >= ty - hit_tol
                    && py <= by + hit_tol;
                let in_inner = px > lx + hit_tol
                    && px < rx - hit_tol
                    && py > ty + hit_tol
                    && py < by - hit_tol;
                in_outer && !in_inner
            }
            AnnotationKind::Ellipse {
                x0,
                y0,
                x1,
                y1,
                filled: false,
            } => {
                let cx = (*x0 + *x1) * 0.5;
                let cy = (*y0 + *y1) * 0.5;
                let rx = ((x1 - x0).abs() * 0.5).max(1.0);
                let ry = ((y1 - y0).abs() * 0.5).max(1.0);
                let dx = px - cx;
                let dy = py - cy;
                let out_d = (dx / (rx + hit_tol)).powi(2) + (dy / (ry + hit_tol)).powi(2);
                let in_rx = (rx - hit_tol).max(0.5);
                let in_ry = (ry - hit_tol).max(0.5);
                let in_d = if rx > hit_tol && ry > hit_tol {
                    (dx / in_rx).powi(2) + (dy / in_ry).powi(2)
                } else {
                    2.0
                };
                out_d <= 1.0 && in_d >= 1.0
            }
            AnnotationKind::Line { x0, y0, x1, y1 } | AnnotationKind::Arrow { x0, y0, x1, y1 } => {
                point_to_segment_dist(px, py, *x0, *y0, *x1, *y1) <= hit_tol
            }
            AnnotationKind::Polyline { points }
            | AnnotationKind::Brush { points }
            | AnnotationKind::Highlighter { points } => {
                let tol = if matches!(self.kind, AnnotationKind::Highlighter { .. }) {
                    (self.stroke_width * 1.8 + tolerance).max(10.0)
                } else {
                    hit_tol
                };
                if points.len() == 1 {
                    let dx = px - points[0].0;
                    let dy = py - points[0].1;
                    (dx * dx + dy * dy).sqrt() <= tol
                } else {
                    points.windows(2).any(|w| {
                        point_to_segment_dist(px, py, w[0].0, w[0].1, w[1].0, w[1].1) <= tol
                    })
                }
            }
            AnnotationKind::MosaicStroke {
                points,
                brush_width,
                ..
            } => {
                let tol = (*brush_width * 0.5 + tolerance).max(6.0);
                if points.len() == 1 {
                    let dx = px - points[0].0;
                    let dy = py - points[0].1;
                    (dx * dx + dy * dy).sqrt() <= tol
                } else {
                    points.windows(2).any(|w| {
                        point_to_segment_dist(px, py, w[0].0, w[0].1, w[1].0, w[1].1) <= tol
                    })
                }
            }
            AnnotationKind::Counter { x, y, radius, .. } => {
                let dx = px - *x;
                let dy = py - *y;
                (dx * dx + dy * dy).sqrt() <= *radius + tolerance
            }
            _ => {
                let (min_x, min_y, max_x, max_y) = self.bounding_box();
                px >= min_x - tolerance
                    && px <= max_x + tolerance
                    && py >= min_y - tolerance
                    && py <= max_y + tolerance
            }
        }
    }
}

fn point_to_segment_dist(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-6 {
        return ((px - x0).powi(2) + (py - y0).powi(2)).sqrt();
    }
    let t = (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = x0 + t * dx;
    let proj_y = y0 + t * dy;
    ((px - proj_x).powi(2) + (py - proj_y).powi(2)).sqrt()
}

const MAX_UNDO_STEPS: usize = 64;

/// Interactive drag handle on a selected annotation (corners for box shapes, endpoints for lines/arrows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationHandle {
    NorthWest,
    NorthEast,
    SouthWest,
    SouthEast,
    Start,
    End,
}

impl AnnotationItem {
    /// Returns draggable resize handle positions in original physical pixel coordinates.
    pub fn resize_handles(&self) -> Vec<(AnnotationHandle, f32, f32)> {
        match &self.kind {
            AnnotationKind::Arrow { x0, y0, x1, y1 } | AnnotationKind::Line { x0, y0, x1, y1 } => {
                vec![
                    (AnnotationHandle::Start, *x0, *y0),
                    (AnnotationHandle::End, *x1, *y1),
                ]
            }
            AnnotationKind::Rect { x0, y0, x1, y1, .. }
            | AnnotationKind::Ellipse { x0, y0, x1, y1, .. }
            | AnnotationKind::Mosaic { x0, y0, x1, y1, .. }
            | AnnotationKind::Blur { x0, y0, x1, y1, .. }
            | AnnotationKind::SolidRedact { x0, y0, x1, y1 }
            | AnnotationKind::Spotlight { x0, y0, x1, y1, .. }
            | AnnotationKind::Magnifier { x0, y0, x1, y1, .. } => {
                let lx = x0.min(*x1);
                let rx = x0.max(*x1);
                let ty = y0.min(*y1);
                let by = y0.max(*y1);
                vec![
                    (AnnotationHandle::NorthWest, lx, ty),
                    (AnnotationHandle::NorthEast, rx, ty),
                    (AnnotationHandle::SouthWest, lx, by),
                    (AnnotationHandle::SouthEast, rx, by),
                ]
            }
            _ => Vec::new(),
        }
    }

    /// Moves a single corner or endpoint handle of this annotation to `(px, py)`.
    pub fn resize_handle(&mut self, handle: AnnotationHandle, px: f32, py: f32) -> bool {
        const MIN_BOX: f32 = 8.0;
        let apply_box = |x0: &mut f32, y0: &mut f32, x1: &mut f32, y1: &mut f32| -> bool {
            let mut lx = (*x0).min(*x1);
            let mut rx = (*x0).max(*x1);
            let mut ty = (*y0).min(*y1);
            let mut by = (*y0).max(*y1);
            match handle {
                AnnotationHandle::NorthWest => {
                    lx = px.min(rx - MIN_BOX);
                    ty = py.min(by - MIN_BOX);
                }
                AnnotationHandle::NorthEast => {
                    rx = px.max(lx + MIN_BOX);
                    ty = py.min(by - MIN_BOX);
                }
                AnnotationHandle::SouthWest => {
                    lx = px.min(rx - MIN_BOX);
                    by = py.max(ty + MIN_BOX);
                }
                AnnotationHandle::SouthEast => {
                    rx = px.max(lx + MIN_BOX);
                    by = py.max(ty + MIN_BOX);
                }
                AnnotationHandle::Start | AnnotationHandle::End => return false,
            }
            *x0 = lx;
            *y0 = ty;
            *x1 = rx;
            *y1 = by;
            true
        };

        match &mut self.kind {
            AnnotationKind::Arrow { x0, y0, x1, y1 } | AnnotationKind::Line { x0, y0, x1, y1 } => {
                match handle {
                    AnnotationHandle::Start => {
                        *x0 = px;
                        *y0 = py;
                        true
                    }
                    AnnotationHandle::End => {
                        *x1 = px;
                        *y1 = py;
                        true
                    }
                    _ => false,
                }
            }
            AnnotationKind::Rect { x0, y0, x1, y1, .. }
            | AnnotationKind::Ellipse { x0, y0, x1, y1, .. }
            | AnnotationKind::Mosaic { x0, y0, x1, y1, .. }
            | AnnotationKind::Blur { x0, y0, x1, y1, .. }
            | AnnotationKind::SolidRedact { x0, y0, x1, y1 }
            | AnnotationKind::Spotlight { x0, y0, x1, y1, .. }
            | AnnotationKind::Magnifier { x0, y0, x1, y1, .. } => apply_box(x0, y0, x1, y1),
            _ => false,
        }
    }
}

/// Summary of an annotation size/thickness/zoom adjustment for cursor HUD feedback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdjustedAnnotationSize {
    pub label_value: String,
    pub color: RgbaColor,
    pub is_zoom: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AnnotationDocument {
    pub items: Vec<AnnotationItem>,
    pub selected_id: Option<AnnotationId>,
    undo_stack: Vec<Vec<AnnotationItem>>,
    redo_stack: Vec<Vec<AnnotationItem>>,
    next_id: u64,
    next_counter: u32,
}

impl AnnotationDocument {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            selected_id: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id: 1,
            next_counter: 1,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn next_counter_value(&self) -> u32 {
        self.next_counter.max(1)
    }

    pub fn allocate_id(&mut self) -> AnnotationId {
        let id = AnnotationId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    pub fn checkpoint(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.items.clone());
        self.redo_stack.clear();
    }

    pub fn add_item(
        &mut self,
        color: RgbaColor,
        stroke_width: f32,
        kind: AnnotationKind,
    ) -> AnnotationId {
        self.checkpoint();
        self.add_item_without_checkpoint(color, stroke_width, kind)
    }

    pub fn add_item_without_checkpoint(
        &mut self,
        color: RgbaColor,
        stroke_width: f32,
        kind: AnnotationKind,
    ) -> AnnotationId {
        let id = self.allocate_id();
        if let AnnotationKind::Counter { number, .. } = &kind {
            self.next_counter = self.next_counter.max(number.saturating_add(1));
        }
        self.items.push(AnnotationItem {
            id,
            color,
            stroke_width,
            kind,
        });
        self.selected_id = Some(id);
        id
    }

    pub fn remove_by_id(&mut self, id: AnnotationId) -> bool {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        self.checkpoint();
        self.items.remove(pos);
        if self.selected_id == Some(id) {
            self.selected_id = None;
        }
        self.recompute_next_counter();
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.items, prev);
        self.redo_stack.push(cur);
        self.selected_id = None;
        self.recompute_next_counter();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.items, next);
        self.undo_stack.push(cur);
        self.selected_id = None;
        self.recompute_next_counter();
        true
    }

    pub fn hit_test_topmost(&self, px: f32, py: f32, tolerance: f32) -> Option<AnnotationId> {
        self.items
            .iter()
            .rev()
            .find(|item| item.hit_test(px, py, tolerance))
            .map(|item| item.id)
    }

    pub fn select_at(&mut self, px: f32, py: f32, tolerance: f32) -> Option<AnnotationId> {
        let hit = self.hit_test_topmost(px, py, tolerance);
        self.selected_id = hit;
        hit
    }

    /// Erases the topmost annotation intersecting `(px, py)` (PixPin Eraser tool).
    /// Records at most one undo checkpoint per continuous eraser drag stroke (`checkpoint_needed`).
    pub fn erase_at(
        &mut self,
        px: f32,
        py: f32,
        tolerance: f32,
        checkpoint_needed: &mut bool,
    ) -> bool {
        let Some(pos) = self
            .items
            .iter()
            .rposition(|item| item.hit_test(px, py, tolerance))
        else {
            return false;
        };
        if *checkpoint_needed {
            self.checkpoint();
            *checkpoint_needed = false;
        }
        let removed = self.items.remove(pos);
        if self.selected_id == Some(removed.id) {
            self.selected_id = None;
        }
        self.recompute_next_counter();
        true
    }

    pub fn move_selected(&mut self, dx: f32, dy: f32) -> bool {
        let Some(id) = self.selected_id else {
            return false;
        };
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.translate(dx, dy);
            return true;
        }
        false
    }

    pub fn selected_handles(&self) -> Vec<(AnnotationHandle, f32, f32)> {
        let Some(id) = self.selected_id else {
            return Vec::new();
        };
        self.items
            .iter()
            .find(|i| i.id == id)
            .map(AnnotationItem::resize_handles)
            .unwrap_or_default()
    }

    pub fn hit_test_selected_handle(
        &self,
        px: f32,
        py: f32,
        radius: f32,
    ) -> Option<AnnotationHandle> {
        let r = radius.max(6.0);
        for (handle, hx, hy) in self.selected_handles() {
            if ((px - hx).powi(2) + (py - hy).powi(2)).sqrt() <= r {
                return Some(handle);
            }
        }
        None
    }

    pub fn resize_selected_handle(&mut self, handle: AnnotationHandle, px: f32, py: f32) -> bool {
        let Some(id) = self.selected_id else {
            return false;
        };
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            return item.resize_handle(handle, px, py);
        }
        false
    }

    pub fn text_item_at(
        &self,
        px: f32,
        py: f32,
        tolerance: f32,
    ) -> Option<(AnnotationId, f32, f32, String, RgbaColor, f32)> {
        self.items.iter().rev().find_map(|item| {
            if let AnnotationKind::Text {
                x,
                y,
                text,
                font_size,
            } = &item.kind
                && item.hit_test(px, py, tolerance)
            {
                Some((item.id, *x, *y, text.clone(), item.color, *font_size))
            } else {
                None
            }
        })
    }

    /// Updates an existing `AnnotationKind::Text` annotation in place with undo support.
    /// If `text` trims to empty, removes the annotation cleanly (matching PixPin behavior).
    pub fn update_text_item(
        &mut self,
        id: AnnotationId,
        text: String,
        color: RgbaColor,
        font_size: f32,
    ) -> bool {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.checkpoint();
            self.items.remove(pos);
            if self.selected_id == Some(id) {
                self.selected_id = None;
            }
            return true;
        }
        let clamped_fs = font_size.clamp(12.0, 96.0);
        let unchanged = matches!(
            &self.items[pos].kind,
            AnnotationKind::Text { text: cur, font_size: cur_fs, .. }
                if cur == trimmed && (*cur_fs - clamped_fs).abs() < 0.01 && self.items[pos].color == color
        );
        if unchanged {
            self.selected_id = Some(id);
            return false;
        }
        self.checkpoint();
        let item = &mut self.items[pos];
        item.color = color;
        if let AnnotationKind::Text {
            text: dst,
            font_size: dst_fs,
            ..
        } = &mut item.kind
        {
            *dst = trimmed.to_string();
            *dst_fs = clamped_fs;
        }
        self.selected_id = Some(id);
        true
    }

    /// Adjusts the thickness/size/intensity/font-size/zoom of any specific annotation `id`
    /// directly (supporting hover-over-element wheel adjustment without prior selection).
    /// `scale_x` maps logical UI steps cleanly onto physical image pixel coordinates.
    pub fn adjust_item_size(
        &mut self,
        id: AnnotationId,
        step: i32,
        scale_x: f32,
    ) -> Option<AdjustedAnnotationSize> {
        if step == 0 {
            return None;
        }
        let scale = scale_x.max(0.5);
        let item = self.items.iter_mut().find(|i| i.id == id)?;
        let s = step as f32;
        let color = item.color;
        match &mut item.kind {
            AnnotationKind::Text { font_size, .. } => {
                let next = (*font_size + s * 2.0 * scale).clamp(12.0 * scale, 96.0 * scale);
                if (next - *font_size).abs() < 0.01 {
                    return None;
                }
                *font_size = next;
                Some(AdjustedAnnotationSize {
                    label_value: format!("{}px", (next / scale).round().max(1.0) as u32),
                    color,
                    is_zoom: false,
                })
            }
            AnnotationKind::Counter { radius, .. } => {
                let next_r = (*radius + s * 2.0 * scale).clamp(10.0 * scale, 40.0 * scale);
                let next_w = (item.stroke_width + s * scale).clamp(1.0 * scale, 24.0 * scale);
                if (next_r - *radius).abs() < 0.01 && (next_w - item.stroke_width).abs() < 0.01 {
                    return None;
                }
                *radius = next_r;
                item.stroke_width = next_w;
                Some(AdjustedAnnotationSize {
                    label_value: format!("{}px", (next_r / scale).round().max(1.0) as u32),
                    color,
                    is_zoom: false,
                })
            }
            AnnotationKind::Blur { radius, .. } => {
                let raw_delta = (s * 2.0 * scale).round() as i32;
                let delta = if raw_delta == 0 {
                    step.signum() * 2
                } else {
                    raw_delta
                };
                let min_r = (4.0 * scale).round().clamp(4.0, 48.0) as i32;
                let max_r = (36.0 * scale).round().clamp(min_r as f32, 48.0) as i32;
                let next_r = ((*radius as i32) + delta).clamp(min_r, max_r) as u32;
                let next_w = (item.stroke_width + s * scale).clamp(1.0 * scale, 24.0 * scale);
                if next_r == *radius && (next_w - item.stroke_width).abs() < 0.01 {
                    return None;
                }
                *radius = next_r;
                item.stroke_width = next_w;
                Some(AdjustedAnnotationSize {
                    label_value: format!("{}px", (next_r as f32 / scale).round().max(1.0) as u32),
                    color,
                    is_zoom: false,
                })
            }
            AnnotationKind::Mosaic { block_size, .. } => {
                let raw_delta = (s * 2.0 * scale).round() as i32;
                let delta = if raw_delta == 0 {
                    step.signum() * 2
                } else {
                    raw_delta
                };
                let min_b = (6.0 * scale).round().clamp(6.0, 64.0) as i32;
                let max_b = (38.0 * scale).round().clamp(min_b as f32, 64.0) as i32;
                let next_b = ((*block_size as i32) + delta).clamp(min_b, max_b) as u32;
                let next_w = (item.stroke_width + s * scale).clamp(1.0 * scale, 24.0 * scale);
                if next_b == *block_size && (next_w - item.stroke_width).abs() < 0.01 {
                    return None;
                }
                *block_size = next_b;
                item.stroke_width = next_w;
                Some(AdjustedAnnotationSize {
                    label_value: format!("{}px", (next_b as f32 / scale).round().max(1.0) as u32),
                    color,
                    is_zoom: false,
                })
            }
            AnnotationKind::MosaicStroke {
                brush_width,
                block_size,
                ..
            } => {
                let next_bw = (*brush_width + s * 4.0 * scale).clamp(12.0 * scale, 120.0 * scale);
                let raw_delta = (s * 2.0 * scale).round() as i32;
                let delta = if raw_delta == 0 {
                    step.signum() * 2
                } else {
                    raw_delta
                };
                let min_b = (6.0 * scale).round().clamp(6.0, 64.0) as i32;
                let max_b = (38.0 * scale).round().clamp(min_b as f32, 64.0) as i32;
                let next_b = ((*block_size as i32) + delta).clamp(min_b, max_b) as u32;
                let next_w = (item.stroke_width + s * scale).clamp(1.0 * scale, 24.0 * scale);
                if (next_bw - *brush_width).abs() < 0.01
                    && next_b == *block_size
                    && (next_w - item.stroke_width).abs() < 0.01
                {
                    return None;
                }
                *brush_width = next_bw;
                *block_size = next_b;
                item.stroke_width = next_w;
                Some(AdjustedAnnotationSize {
                    label_value: format!("{}px", (next_bw / scale).round().max(1.0) as u32),
                    color,
                    is_zoom: false,
                })
            }
            AnnotationKind::Magnifier { zoom, .. } => {
                let next_z = (*zoom + s).clamp(2.0, 4.0);
                if (next_z - *zoom).abs() < 0.01 {
                    return None;
                }
                *zoom = next_z;
                Some(AdjustedAnnotationSize {
                    label_value: format!("{}×", next_z.round() as u32),
                    color,
                    is_zoom: true,
                })
            }
            AnnotationKind::Rect {
                x0,
                y0,
                x1,
                y1,
                filled: true,
            }
            | AnnotationKind::Ellipse {
                x0,
                y0,
                x1,
                y1,
                filled: true,
            }
            | AnnotationKind::SolidRedact { x0, y0, x1, y1 } => {
                let cx = (*x0 + *x1) * 0.5;
                let cy = (*y0 + *y1) * 0.5;
                let half_w = ((*x1 - *x0).abs() * 0.5).max(1.0);
                let half_h = ((*y1 - *y0).abs() * 0.5).max(1.0);
                let factor = (1.0 + s * 0.06).clamp(0.5, 2.0);
                let min_half = 4.0 * scale;
                let next_hw = (half_w * factor).max(min_half);
                let next_hh = (half_h * factor).max(min_half);
                if (next_hw - half_w).abs() < 0.25 && (next_hh - half_h).abs() < 0.25 {
                    return None;
                }
                let sx = if *x1 >= *x0 { 1.0 } else { -1.0 };
                let sy = if *y1 >= *y0 { 1.0 } else { -1.0 };
                *x0 = cx - sx * next_hw;
                *x1 = cx + sx * next_hw;
                *y0 = cy - sy * next_hh;
                *y1 = cy + sy * next_hh;
                Some(AdjustedAnnotationSize {
                    label_value: format!(
                        "{}×{}",
                        ((next_hw * 2.0) / scale).round().max(1.0) as u32,
                        ((next_hh * 2.0) / scale).round().max(1.0) as u32
                    ),
                    color,
                    is_zoom: false,
                })
            }
            _ => {
                let next_w = (item.stroke_width + s * scale).clamp(1.0 * scale, 24.0 * scale);
                if (next_w - item.stroke_width).abs() < 0.01 {
                    return None;
                }
                item.stroke_width = next_w;
                Some(AdjustedAnnotationSize {
                    label_value: format!("{}px", (next_w / scale).round().max(1.0) as u32),
                    color,
                    is_zoom: false,
                })
            }
        }
    }

    pub fn set_selected_color(&mut self, color: RgbaColor) -> bool {
        let Some(id) = self.selected_id else {
            return false;
        };
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        if self.items[pos].color == color {
            return false;
        }
        self.checkpoint();
        self.items[pos].color = color;
        true
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(id) = self.selected_id else {
            return false;
        };
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            self.selected_id = None;
            return false;
        };
        self.checkpoint();
        self.items.remove(pos);
        self.selected_id = None;
        self.recompute_next_counter();
        true
    }

    pub fn clear(&mut self) {
        if !self.items.is_empty() {
            self.checkpoint();
            self.items.clear();
            self.selected_id = None;
            self.next_counter = 1;
        }
    }

    fn recompute_next_counter(&mut self) {
        let max_num = self
            .items
            .iter()
            .filter_map(|item| match item.kind {
                AnnotationKind::Counter { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        self.next_counter = max_num.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotation_undo_redo_move_delete_and_counter_sequencing() {
        let mut doc = AnnotationDocument::new();
        let c1 = doc.add_item(
            DEFAULT_PALETTE[0],
            2.0,
            AnnotationKind::Counter {
                x: 50.0,
                y: 60.0,
                number: doc.next_counter_value(),
                radius: 14.0,
            },
        );
        assert_eq!(doc.next_counter_value(), 2);

        let _r1 = doc.add_item(
            DEFAULT_PALETTE[4],
            3.0,
            AnnotationKind::Rect {
                x0: 10.0,
                y0: 10.0,
                x1: 120.0,
                y1: 80.0,
                filled: false,
            },
        );
        assert_eq!(doc.items.len(), 2);

        assert!(doc.undo());
        assert_eq!(doc.items.len(), 1);
        assert!(doc.redo());
        assert_eq!(doc.items.len(), 2);

        assert_eq!(doc.select_at(50.0, 60.0, 4.0), Some(c1));
        doc.checkpoint();
        assert!(doc.move_selected(15.0, -10.0));
        assert_eq!(doc.items[0].bounding_box().0, 51.0);

        assert!(doc.delete_selected());
        assert_eq!(doc.items.len(), 1);
        assert_eq!(doc.next_counter_value(), 1);
    }

    #[test]
    fn eraser_and_polyline_hit_testing_with_single_undo_stroke() {
        let mut doc = AnnotationDocument::new();
        doc.add_item(
            DEFAULT_PALETTE[0],
            4.0,
            AnnotationKind::Polyline {
                points: vec![(10.0, 10.0), (80.0, 10.0), (80.0, 90.0)],
            },
        );
        doc.add_item(
            DEFAULT_PALETTE[4],
            4.0,
            AnnotationKind::Blur {
                x0: 100.0,
                y0: 100.0,
                x1: 160.0,
                y1: 140.0,
                radius: 8,
            },
        );
        assert_eq!(doc.items.len(), 2);

        // One continuous drag erases both items under a single undo checkpoint
        let mut need_cp = true;
        assert!(doc.erase_at(80.0, 50.0, 6.0, &mut need_cp));
        assert!(!need_cp);
        assert!(doc.erase_at(130.0, 120.0, 6.0, &mut need_cp));
        assert!(doc.items.is_empty());

        // Single undo restores both erased items cleanly!
        assert!(doc.undo());
        assert_eq!(doc.items.len(), 2);
    }

    #[test]
    fn text_in_place_reedit_and_wheel_size_adjustments() {
        let mut doc = AnnotationDocument::new();
        let tid = doc.add_item(
            DEFAULT_PALETTE[0],
            3.0,
            AnnotationKind::Text {
                x: 40.0,
                y: 50.0,
                text: "你好世界".to_string(),
                font_size: 22.0,
            },
        );

        // CJK bounding box covers rightmost character (~4 * 22 * 1.05 = 92px wide)
        let hit = doc.text_item_at(120.0, 62.0, 4.0);
        assert_eq!(hit.as_ref().map(|h| h.0), Some(tid));

        // Update text, color, and font size in place with undo support
        assert!(doc.update_text_item(tid, "更新文字".to_string(), DEFAULT_PALETTE[4], 28.0));
        match &doc.items[0].kind {
            AnnotationKind::Text {
                text, font_size, ..
            } => {
                assert_eq!(text, "更新文字");
                assert_eq!(*font_size, 28.0);
            }
            other => panic!("expected Text, got {other:?}"),
        }
        assert_eq!(doc.items[0].color, DEFAULT_PALETTE[4]);

        // Wheel size adjustment works on selected Text, Blur, Mosaic, Counter, and Magnifier
        assert!(doc.adjust_item_size(tid, 2, 1.0).is_some());
        assert!(matches!(
            doc.items[0].kind,
            AnnotationKind::Text { font_size, .. } if (font_size - 32.0).abs() < 0.01
        ));

        // Undo restores original text cleanly
        assert!(doc.undo());
        assert!(matches!(
            &doc.items[0].kind,
            AnnotationKind::Text { text, font_size, .. }
                if text == "你好世界" && (*font_size - 22.0).abs() < 0.01
        ));

        // Clearing text deletes the item cleanly
        assert!(doc.update_text_item(tid, "   ".to_string(), DEFAULT_PALETTE[0], 22.0));
        assert!(doc.items.is_empty());

        // Test wheel adjust on Blur & Magnifier
        let bid = doc.add_item(
            DEFAULT_PALETTE[0],
            4.0,
            AnnotationKind::Blur {
                x0: 0.0,
                y0: 0.0,
                x1: 50.0,
                y1: 50.0,
                radius: 10,
            },
        );
        assert_eq!(doc.selected_id, Some(bid));
        assert!(doc.adjust_item_size(bid, 1, 1.0).is_some());
        assert!(matches!(
            doc.items[0].kind,
            AnnotationKind::Blur { radius: 12, .. }
        ));

        let mid = doc.add_item(
            DEFAULT_PALETTE[4],
            3.0,
            AnnotationKind::Magnifier {
                x0: 10.0,
                y0: 10.0,
                x1: 90.0,
                y1: 90.0,
                zoom: 2.0,
            },
        );
        assert_eq!(doc.selected_id, Some(mid));
        assert!(doc.adjust_item_size(mid, 1, 1.0).is_some());
        assert!(matches!(
            doc.items[1].kind,
            AnnotationKind::Magnifier { zoom, .. } if (zoom - 3.0).abs() < 0.01
        ));
    }

    #[test]
    fn tool_groups_partition_every_annotation_tool() {
        let mut seen = Vec::new();
        for &group in AnnotationToolGroup::ALL {
            assert!(!group.tools().is_empty());
            for &tool in group.tools() {
                assert_eq!(tool.group(), group);
                assert!(!seen.contains(&tool), "duplicate tool {tool:?}");
                seen.push(tool);
            }
        }
        assert_eq!(seen.len(), AnnotationTool::ALL.len());
        for &tool in AnnotationTool::ALL {
            assert!(seen.contains(&tool), "missing tool {tool:?} from groups");
        }
        assert!(AnnotationToolGroup::Shapes.has_dropdown());
        assert!(AnnotationToolGroup::Draw.has_dropdown());
        assert!(AnnotationToolGroup::Lines.has_dropdown());
        assert!(AnnotationToolGroup::Redact.has_dropdown());
        assert!(!AnnotationToolGroup::Select.has_dropdown());
        assert!(!AnnotationToolGroup::Eraser.has_dropdown());
    }

    #[test]
    fn hover_adjust_item_size_and_per_tool_size_memory() {
        let mut doc = AnnotationDocument::new();
        let arrow_id = doc.add_item(
            DEFAULT_PALETTE[0],
            6.0, // 3 logical px at 2x DPI
            AnnotationKind::Arrow {
                x0: 20.0,
                y0: 20.0,
                x1: 120.0,
                y1: 20.0,
            },
        );
        let filled_id = doc.add_item(
            DEFAULT_PALETTE[4],
            4.0,
            AnnotationKind::Rect {
                x0: 100.0,
                y0: 100.0,
                x1: 200.0,
                y1: 150.0,
                filled: true,
            },
        );
        // Clear selection to prove hover-adjust works without prior click/selection
        doc.selected_id = None;
        assert_eq!(doc.hit_test_topmost(70.0, 20.0, 8.0), Some(arrow_id));
        assert_eq!(doc.hit_test_topmost(150.0, 125.0, 8.0), Some(filled_id));

        // 2x HiDPI step increases physical stroke by 2.0 (1 logical px)
        let adj_arrow = doc
            .adjust_item_size(arrow_id, 1, 2.0)
            .expect("arrow adjusted");
        assert_eq!(adj_arrow.label_value, "4px");
        assert!((doc.items[0].stroke_width - 8.0).abs() < 0.01);

        // Filled shape scales uniformly around its center on wheel!
        let adj_filled = doc
            .adjust_item_size(filled_id, 1, 1.0)
            .expect("filled shape scaled");
        assert_eq!(adj_filled.label_value, "106×53");
        if let AnnotationKind::Rect { x0, y0, x1, y1, .. } = doc.items[1].kind {
            assert!(((x0 + x1) * 0.5 - 150.0).abs() < 0.01);
            assert!(((y0 + y1) * 0.5 - 125.0).abs() < 0.01);
            assert!((x1 - x0 - 106.0).abs() < 0.01);
        } else {
            panic!("expected Rect");
        }

        // Per-tool size memory remembers independent sizes per tool
        let mut mem = ToolSizeMemory::new(3.0);
        assert_eq!(mem.adjust(AnnotationTool::Arrow, 2), Some(5.0));
        assert_eq!(mem.get(AnnotationTool::Arrow), 5.0);
        assert_eq!(mem.get(AnnotationTool::Rect), 3.0);
        assert_eq!(mem.adjust(AnnotationTool::Text, 3), Some(28.0));
        assert_eq!(mem.adjust(AnnotationTool::Magnifier, 1), Some(3.0));
        assert_eq!(AnnotationTool::Magnifier.format_size(3.0), "3×");
    }

    #[test]
    fn annotation_handle_resize_updates_box_corners_and_arrow_endpoints() {
        let mut doc = AnnotationDocument::new();
        let rect_id = doc.add_item(
            DEFAULT_PALETTE[0],
            3.0,
            AnnotationKind::Rect {
                x0: 100.0,
                y0: 100.0,
                x1: 220.0,
                y1: 180.0,
                filled: false,
            },
        );
        assert_eq!(doc.selected_id, Some(rect_id));
        assert_eq!(doc.selected_handles().len(), 4);
        assert_eq!(
            doc.hit_test_selected_handle(220.0, 180.0, 10.0),
            Some(AnnotationHandle::SouthEast)
        );
        assert!(doc.resize_selected_handle(AnnotationHandle::SouthEast, 300.0, 260.0));
        if let AnnotationKind::Rect { x0, y0, x1, y1, .. } = doc.items[0].kind {
            assert_eq!((x0, y0, x1, y1), (100.0, 100.0, 300.0, 260.0));
        } else {
            panic!("expected Rect");
        }

        let arrow_id = doc.add_item(
            DEFAULT_PALETTE[1],
            3.0,
            AnnotationKind::Arrow {
                x0: 10.0,
                y0: 20.0,
                x1: 90.0,
                y1: 60.0,
            },
        );
        assert_eq!(doc.selected_id, Some(arrow_id));
        assert_eq!(
            doc.hit_test_selected_handle(12.0, 22.0, 10.0),
            Some(AnnotationHandle::Start)
        );
        assert!(doc.resize_selected_handle(AnnotationHandle::Start, 40.0, 50.0));
        if let AnnotationKind::Arrow { x0, y0, x1, y1 } = doc.items[1].kind {
            assert_eq!((x0, y0, x1, y1), (40.0, 50.0, 90.0, 60.0));
        } else {
            panic!("expected Arrow");
        }
    }
}
