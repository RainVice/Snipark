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

/// Multi-monitor selection geometry operating in monitor-local logical coordinates (`0..w`, `0..h`),
/// while converting cleanly to exact physical pixels using that monitor's `scale_factor`.
#[derive(Debug, Clone)]
pub struct SelectionState {
    pub display_size: (f32, f32),
    pub rect: Option<Rect>,
    pub hover_snap: Option<Rect>,
    pub active_handle: ResizeHandle,
    pub drag_origin: Option<Point>,
    pub drag_initial_rect: Option<Rect>,
}

impl SelectionState {
    pub fn new(display_w: f32, display_h: f32) -> Self {
        Self {
            display_size: (display_w.max(1.0), display_h.max(1.0)),
            rect: None,
            hover_snap: None,
            active_handle: ResizeHandle::None,
            drag_origin: None,
            drag_initial_rect: None,
        }
    }

    pub fn select_full_display(&mut self) {
        self.rect = Some(Rect::new(
            0.0,
            0.0,
            self.display_size.0,
            self.display_size.1,
        ));
        self.hover_snap = None;
    }

    pub fn begin_new_or_adjust(&mut self, pt: Point, handle_radius: f32) -> ResizeHandle {
        let clamped = self.clamp_point(pt);
        let handle = self.hit_test_handle(clamped, handle_radius);
        self.active_handle = handle;
        self.drag_origin = Some(clamped);
        self.drag_initial_rect = self.rect;
        if handle == ResizeHandle::None {
            self.rect = Some(Rect::new(clamped.x, clamped.y, 0.0, 0.0));
        }
        handle
    }

    pub fn update_drag(&mut self, pt: Point) {
        let Some(origin) = self.drag_origin else {
            return;
        };
        let cur = self.clamp_point(pt);
        let (max_w, max_h) = self.display_size;
        let dx = cur.x - origin.x;
        let dy = cur.y - origin.y;

        let next = match (self.active_handle, self.drag_initial_rect) {
            (ResizeHandle::None, _) => normalize_rect(origin.x, origin.y, cur.x, cur.y),
            (ResizeHandle::Move, Some(r)) => {
                let x = (r.origin.x + dx).clamp(0.0, (max_w - r.size.width).max(0.0));
                let y = (r.origin.y + dy).clamp(0.0, (max_h - r.size.height).max(0.0));
                Rect::new(x, y, r.size.width, r.size.height)
            }
            (ResizeHandle::North, Some(r)) => {
                normalize_rect(r.left(), cur.y, r.right(), r.bottom())
            }
            (ResizeHandle::South, Some(r)) => normalize_rect(r.left(), r.top(), r.right(), cur.y),
            (ResizeHandle::West, Some(r)) => normalize_rect(cur.x, r.top(), r.right(), r.bottom()),
            (ResizeHandle::East, Some(r)) => normalize_rect(r.left(), r.top(), cur.x, r.bottom()),
            (ResizeHandle::NorthWest, Some(r)) => {
                normalize_rect(cur.x, cur.y, r.right(), r.bottom())
            }
            (ResizeHandle::NorthEast, Some(r)) => {
                normalize_rect(r.left(), cur.y, cur.x, r.bottom())
            }
            (ResizeHandle::SouthWest, Some(r)) => normalize_rect(cur.x, r.top(), r.right(), cur.y),
            (ResizeHandle::SouthEast, Some(r)) => normalize_rect(r.left(), r.top(), cur.x, cur.y),
            _ => return,
        };
        self.rect = Some(clamp_rect_to_size(next, max_w, max_h));
    }

    pub fn end_drag(&mut self) {
        if let Some(r) = self.rect
            && (r.size.width < 2.0 || r.size.height < 2.0)
        {
            // Short click without dragging snaps to the hovered window if available.
            self.rect = self.hover_snap;
        }
        self.active_handle = ResizeHandle::None;
        self.drag_origin = None;
        self.drag_initial_rect = None;
    }

    pub fn nudge(&mut self, dx: f32, dy: f32) {
        let Some(r) = self.rect else {
            return;
        };
        let (max_w, max_h) = self.display_size;
        let x = (r.origin.x + dx).clamp(0.0, (max_w - r.size.width).max(0.0));
        let y = (r.origin.y + dy).clamp(0.0, (max_h - r.size.height).max(0.0));
        self.rect = Some(Rect::new(x, y, r.size.width, r.size.height));
    }

    pub fn hit_test_handle(&self, pt: Point, radius: f32) -> ResizeHandle {
        let Some(r) = self.rect else {
            return ResizeHandle::None;
        };
        if r.size.width < 4.0 || r.size.height < 4.0 {
            return ResizeHandle::None;
        }
        let l = r.left();
        let t = r.top();
        let ri = r.right();
        let b = r.bottom();
        let mx = (l + ri) * 0.5;
        let my = (t + b) * 0.5;

        let near = |ax: f32, ay: f32| (pt.x - ax).abs() <= radius && (pt.y - ay).abs() <= radius;

        if near(l, t) {
            ResizeHandle::NorthWest
        } else if near(ri, t) {
            ResizeHandle::NorthEast
        } else if near(l, b) {
            ResizeHandle::SouthWest
        } else if near(ri, b) {
            ResizeHandle::SouthEast
        } else if near(mx, t) {
            ResizeHandle::North
        } else if near(mx, b) {
            ResizeHandle::South
        } else if near(l, my) {
            ResizeHandle::West
        } else if near(ri, my) {
            ResizeHandle::East
        } else if r.contains_point(pt) {
            ResizeHandle::Move
        } else {
            ResizeHandle::None
        }
    }

