use snipark_domain::{Point, Rect};

use crate::model::{PixelRect, WindowSnapRect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    None,
    Move,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
    NorthWest,
}

impl ResizeHandle {
    pub fn is_resize_edge_or_corner(self) -> bool {
        !matches!(self, Self::None | Self::Move)
    }
}

/// Multi-monitor selection geometry operating directly in unified OS **virtual physical pixel**
/// coordinates across all connected displays (supporting negative monitor coordinates, mixed DPIs,
/// and seamless cross-bezel drag, move, resize, and nudge).
#[derive(Debug, Clone)]
pub struct SelectionState {
    pub virtual_bounds: PixelRect,
    pub display_rects: Vec<PixelRect>,
    pub rect: Option<PixelRect>,
    pub hover_snap: Option<PixelRect>,
    pub active_handle: ResizeHandle,
    pub drag_origin: Option<(i32, i32)>,
    pub drag_initial_rect: Option<PixelRect>,
    pub aspect_locked: bool,
    pub locked_ratio: Option<f32>,
}

impl SelectionState {
    pub fn new(display_rects: Vec<PixelRect>) -> Self {
        let mut virtual_bounds = PixelRect::new(0, 0, 0, 0);
        for &r in &display_rects {
            virtual_bounds = virtual_bounds.union(r);
        }
        if virtual_bounds.is_empty() {
            virtual_bounds = PixelRect::new(0, 0, 1, 1);
        }
        Self {
            virtual_bounds,
            display_rects,
            rect: None,
            hover_snap: None,
            active_handle: ResizeHandle::None,
            drag_origin: None,
            drag_initial_rect: None,
            aspect_locked: false,
            locked_ratio: None,
        }
    }

    pub fn set_aspect_locked(&mut self, locked: bool) {
        self.aspect_locked = locked;
        self.locked_ratio = if locked {
            self.rect
                .filter(|r| r.width > 0 && r.height > 0)
                .map(|r| r.width as f32 / r.height as f32)
        } else {
            None
        };
    }

    pub fn select_display(&mut self, display_rect: PixelRect) {
        self.rect = Some(display_rect.clamp_within(self.virtual_bounds));
        self.hover_snap = None;
        if self.aspect_locked {
            self.locked_ratio = self
                .rect
                .filter(|r| r.width > 0 && r.height > 0)
                .map(|r| r.width as f32 / r.height as f32);
        }
    }

    pub fn select_all_displays(&mut self) {
        self.rect = Some(self.virtual_bounds);
        self.hover_snap = None;
        if self.aspect_locked {
            self.locked_ratio = self
                .rect
                .filter(|r| r.width > 0 && r.height > 0)
                .map(|r| r.width as f32 / r.height as f32);
        }
    }

    /// Selects `current_display` first; if `current_display` is already selected and multiple
    /// monitors exist, expands to span ALL monitors (`virtual_bounds`).
    pub fn toggle_display_or_all(&mut self, current_display: PixelRect) {
        let target = current_display.clamp_within(self.virtual_bounds);
        if self.display_rects.len() > 1 && self.rect == Some(target) {
            self.select_all_displays();
        } else {
            self.select_display(target);
        }
    }

    pub fn begin_new_or_adjust(&mut self, pt: (i32, i32), handle_radius: i32) -> ResizeHandle {
        let clamped = self.clamp_point(pt);
        let handle = self.hit_test_handle(clamped, handle_radius);
        self.active_handle = handle;
        self.drag_origin = Some(clamped);
        self.drag_initial_rect = self.rect;
        if self.aspect_locked
            && self.locked_ratio.is_none()
            && let Some(r) = self.rect
            && r.width > 0
            && r.height > 0
        {
            self.locked_ratio = Some(r.width as f32 / r.height as f32);
        }
        if handle == ResizeHandle::None {
            self.rect = Some(PixelRect::new(clamped.0, clamped.1, 0, 0));
        }
        handle
    }

