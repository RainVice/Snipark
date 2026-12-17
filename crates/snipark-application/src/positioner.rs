use snipark_domain::{
    DisplayWorkArea, PanelPlacementMode, PlacementSide, Point, PreviewAnchorResult,
    PreviewDisplayMode, Rect, Size,
};

pub const SCREEN_MARGIN_PX: f32 = 12.0;
pub const CARET_GAP_PX: f32 = 8.0;
pub const PREVIEW_GAP_PX: f32 = 8.0;

fn find_display_for_point(displays: &[DisplayWorkArea], point: Option<Point>) -> DisplayWorkArea {
    if let Some(p) = point
        && let Some(found) = displays.iter().find(|d| d.work_area.contains_point(p))
    {
        return found.clone();
    }
    displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| displays.first())
        .cloned()
        .unwrap_or(DisplayWorkArea {
            id: "fallback".into(),
            work_area: Rect::new(0.0, 0.0, 1440.0, 900.0),
            scale_factor: 1.0,
            is_primary: true,
        })
}

/// Computes the exact logical coordinates for the main Snipark panel BEFORE showing it
/// (zero flash-to-center, full negative-coordinate & multi-monitor work-area support).
pub fn compute_panel_bounds(
    mode: PanelPlacementMode,
    desired_size: Size,
    caret_rect: Option<Rect>,
    cursor_pos: Option<Point>,
    last_pos: Option<(f32, f32)>,
    displays: &[DisplayWorkArea],
) -> Rect {
    let anchor_point = match mode {
        PanelPlacementMode::CaretFirst => caret_rect
            .map(|r| Point {
                x: r.left(),
                y: r.bottom(),
            })
            .or(cursor_pos),
        PanelPlacementMode::MouseCursor => cursor_pos,
        PanelPlacementMode::ScreenCenter => cursor_pos,
        PanelPlacementMode::RememberLast => last_pos.map(|(x, y)| Point { x, y }).or(cursor_pos),
        PanelPlacementMode::Fixed { x, y } => Some(Point { x, y }),
    };

    let display = find_display_for_point(displays, anchor_point);
    let work = display.work_area;

    let max_w = (work.size.width - SCREEN_MARGIN_PX * 2.0).max(280.0);
    let max_h = (work.size.height - SCREEN_MARGIN_PX * 2.0).max(240.0);
    let width = desired_size.width.min(max_w);
    let height = desired_size.height.min(max_h);

    let min_x = work.left() + SCREEN_MARGIN_PX;
    let max_x = (work.right() - SCREEN_MARGIN_PX - width).max(min_x);
    let min_y = work.top() + SCREEN_MARGIN_PX;
    let max_y = (work.bottom() - SCREEN_MARGIN_PX - height).max(min_y);

    let (raw_x, raw_y) = match mode {
        PanelPlacementMode::ScreenCenter => (
            work.left() + (work.size.width - width) * 0.5,
            work.top() + (work.size.height - height) * 0.5,
        ),
        PanelPlacementMode::Fixed { x, y } => (x, y),
        PanelPlacementMode::RememberLast => {
            if let Some((lx, ly)) = last_pos
                && work.contains_point(Point { x: lx, y: ly })
            {
                (lx, ly)
            } else {
                (
                    work.left() + (work.size.width - width) * 0.5,
                    work.top() + (work.size.height - height) * 0.5,
                )
            }
        }
        PanelPlacementMode::CaretFirst | PanelPlacementMode::MouseCursor => {
            let anchor_rect = match mode {
                PanelPlacementMode::CaretFirst => {
                    caret_rect.or_else(|| cursor_pos.map(|p| Rect::new(p.x, p.y, 1.0, 1.0)))
                }
                _ => cursor_pos.map(|p| Rect::new(p.x, p.y, 1.0, 1.0)),
            };

            if let Some(a) = anchor_rect {
                let space_below = work.bottom() - SCREEN_MARGIN_PX - (a.bottom() + CARET_GAP_PX);
                let space_above = (a.top() - CARET_GAP_PX) - (work.top() + SCREEN_MARGIN_PX);

                if space_below >= height {
                    (a.left(), a.bottom() + CARET_GAP_PX)
                } else if space_above >= height {
                    (a.left(), a.top() - CARET_GAP_PX - height)
                } else {
                    // Neither below nor above fits cleanly: choose side with larger area
                    let space_right = work.right() - SCREEN_MARGIN_PX - (a.right() + CARET_GAP_PX);
                    let space_left = (a.left() - CARET_GAP_PX) - (work.left() + SCREEN_MARGIN_PX);
                    let x = if space_right >= width {
                        a.right() + CARET_GAP_PX
                    } else if space_left >= width {
                        a.left() - CARET_GAP_PX - width
                    } else if space_right >= space_left {
                        max_x
                    } else {
                        min_x
                    };
                    let y = a.top().clamp(min_y, max_y);
                    (x, y)
                }
            } else {
                (
                    work.left() + (work.size.width - width) * 0.5,
                    work.top() + (work.size.height - height) * 0.5,
                )
            }
        }
    };

    Rect::new(
        raw_x.clamp(min_x, max_x),
        raw_y.clamp(min_y, max_y),
        width,
        height,
    )
}