    /// Converts the active logical selection into exact physical pixel coordinates within the
    /// monitor snapshot, guaranteeing crisp 1:1 exports across 100%, 150%, and Retina 200%.
    pub fn to_pixel_rect(&self, scale_factor: f32, img_w: u32, img_h: u32) -> Option<PixelRect> {
        let r = self.rect?;
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        // Use actual image-to-logical ratio when provided so fractional DPR never introduces a 1px drift.
        let sx = if self.display_size.0 > 0.0 && img_w > 0 {
            img_w as f32 / self.display_size.0
        } else {
            scale
        };
        let sy = if self.display_size.1 > 0.0 && img_h > 0 {
            img_h as f32 / self.display_size.1
        } else {
            scale
        };
        let x0 = (r.left() * sx).round() as i32;
        let y0 = (r.top() * sy).round() as i32;
        let x1 = (r.right() * sx).round() as i32;
        let y1 = (r.bottom() * sy).round() as i32;
        let pr = PixelRect::new(x0, y0, (x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32)
            .clamp_to(img_w, img_h);
        (!pr.is_empty()).then_some(pr)
    }

    fn clamp_point(&self, pt: Point) -> Point {
        Point {
            x: pt.x.clamp(0.0, self.display_size.0),
            y: pt.y.clamp(0.0, self.display_size.1),
        }
    }
}

/// Finds the topmost visible window under `local_pt` on the display at `display_logical_bounds`
/// (supports negative monitor coordinates and mixed scaling).
pub fn hit_test_window(
    local_pt: Point,
    display_logical_bounds: Rect,
    windows: &[WindowSnapRect],
) -> Option<Rect> {
    let virtual_pt = Point {
        x: display_logical_bounds.origin.x + local_pt.x,
        y: display_logical_bounds.origin.y + local_pt.y,
    };

    let mut best: Option<&WindowSnapRect> = None;
    for win in windows {
        if win.logical_bounds.size.width < 12.0 || win.logical_bounds.size.height < 12.0 {
            continue;
        }
        if !win.logical_bounds.contains_point(virtual_pt) {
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

    best.map(|w| {
        let local = Rect::new(
            w.logical_bounds.origin.x - display_logical_bounds.origin.x,
            w.logical_bounds.origin.y - display_logical_bounds.origin.y,
            w.logical_bounds.size.width,
            w.logical_bounds.size.height,
        );
        clamp_rect_to_size(
            local,
            display_logical_bounds.size.width,
            display_logical_bounds.size.height,
        )
    })
}

fn normalize_rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
    let left = x0.min(x1);
    let top = y0.min(y1);
    Rect::new(left, top, (x1 - x0).abs(), (y1 - y0).abs())
}

fn clamp_rect_to_size(r: Rect, max_w: f32, max_h: f32) -> Rect {
    let x0 = r.left().clamp(0.0, max_w);
    let y0 = r.top().clamp(0.0, max_h);
    let x1 = r.right().clamp(x0, max_w);
    let y1 = r.bottom().clamp(y0, max_h);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_dpi_and_negative_coord_window_snap_and_pixel_conversion() {
        // Secondary left monitor at negative x=-1920, 150% DPI -> 2880x1620 physical
        let disp = Rect::new(-1920.0, -200.0, 1920.0, 1080.0);
        let windows = vec![
            WindowSnapRect {
                window_id: 1,
                logical_bounds: Rect::new(-1800.0, -100.0, 1000.0, 700.0),
                z_order: 2,
                title: Some("Back".into()),
            },
            WindowSnapRect {
                window_id: 2,
                logical_bounds: Rect::new(-1600.0, 0.0, 400.0, 300.0),
                z_order: 0,
                title: Some("Front".into()),
            },
        ];

        let snapped = hit_test_window(Point { x: 400.0, y: 250.0 }, disp, &windows).unwrap();
        assert_eq!(snapped, Rect::new(320.0, 200.0, 400.0, 300.0));

        let mut sel = SelectionState::new(1920.0, 1080.0);
        sel.hover_snap = Some(snapped);
        // Short click snaps cleanly to hovered window
        sel.begin_new_or_adjust(Point { x: 400.0, y: 250.0 }, 8.0);
        sel.end_drag();
        assert_eq!(sel.rect, Some(snapped));

        let pr = sel.to_pixel_rect(1.5, 2880, 1620).unwrap();
        assert_eq!(pr, PixelRect::new(480, 300, 600, 450));
    }

    #[test]
    fn resize_handles_and_clamping_work_accurately() {
        let mut sel = SelectionState::new(800.0, 600.0);
        sel.rect = Some(Rect::new(100.0, 100.0, 200.0, 150.0));

        assert_eq!(
            sel.hit_test_handle(Point { x: 300.0, y: 250.0 }, 8.0),
            ResizeHandle::SouthEast
        );
        sel.begin_new_or_adjust(Point { x: 300.0, y: 250.0 }, 8.0);
        sel.update_drag(Point { x: 950.0, y: 750.0 });
        sel.end_drag();
        assert_eq!(sel.rect, Some(Rect::new(100.0, 100.0, 700.0, 500.0)));

        sel.nudge(-1000.0, 20.0);
        assert_eq!(sel.rect, Some(Rect::new(0.0, 100.0, 700.0, 500.0)));
    }
}