    /// Starts a selection resize drag ONLY when `pt` hits one of the 8 corners or 4 borders
    /// (`ResizeHandle::is_resize_edge_or_corner`). Never resets or moves the selection otherwise,
    /// allowing PixPin-style capture-box resizing at any time during annotation editing.
    pub fn begin_resize_handle_only(&mut self, pt: (i32, i32), handle_radius: i32) -> ResizeHandle {
        let clamped = self.clamp_point(pt);
        let handle = self.hit_test_handle(clamped, handle_radius);
        if !handle.is_resize_edge_or_corner() {
            return ResizeHandle::None;
        }
        self.active_handle = handle;
        self.drag_origin = Some(clamped);
        self.drag_initial_rect = self.rect;
        if self.aspect_locked
            && self.locked_ratio.is_none()
            && let Some(r) = self.rect
            && r.width > 0
            && r.height > 0
        {
            self.locked_ratio = Some(r.width as f32 / r.height as f32);
        }
        handle
    }

    pub fn update_drag(&mut self, pt: (i32, i32)) {
        let Some(origin) = self.drag_origin else {
            return;
        };
        let cur = self.clamp_point(pt);
        let vb = self.virtual_bounds;
        let dx = cur.0.saturating_sub(origin.0);
        let dy = cur.1.saturating_sub(origin.1);

        let ratio = if self.aspect_locked {
            self.locked_ratio
                .or_else(|| {
                    self.drag_initial_rect
                        .filter(|r| r.width > 0 && r.height > 0)
                        .map(|r| r.width as f32 / r.height as f32)
                })
                .filter(|r| r.is_finite() && *r > 0.01)
        } else {
            None
        };

        let next = match (self.active_handle, self.drag_initial_rect, ratio) {
            (ResizeHandle::None, _, Some(ratio)) => {
                let dir_x = if cur.0 >= origin.0 { 1 } else { -1 };
                let dir_y = if cur.1 >= origin.1 { 1 } else { -1 };
                aspect_corner_rect(origin.0, origin.1, dir_x, dir_y, cur, ratio, vb)
            }
            (ResizeHandle::None, _, None) => {
                PixelRect::from_points(origin.0, origin.1, cur.0, cur.1)
            }
            (ResizeHandle::Move, Some(r), _) => {
                let max_x = vb.right().saturating_sub(r.width as i32).max(vb.x);
                let max_y = vb.bottom().saturating_sub(r.height as i32).max(vb.y);
                let nx = r.x.saturating_add(dx).clamp(vb.x, max_x);
                let ny = r.y.saturating_add(dy).clamp(vb.y, max_y);
                PixelRect::new(nx, ny, r.width, r.height)
            }
            (ResizeHandle::NorthWest, Some(r), Some(ratio)) => {
                aspect_corner_rect(r.right(), r.bottom(), -1, -1, cur, ratio, vb)
            }
            (ResizeHandle::NorthEast, Some(r), Some(ratio)) => {
                aspect_corner_rect(r.x, r.bottom(), 1, -1, cur, ratio, vb)
            }
            (ResizeHandle::SouthWest, Some(r), Some(ratio)) => {
                aspect_corner_rect(r.right(), r.y, -1, 1, cur, ratio, vb)
            }
            (ResizeHandle::SouthEast, Some(r), Some(ratio)) => {
                aspect_corner_rect(r.x, r.y, 1, 1, cur, ratio, vb)
            }
            (ResizeHandle::East, Some(r), Some(ratio)) => {
                let ax = r.x;
                let cy = r.y as f32 + r.height as f32 * 0.5;
                let max_w = ((vb.right() - ax).max(4) as f32).min(vb.height as f32 * ratio);
                let w = ((cur.0 - ax).max(4) as f32).clamp(4.0, max_w.max(4.0));
                let h = (w / ratio).round().clamp(4.0, vb.height as f32);
                let wi = w.round().max(4.0) as u32;
                let hi = h.max(4.0) as u32;
                let ny = (cy - hi as f32 * 0.5)
                    .round()
                    .clamp(vb.y as f32, (vb.bottom() - hi as i32).max(vb.y) as f32)
                    as i32;
                PixelRect::new(ax, ny, wi, hi)
            }
            (ResizeHandle::West, Some(r), Some(ratio)) => {
                let ax = r.right();
                let cy = r.y as f32 + r.height as f32 * 0.5;
                let max_w = ((ax - vb.x).max(4) as f32).min(vb.height as f32 * ratio);
                let w = ((ax - cur.0).max(4) as f32).clamp(4.0, max_w.max(4.0));
                let h = (w / ratio).round().clamp(4.0, vb.height as f32);
                let wi = w.round().max(4.0) as u32;
                let hi = h.max(4.0) as u32;
                let ny = (cy - hi as f32 * 0.5)
                    .round()
                    .clamp(vb.y as f32, (vb.bottom() - hi as i32).max(vb.y) as f32)
                    as i32;
                PixelRect::new(ax - wi as i32, ny, wi, hi)
            }
            (ResizeHandle::South, Some(r), Some(ratio)) => {
                let ay = r.y;
                let cx = r.x as f32 + r.width as f32 * 0.5;
                let max_h = ((vb.bottom() - ay).max(4) as f32).min(vb.width as f32 / ratio);
                let h = ((cur.1 - ay).max(4) as f32).clamp(4.0, max_h.max(4.0));
                let w = (h * ratio).round().clamp(4.0, vb.width as f32);
                let wi = w.max(4.0) as u32;
                let hi = h.round().max(4.0) as u32;
                let nx = (cx - wi as f32 * 0.5)
                    .round()
                    .clamp(vb.x as f32, (vb.right() - wi as i32).max(vb.x) as f32)
                    as i32;
                PixelRect::new(nx, ay, wi, hi)
            }
            (ResizeHandle::North, Some(r), Some(ratio)) => {
                let ay = r.bottom();
                let cx = r.x as f32 + r.width as f32 * 0.5;
                let max_h = ((ay - vb.y).max(4) as f32).min(vb.width as f32 / ratio);
                let h = ((ay - cur.1).max(4) as f32).clamp(4.0, max_h.max(4.0));
                let w = (h * ratio).round().clamp(4.0, vb.width as f32);
                let wi = w.max(4.0) as u32;
                let hi = h.round().max(4.0) as u32;
                let nx = (cx - wi as f32 * 0.5)
                    .round()
                    .clamp(vb.x as f32, (vb.right() - wi as i32).max(vb.x) as f32)
                    as i32;
                PixelRect::new(nx, ay - hi as i32, wi, hi)
            }
            (ResizeHandle::North, Some(r), None) => {
                PixelRect::from_points(r.x, cur.1, r.right(), r.bottom())
            }
            (ResizeHandle::South, Some(r), None) => {
                PixelRect::from_points(r.x, r.y, r.right(), cur.1)
            }
            (ResizeHandle::West, Some(r), None) => {
                PixelRect::from_points(cur.0, r.y, r.right(), r.bottom())
            }
            (ResizeHandle::East, Some(r), None) => {
                PixelRect::from_points(r.x, r.y, cur.0, r.bottom())
            }
            (ResizeHandle::NorthWest, Some(r), None) => {
                PixelRect::from_points(cur.0, cur.1, r.right(), r.bottom())
            }
            (ResizeHandle::NorthEast, Some(r), None) => {
                PixelRect::from_points(r.x, cur.1, cur.0, r.bottom())
            }
            (ResizeHandle::SouthWest, Some(r), None) => {
                PixelRect::from_points(cur.0, r.y, r.right(), cur.1)
            }
            (ResizeHandle::SouthEast, Some(r), None) => {
                PixelRect::from_points(r.x, r.y, cur.0, cur.1)
            }
            _ => return,
        };
        self.rect = Some(next.clamp_within(vb));
    }