/// Computes the independent preview bubble position anchored to `panel_bounds` and the selected
/// row's vertical offset: prefers Right -> Left -> Embedded fallback (doc/02-interaction.md).
pub fn compute_preview_bounds(
    panel_bounds: Rect,
    selected_row_offset_y: f32,
    desired_preview_width: f32,
    desired_preview_height: f32,
    preview_mode: PreviewDisplayMode,
    displays: &[DisplayWorkArea],
) -> PreviewAnchorResult {
    match preview_mode {
        PreviewDisplayMode::Disabled | PreviewDisplayMode::Embedded => {
            return PreviewAnchorResult {
                side: PlacementSide::Embedded,
                bounds: None,
            };
        }
        PreviewDisplayMode::FloatingBubble => {}
    }

    let center = Point {
        x: panel_bounds.left() + panel_bounds.size.width * 0.5,
        y: panel_bounds.top() + panel_bounds.size.height * 0.5,
    };
    let display = find_display_for_point(displays, Some(center));
    let work = display.work_area;

    let space_right = work.right() - SCREEN_MARGIN_PX - (panel_bounds.right() + PREVIEW_GAP_PX);
    let space_left = (panel_bounds.left() - PREVIEW_GAP_PX) - (work.left() + SCREEN_MARGIN_PX);

    let min_usable_width = 240.0;
    let (side, x, width) = if space_right >= desired_preview_width {
        (
            PlacementSide::Right,
            panel_bounds.right() + PREVIEW_GAP_PX,
            desired_preview_width,
        )
    } else if space_left >= desired_preview_width {
        (
            PlacementSide::Left,
            panel_bounds.left() - PREVIEW_GAP_PX - desired_preview_width,
            desired_preview_width,
        )
    } else if space_right >= min_usable_width && space_right >= space_left {
        (
            PlacementSide::Right,
            panel_bounds.right() + PREVIEW_GAP_PX,
            space_right,
        )
    } else if space_left >= min_usable_width {
        (
            PlacementSide::Left,
            work.left() + SCREEN_MARGIN_PX,
            space_left,
        )
    } else {
        return PreviewAnchorResult {
            side: PlacementSide::Embedded,
            bounds: None,
        };
    };

    let max_h = (work.size.height - SCREEN_MARGIN_PX * 2.0).max(180.0);
    let height = desired_preview_height.min(max_h);
    let min_y = work.top() + SCREEN_MARGIN_PX;
    let max_y = (work.bottom() - SCREEN_MARGIN_PX - height).max(min_y);
    let ideal_y = panel_bounds.top() + selected_row_offset_y - 24.0;

    PreviewAnchorResult {
        side,
        bounds: Some(Rect::new(x, ideal_y.clamp(min_y, max_y), width, height)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn multi_monitor_setup() -> Vec<DisplayWorkArea> {
        vec![
            // Left secondary monitor with negative X coordinates
            DisplayWorkArea {
                id: "left".into(),
                work_area: Rect::new(-1920.0, 0.0, 1920.0, 1040.0),
                scale_factor: 1.5,
                is_primary: false,
            },
            // Primary monitor with taskbar at bottom
            DisplayWorkArea {
                id: "primary".into(),
                work_area: Rect::new(0.0, 0.0, 1920.0, 1040.0),
                scale_factor: 1.0,
                is_primary: true,
            },
        ]
    }

    #[test]
    fn places_below_caret_and_flips_above_near_bottom_edge() {
        let displays = multi_monitor_setup();
        let panel = Size {
            width: 480.0,
            height: 420.0,
        };

        // Mid-screen caret -> below
        let below = compute_panel_bounds(
            PanelPlacementMode::CaretFirst,
            panel,
            Some(Rect::new(400.0, 300.0, 2.0, 20.0)),
            None,
            None,
            &displays,
        );
        assert_eq!(below.origin.y, 320.0 + CARET_GAP_PX);

        // Near bottom edge -> flips cleanly above caret
        let above = compute_panel_bounds(
            PanelPlacementMode::CaretFirst,
            panel,
            Some(Rect::new(400.0, 900.0, 2.0, 20.0)),
            None,
            None,
            &displays,
        );
        assert_eq!(above.origin.y, 900.0 - CARET_GAP_PX - 420.0);
        assert!(above.bottom() <= 1040.0 - SCREEN_MARGIN_PX);
    }

    #[test]
    fn supports_negative_coordinates_and_preview_left_flip() {
        let displays = multi_monitor_setup();
        let panel = Size {
            width: 480.0,
            height: 420.0,
        };

        // Caret near right edge of negative-coordinate left monitor
        let p = compute_panel_bounds(
            PanelPlacementMode::CaretFirst,
            panel,
            Some(Rect::new(-100.0, 200.0, 2.0, 20.0)),
            None,
            None,
            &displays,
        );
        assert!(p.left() >= -1920.0 + SCREEN_MARGIN_PX);
        assert!(p.right() <= 0.0 - SCREEN_MARGIN_PX);

        // Preview has no space on right of left monitor -> flips to Left side
        let preview = compute_preview_bounds(
            p,
            80.0,
            320.0,
            320.0,
            PreviewDisplayMode::FloatingBubble,
            &displays,
        );
        assert_eq!(preview.side, PlacementSide::Left);
        let pb = preview.bounds.unwrap();
        assert!(pb.right() <= p.left());
        assert!(pb.left() >= -1920.0 + SCREEN_MARGIN_PX);
    }

    #[test]
    fn falls_back_to_embedded_preview_on_narrow_screen() {
        let narrow = vec![DisplayWorkArea {
            id: "tiny".into(),
            work_area: Rect::new(0.0, 0.0, 640.0, 480.0),
            scale_factor: 1.0,
            is_primary: true,
        }];
        let p = Rect::new(80.0, 30.0, 480.0, 420.0);
        let preview = compute_preview_bounds(
            p,
            40.0,
            320.0,
            320.0,
            PreviewDisplayMode::FloatingBubble,
            &narrow,
        );
        assert_eq!(preview.side, PlacementSide::Embedded);
        assert!(preview.bounds.is_none());
    }
}