    pub fn end_drag(&mut self) {
        if let Some(r) = self.rect
            && (r.width < 3 || r.height < 3)
        {
            // Short click without dragging snaps cleanly to the hovered window/element.
            self.rect = self.hover_snap;
        }
        if self.aspect_locked
            && self.locked_ratio.is_none()
            && let Some(r) = self.rect
            && r.width > 0
            && r.height > 0
        {
            self.locked_ratio = Some(r.width as f32 / r.height as f32);
        }
        self.active_handle = ResizeHandle::None;
        self.drag_origin = None;
        self.drag_initial_rect = None;
    }

    pub fn nudge(&mut self, dx: i32, dy: i32) {
        let Some(r) = self.rect else {
            return;
        };
        let vb = self.virtual_bounds;
        let max_x = vb.right().saturating_sub(r.width as i32).max(vb.x);
        let max_y = vb.bottom().saturating_sub(r.height as i32).max(vb.y);
        let nx = r.x.saturating_add(dx).clamp(vb.x, max_x);
        let ny = r.y.saturating_add(dy).clamp(vb.y, max_y);
        self.rect = Some(PixelRect::new(nx, ny, r.width, r.height));
    }

    pub fn hit_test_handle(&self, pt: (i32, i32), radius: i32) -> ResizeHandle {
        let Some(r) = self.rect else {
            return ResizeHandle::None;
        };
        if r.width < 4 || r.height < 4 {
            return ResizeHandle::None;
        }
        let rad = radius.max(5);
        // Slightly smaller inner edge band for tiny selections so Move stays reachable inside
        let edge_rad = rad.min(((r.width.min(r.height) as i32) / 3).max(4));
        let l = r.x;
        let t = r.y;
        let ri = r.right();
        let b = r.bottom();

        let near = |ax: i32, ay: i32| (pt.0 - ax).abs() <= rad && (pt.1 - ay).abs() <= rad;

        if near(l, t) {
            ResizeHandle::NorthWest
        } else if near(ri, t) {
            ResizeHandle::NorthEast
        } else if near(l, b) {
            ResizeHandle::SouthWest
        } else if near(ri, b) {
            ResizeHandle::SouthEast
        } else if (pt.1 - t).abs() <= edge_rad && pt.0 >= l - rad && pt.0 <= ri + rad {
            ResizeHandle::North
        } else if (pt.1 - b).abs() <= edge_rad && pt.0 >= l - rad && pt.0 <= ri + rad {
            ResizeHandle::South
        } else if (pt.0 - l).abs() <= edge_rad && pt.1 >= t - rad && pt.1 <= b + rad {
            ResizeHandle::West
        } else if (pt.0 - ri).abs() <= edge_rad && pt.1 >= t - rad && pt.1 <= b + rad {
            ResizeHandle::East
        } else if r.contains_point(pt.0, pt.1) {
            ResizeHandle::Move
        } else {
            ResizeHandle::None
        }
    }

    fn clamp_point(&self, pt: (i32, i32)) -> (i32, i32) {
        (
            pt.0.clamp(self.virtual_bounds.x, self.virtual_bounds.right()),
            pt.1.clamp(self.virtual_bounds.y, self.virtual_bounds.bottom()),
        )
    }
}

/// Identifies the frontmost top-level external OS window (`depth == 0`) covering `virt_phys`,
/// returning `(window_id, z_order, physical_bounds)` for on-demand deep UI element probing.
pub fn frontmost_window_at(
    virt_phys: (i32, i32),
    display_logical_bounds: Rect,
    display_physical_bounds: PixelRect,
    windows: &[WindowSnapRect],
) -> Option<(u64, i32, PixelRect)> {
    let disp_w = display_logical_bounds.size.width.max(1.0);
    let disp_h = display_logical_bounds.size.height.max(1.0);
    let sx = display_physical_bounds.width.max(1) as f32 / disp_w;
    let sy = display_physical_bounds.height.max(1) as f32 / disp_h;
    let virtual_logical_pt = Point {
        x: display_logical_bounds.origin.x + (virt_phys.0 - display_physical_bounds.x) as f32 / sx,
        y: display_logical_bounds.origin.y + (virt_phys.1 - display_physical_bounds.y) as f32 / sy,
    };

    let mut best: Option<(u64, i32, PixelRect)> = None;
    for win in windows {
        if win.depth != 0 {
            continue;
        }
        let pb = if let Some(pb) = win.physical_bounds {
            if pb.width < 12 || pb.height < 12 || !pb.contains_point(virt_phys.0, virt_phys.1) {
                continue;
            }
            pb
        } else {
            if win.logical_bounds.size.width < 12.0
                || win.logical_bounds.size.height < 12.0
                || !win.logical_bounds.contains_point(virtual_logical_pt)
            {
                continue;
            }
            let lx = display_physical_bounds.x
                + ((win.logical_bounds.origin.x - display_logical_bounds.origin.x) * sx).round()
                    as i32;
            let ty = display_physical_bounds.y
                + ((win.logical_bounds.origin.y - display_logical_bounds.origin.y) * sy).round()
                    as i32;
            let w = (win.logical_bounds.size.width * sx).round().max(1.0) as u32;
            let h = (win.logical_bounds.size.height * sy).round().max(1.0) as u32;
            PixelRect::new(lx, ty, w, h)
        };
        if best.is_none_or(|(_, prev_z, _)| win.z_order < prev_z) {
            best = Some((win.window_id, win.z_order, pb));
        }
    }
    best
}

fn aspect_corner_rect(
    ax: i32,
    ay: i32,
    dir_x: i32,
    dir_y: i32,
    cur: (i32, i32),
    ratio: f32,
    vb: PixelRect,
) -> PixelRect {
    let raw_w = ((cur.0 - ax) * dir_x).max(4) as f32;
    let raw_h = ((cur.1 - ay) * dir_y).max(4) as f32;
    let max_w = if dir_x > 0 {
        vb.right() - ax
    } else {
        ax - vb.x
    }
    .max(4) as f32;
    let max_h = if dir_y > 0 {
        vb.bottom() - ay
    } else {
        ay - vb.y
    }
    .max(4) as f32;

    let cand_w = if raw_w / ratio >= raw_h {
        raw_w
    } else {
        raw_h * ratio
    };
    let max_w_fit = max_w.min(max_h * ratio);
    let w = cand_w.clamp(4.0, max_w_fit.max(4.0));
    let h = (w / ratio).clamp(4.0, max_h);
    let wi = w.round().max(4.0) as i32;
    let hi = h.round().max(4.0) as i32;
    let x1 = ax + dir_x * wi;
    let y1 = ay + dir_y * hi;
    PixelRect::from_points(ax, ay, x1, y1)
}

/// Finds the occlusion-aware snapping hierarchy under `virt_phys` in unified OS virtual physical
/// pixel coordinates, ordered from the deepest/smallest UI element up to the enclosing topmost
/// OS window (`[element, ..., window]`).
///
/// - Respects top-level window occlusion across monitors so occluded background windows never
///   bleed through.
/// - Preserves exact OS physical bounds on Windows (`WindowSnapRect::physical_bounds`) and maps
///   unified logical coordinates cleanly on macOS, clamping to `virtual_bounds` so windows spanning
///   two monitors snap intact across the bezel.
pub fn hit_test_window_stack(
    virt_phys: (i32, i32),
    display_logical_bounds: Rect,
    display_physical_bounds: PixelRect,
    virtual_bounds: PixelRect,
    windows: &[WindowSnapRect],
) -> Vec<PixelRect> {
    let disp_w = display_logical_bounds.size.width.max(1.0);
    let disp_h = display_logical_bounds.size.height.max(1.0);
    let phys_w = display_physical_bounds.width.max(1) as f32;
    let phys_h = display_physical_bounds.height.max(1) as f32;
    let sx = phys_w / disp_w;
    let sy = phys_h / disp_h;

    let virtual_logical_pt = Point {
        x: display_logical_bounds.origin.x + (virt_phys.0 - display_physical_bounds.x) as f32 / sx,
        y: display_logical_bounds.origin.y + (virt_phys.1 - display_physical_bounds.y) as f32 / sy,
    };

    let contains_candidate = |win: &WindowSnapRect| -> bool {
        if let Some(pb) = win.physical_bounds {
            pb.width >= 12 && pb.height >= 12 && pb.contains_point(virt_phys.0, virt_phys.1)
        } else {
            win.logical_bounds.size.width >= 12.0
                && win.logical_bounds.size.height >= 12.0
                && win.logical_bounds.contains_point(virtual_logical_pt)
        }
    };

    let project_to_virtual_phys = |win: &WindowSnapRect| -> PixelRect {
        let raw = if let Some(pb) = win.physical_bounds {
            pb
        } else {
            let lx = display_physical_bounds.x
                + ((win.logical_bounds.origin.x - display_logical_bounds.origin.x) * sx).round()
                    as i32;
            let ty = display_physical_bounds.y
                + ((win.logical_bounds.origin.y - display_logical_bounds.origin.y) * sy).round()
                    as i32;
            let w = (win.logical_bounds.size.width * sx).round().max(0.0) as u32;
            let h = (win.logical_bounds.size.height * sy).round().max(0.0) as u32;
            PixelRect::new(lx, ty, w, h)
        };
        raw.clamp_within(virtual_bounds)
    };

    // 1. Identify frontmost top-level OS window covering the cursor.
    let mut top_owner: Option<(u64, i32)> = None;
    for win in windows {
        if win.depth != 0 || !contains_candidate(win) {
            continue;
        }
        let replace = match top_owner {
            None => true,
            Some((_, prev_z)) => win.z_order < prev_z,
        };
        if replace {
            top_owner = Some((win.window_id, win.z_order));
        }
    }

    // 2. Collect containing elements belonging to that topmost window.
    let mut matched: Vec<(PixelRect, u16, u64)> = Vec::new();
    if let Some((owner_id, _)) = top_owner {
        for win in windows {
            let belongs = win.window_id == owner_id || win.parent_window_id == Some(owner_id);
            if !belongs || !contains_candidate(win) {
                continue;
            }
            let r = project_to_virtual_phys(win);
            if r.width >= 10 && r.height >= 10 {
                matched.push((r, win.depth, u64::from(r.width) * u64::from(r.height)));
            }
        }
    } else {
        let mut best: Option<&WindowSnapRect> = None;
        for win in windows {
            if !contains_candidate(win) {
                continue;
            }
            let replace = match best {
                None => true,
                Some(prev) => win.z_order < prev.z_order,
            };
            if replace {
                best = Some(win);
            }
        }
        if let Some(w) = best {
            let r = project_to_virtual_phys(w);
            if r.width >= 10 && r.height >= 10 {
                matched.push((r, w.depth, u64::from(r.width) * u64::from(r.height)));
            }
        }
    }

    // 3. Order smallest area (deepest element) first -> full enclosing window last.
    matched.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| b.1.cmp(&a.1)));

    // 4. Deduplicate near-identical nested wrappers (within 4px on all 4 edges).
    let mut out: Vec<PixelRect> = Vec::with_capacity(matched.len());
    for (r, _, _) in matched {
        let dup = out.iter().any(|prev| {
            (prev.x - r.x).abs() <= 4
                && (prev.y - r.y).abs() <= 4
                && (prev.right() - r.right()).abs() <= 4
                && (prev.bottom() - r.bottom()).abs() <= 4
        });
        if !dup {
            out.push(r);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_monitor_selection_drag_move_resize_and_toggle_all() {
        // Left monitor at x=-1920..0 (1080p) + Right primary monitor at x=0..2560 (1440p)
        let left = PixelRect::new(-1920, 0, 1920, 1080);
        let right = PixelRect::new(0, 0, 2560, 1440);
        let mut sel = SelectionState::new(vec![left, right]);
        assert_eq!(sel.virtual_bounds, PixelRect::new(-1920, 0, 4480, 1440));

        // Drag starting on left monitor (-500, 100) right across bezel onto right monitor (+600, 700)
        assert_eq!(sel.begin_new_or_adjust((-500, 100), 10), ResizeHandle::None);
        sel.update_drag((600, 700));
        sel.end_drag();
        assert_eq!(sel.rect, Some(PixelRect::new(-500, 100, 1100, 600)));

        // Resize SouthEast handle further across right monitor
        assert_eq!(sel.hit_test_handle((600, 700), 10), ResizeHandle::SouthEast);
        sel.begin_new_or_adjust((600, 700), 10);
        sel.update_drag((1000, 900));
        sel.end_drag();
        assert_eq!(sel.rect, Some(PixelRect::new(-500, 100, 1500, 800)));

        // Move selection across monitors via Move handle
        assert_eq!(sel.hit_test_handle((0, 400), 10), ResizeHandle::Move);
        sel.begin_new_or_adjust((0, 400), 10);
        sel.update_drag((-200, 450));
        sel.end_drag();
        assert_eq!(sel.rect, Some(PixelRect::new(-700, 150, 1500, 800)));

        // Toggle fullscreen: first current monitor, second all monitors
        sel.toggle_display_or_all(right);
        assert_eq!(sel.rect, Some(right));
        sel.toggle_display_or_all(right);
        assert_eq!(sel.rect, Some(PixelRect::new(-1920, 0, 4480, 1440)));
    }

    #[test]
    fn mixed_dpi_negative_coord_window_snap_and_occlusion() {
        let disp_logical = Rect::new(-1920.0, 0.0, 1920.0, 1080.0);
        let disp_phys = PixelRect::new(-2880, 0, 2880, 1620);
        let virt = disp_phys.union(PixelRect::new(0, 0, 2560, 1440));

        let windows = vec![
            // Occluded back window (z=1) with tiny button
            WindowSnapRect {
                window_id: 10,
                parent_window_id: None,
                depth: 0,
                logical_bounds: Rect::new(-1920.0, 0.0, 1200.0, 900.0),
                physical_bounds: Some(PixelRect::new(-2880, 0, 1800, 1350)),
                z_order: 1,
                title: Some("Back".into()),
            },
            WindowSnapRect {
                window_id: 11,
                parent_window_id: Some(10),
                depth: 2,
                logical_bounds: Rect::new(-1600.0, 180.0, 60.0, 40.0),
                physical_bounds: Some(PixelRect::new(-2400, 270, 90, 60)),
                z_order: 1,
                title: None,
            },
            // Front window (z=0) spanning across monitor seam (-2500..+300)
            WindowSnapRect {
                window_id: 20,
                parent_window_id: None,
                depth: 0,
                logical_bounds: Rect::new(-1666.0, 100.0, 1966.0, 400.0),
                physical_bounds: Some(PixelRect::new(-2500, 150, 2800, 600)),
                z_order: 0,
                title: Some("FrontSpanning".into()),
            },
            WindowSnapRect {
                window_id: 21,
                parent_window_id: Some(20),
                depth: 2,
                logical_bounds: Rect::new(-1610.0, 160.0, 100.0, 50.0),
                physical_bounds: Some(PixelRect::new(-2420, 240, 150, 75)),
                z_order: 0,
                title: None,
            },
        ];

        let stack = hit_test_window_stack((-2360, 285), disp_logical, disp_phys, virt, &windows);
        assert_eq!(stack.len(), 2);
        assert_eq!(stack[0], PixelRect::new(-2420, 240, 150, 75));
        // Full front window stays intact across the seam!
        assert_eq!(stack[1], PixelRect::new(-2500, 150, 2800, 600));
    }

    #[test]
    fn aspect_locked_selection_preserves_ratio_across_handles_and_clamps() {
        let mut sel = SelectionState::new(vec![PixelRect::new(0, 0, 1600, 900)]);
        sel.rect = Some(PixelRect::new(200, 200, 400, 200)); // 2:1 ratio
        sel.set_aspect_locked(true);
        assert!(sel.aspect_locked);
        assert!((sel.locked_ratio.unwrap_or(0.0) - 2.0).abs() < 1e-4);

        // Drag SouthEast handle asymmetrically — ratio stays locked at 2:1
        assert_eq!(
            sel.begin_new_or_adjust((600, 400), 10),
            ResizeHandle::SouthEast
        );
        sel.update_drag((800, 450));
        sel.end_drag();
        let r1 = sel.rect.expect("rect");
        assert_eq!((r1.width, r1.height), (600, 300));

        // Drag East handle — height grows symmetrically around vertical center keeping 2:1
        assert_eq!(
            sel.begin_new_or_adjust((r1.right(), r1.y + (r1.height as i32) / 2), 10),
            ResizeHandle::East
        );
        sel.update_drag((1000, 350));
        sel.end_drag();
        let r2 = sel.rect.expect("rect");
        assert_eq!((r2.width, r2.height), (800, 400));

        // Drag South handle way past bottom — stays clamped inside virtual_bounds AND keeps 2:1!
        assert_eq!(
            sel.begin_new_or_adjust((r2.x + (r2.width as i32) / 2, r2.bottom()), 10),
            ResizeHandle::South
        );
        sel.update_drag((600, 900));
        sel.end_drag();
        let r3 = sel.rect.expect("rect");
        let ratio3 = r3.width as f32 / r3.height as f32;
        assert!(
            (ratio3 - 2.0).abs() < 0.05,
            "expected ~2.0 ratio, got {ratio3} ({r3:?})"
        );
        assert!(r3.right() <= 1600 && r3.bottom() <= 900);
    }

    #[test]
    fn full_border_edge_resizing_and_resize_only_guard() {
        let mut sel = SelectionState::new(vec![PixelRect::new(0, 0, 1600, 900)]);
        sel.rect = Some(PixelRect::new(200, 200, 400, 300)); // [200..600] x [200..500]
        // Grab top edge AWAY from midpoint (x=260, y=200) -> still hits North!
        assert_eq!(sel.hit_test_handle((260, 200), 10), ResizeHandle::North);
        // Grab right edge AWAY from midpoint (x=600, y=260) -> still hits East!
        assert_eq!(sel.hit_test_handle((600, 260), 10), ResizeHandle::East);
        // Corner still takes priority over edges
        assert_eq!(sel.hit_test_handle((203, 202), 10), ResizeHandle::NorthWest);
        // Interior click is Move, so begin_resize_handle_only returns None and preserves rect!
        assert_eq!(
            sel.begin_resize_handle_only((400, 350), 10),
            ResizeHandle::None
        );
        assert_eq!(sel.rect, Some(PixelRect::new(200, 200, 400, 300)));
        // Exterior click also preserves rect under begin_resize_handle_only!
        assert_eq!(
            sel.begin_resize_handle_only((50, 50), 10),
            ResizeHandle::None
        );
        assert_eq!(sel.rect, Some(PixelRect::new(200, 200, 400, 300)));
        // Dragging bottom edge away from midpoint resizes cleanly!
        assert_eq!(
            sel.begin_resize_handle_only((250, 500), 10),
            ResizeHandle::South
        );
        sel.update_drag((250, 620));
        sel.end_drag();
        assert_eq!(sel.rect, Some(PixelRect::new(200, 200, 400, 420)));
    }
}
