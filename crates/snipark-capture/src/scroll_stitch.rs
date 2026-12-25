use crate::model::PixelBuffer;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollDirection {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone)]
pub struct StitchConfig {
    pub direction: ScrollDirection,
    pub max_extent: u32,
    pub max_bytes: usize,
    pub min_shift: u32,
    pub max_shift_ratio: f32,
    pub max_diff_per_pixel: f32,
    pub fixed_band_threshold: f32,
    pub stop_duplicate_limit: u32,
}

impl Default for StitchConfig {
    fn default() -> Self {
        Self {
            direction: ScrollDirection::Vertical,
            max_extent: 24_000,
            max_bytes: 256 * 1024 * 1024,
            min_shift: 4,
            max_shift_ratio: 0.85,
            max_diff_per_pixel: 14.0,
            fixed_band_threshold: 1.8,
            stop_duplicate_limit: 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StitchStepOutcome {
    Initial,
    ExtendedForward {
        delta: u32,
        total_width: u32,
        total_height: u32,
    },
    ExtendedReverse {
        delta: u32,
        total_width: u32,
        total_height: u32,
    },
    /// User scrolled back over content already stitched in the canvas (zero duplication;
    /// `viewport_offset` tracks the live capture box position for the green preview box).
    ViewportMoved {
        viewport_offset: u32,
        total_width: u32,
        total_height: u32,
    },
    DuplicateOrStopped,
    MatchFailed,
    BudgetReached {
        total_width: u32,
        total_height: u32,
    },
}

/// Live preview bitmap plus exact normalized `[start, end]` viewport slice for painting PixPin's
/// green current-viewport rectangle directly on top of the stitched preview strip.
#[derive(Debug, Clone)]
pub struct ScrollPreviewFrame {
    pub image: PixelBuffer,
    pub total_width: u32,
    pub total_height: u32,
    pub viewport_start_frac: f32,
    pub viewport_end_frac: f32,
    pub direction: ScrollDirection,
}

/// Bidirectional Vertical & Horizontal scrolling screenshot stitcher (`doc/12-capture.md`).
///
/// - Supports forward scrolling (Down / Right), backtracking over already-captured content with
///   zero duplication, and reverse extension (Up / Left) prepending before the start.
/// - Automatically excludes sticky headers/footers (Vertical) or sticky sidebars (Horizontal).
/// - Tracks exact `viewport_offset` so the live preview strip renders a bright green rectangle
///   around the currently visible slice (matching PixPin).
pub struct ScrollStitcher {
    config: StitchConfig,
    frame_w: u32,
    frame_h: u32,
    /// Sticky leading band (top header for Vertical, left sidebar for Horizontal).
    leading_band: u32,
    /// Sticky trailing band (bottom footer for Vertical, right sidebar for Horizontal).
    trailing_band: u32,
    canvas_w: u32,
    canvas_h: u32,
    canvas_rgba: Vec<u8>,
    /// Start coordinate along the scroll axis where `last_frame` sits inside the stitched canvas.
    viewport_offset: u32,
    last_frame: PixelBuffer,
    frame_count: u32,
    stopped_streak: u32,
}

impl ScrollStitcher {
    pub fn new(initial: PixelBuffer, config: StitchConfig) -> Self {
        let frame_w = initial.width;
        let frame_h = initial.height;
        let canvas_rgba = initial.rgba.clone();
        Self {
            config,
            frame_w,
            frame_h,
            leading_band: 0,
            trailing_band: 0,
            canvas_w: frame_w,
            canvas_h: frame_h,
            canvas_rgba,
            viewport_offset: 0,
            last_frame: initial,
            frame_count: 1,
            stopped_streak: 0,
        }
    }

    pub fn direction(&self) -> ScrollDirection {
        self.config.direction
    }

    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }

    pub fn leading_static_band(&self) -> u32 {
        self.leading_band
    }

    pub fn trailing_static_band(&self) -> u32 {
        self.trailing_band
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.canvas_w, self.canvas_h)
    }

    pub fn current_width(&self) -> u32 {
        self.canvas_w
    }

    pub fn current_height(&self) -> u32 {
        self.canvas_h
    }

    pub fn viewport_offset(&self) -> u32 {
        self.viewport_offset
    }

    pub fn is_scroll_stopped(&self) -> bool {
        self.stopped_streak >= self.config.stop_duplicate_limit
    }

    fn frame_axis_len(&self) -> u32 {
        match self.config.direction {
            ScrollDirection::Vertical => self.frame_h,
            ScrollDirection::Horizontal => self.frame_w,
        }
    }

    fn canvas_axis_len(&self) -> u32 {
        match self.config.direction {
            ScrollDirection::Vertical => self.canvas_h,
            ScrollDirection::Horizontal => self.canvas_w,
        }
    }

    fn bytes_per_axis_slice(&self) -> usize {
        match self.config.direction {
            ScrollDirection::Vertical => (self.frame_w as usize) * 4,
            ScrollDirection::Horizontal => (self.frame_h as usize) * 4,
        }
    }

    pub fn push_frame(&mut self, next: &PixelBuffer) -> StitchStepOutcome {
        let dir = self.config.direction;
        let axis_len = self.frame_axis_len();
        if next.width != self.frame_w || next.height != self.frame_h || axis_len < 12 {
            return StitchStepOutcome::MatchFailed;
        }

        // Fast whole-frame stationary check
        let whole_diff = frame_motion_diff(&self.last_frame, next);
        if whole_diff < self.config.fixed_band_threshold {
            self.stopped_streak = self.stopped_streak.saturating_add(1);
            return StitchStepOutcome::DuplicateOrStopped;
        }

        // Detect sticky leading/trailing bars along the scroll axis
        let (det_lead, det_trail) = detect_static_bands(
            &self.last_frame,
            next,
            dir,
            self.config.fixed_band_threshold,
        );
        if self.frame_count == 1 {
            self.leading_band = det_lead;
            self.trailing_band = det_trail;
        } else {
            self.leading_band = self.leading_band.min(det_lead);
            self.trailing_band = self.trailing_band.min(det_trail);
        }

        let interior_start = self.leading_band;
        let interior_end = axis_len.saturating_sub(self.trailing_band);
        if interior_end <= interior_start + self.config.min_shift + 4 {
            return StitchStepOutcome::MatchFailed;
        }
        let interior_len = interior_end - interior_start;
        let max_shift = ((interior_len as f32) * self.config.max_shift_ratio)
            .floor()
            .max(self.config.min_shift as f32) as u32;
        let max_shift = max_shift.min(interior_len.saturating_sub(4));

        // 2-stage bidirectional signed shift estimation:
        // delta > 0 => scrolled forward (Down / Right)
        // delta < 0 => scrolled reverse (Up / Left)
        let Some((delta, score)) = estimate_signed_shift(
            &self.last_frame,
            next,
            dir,
            interior_start,
            interior_end,
            self.config.min_shift,
            max_shift,
        ) else {
            return StitchStepOutcome::MatchFailed;
        };
        if score > self.config.max_diff_per_pixel || delta == 0 {
            return StitchStepOutcome::MatchFailed;
        }

        let stitched_len = self.canvas_axis_len();
        let next_pos = self.viewport_offset as i64 + delta as i64;
        let frame_len_i64 = axis_len as i64;
        let stitched_len_i64 = stitched_len as i64;

        // Case 1: Backtracked entirely within already-stitched bounds -> zero duplication!
        if next_pos >= 0 && next_pos + frame_len_i64 <= stitched_len_i64 {
            self.viewport_offset = next_pos as u32;
            self.last_frame = next.clone();
            self.frame_count += 1;
            self.stopped_streak = 0;
            return StitchStepOutcome::ViewportMoved {
                viewport_offset: self.viewport_offset,
                total_width: self.canvas_w,
                total_height: self.canvas_h,
            };
        }

        let slice_bytes = self.bytes_per_axis_slice().max(4);
        let max_extra_len = self.config.max_extent.saturating_sub(stitched_len);
        let max_extra_bytes =
            (self.config.max_bytes.saturating_sub(self.canvas_rgba.len()) / slice_bytes) as u32;
        let budget_extra = max_extra_len.min(max_extra_bytes);

        if next_pos + frame_len_i64 > stitched_len_i64 {
            // Case 2: Extend forward (Down for Vertical, Right for Horizontal)
            let needed = (next_pos + frame_len_i64 - stitched_len_i64) as u32;
            let allowed = needed.min(budget_extra);
            if allowed == 0 {
                return StitchStepOutcome::BudgetReached {
                    total_width: self.canvas_w,
                    total_height: self.canvas_h,
                };
            }
            let src_start = interior_end.saturating_sub(needed);
            self.append_forward_slices(next, src_start, allowed);
            self.viewport_offset = self.canvas_axis_len().saturating_sub(axis_len);
            self.last_frame = next.clone();
            self.frame_count += 1;
            self.stopped_streak = 0;
            if allowed < needed {
                StitchStepOutcome::BudgetReached {
                    total_width: self.canvas_w,
                    total_height: self.canvas_h,
                }
            } else {
                StitchStepOutcome::ExtendedForward {
                    delta: allowed,
                    total_width: self.canvas_w,
                    total_height: self.canvas_h,
                }
            }
        } else {
            // Case 3: Extend reverse (Up for Vertical, Left for Horizontal)
            let needed = (-next_pos) as u32;
            let allowed = needed.min(budget_extra);
            if allowed == 0 {
                return StitchStepOutcome::BudgetReached {
                    total_width: self.canvas_w,
                    total_height: self.canvas_h,
                };
            }
            // Newly revealed leading strip starts right after the sticky leading bar in `next`.
            // If budget-clamped (`allowed < needed`), keep the innermost `allowed` slices contiguous
            // with the existing canvas top/left edge.
            let src_start = interior_start + (needed - allowed);
            self.prepend_reverse_slices(next, src_start, allowed);
            self.viewport_offset = 0;
            self.last_frame = next.clone();
            self.frame_count += 1;
            self.stopped_streak = 0;
            if allowed < needed {
                StitchStepOutcome::BudgetReached {
                    total_width: self.canvas_w,
                    total_height: self.canvas_h,
                }
            } else {
                StitchStepOutcome::ExtendedReverse {
                    delta: allowed,
                    total_width: self.canvas_w,
                    total_height: self.canvas_h,
                }
            }
        }
    }

    fn append_forward_slices(&mut self, next: &PixelBuffer, src_start: u32, count: u32) {
        match self.config.direction {
            ScrollDirection::Vertical => {
                let row_bytes = (self.canvas_w as usize) * 4;
                let trail = self.trailing_band.min(self.canvas_h);
                if trail > 0 {
                    let trim = (trail as usize) * row_bytes;
                    let new_len = self.canvas_rgba.len().saturating_sub(trim);
                    self.canvas_rgba.truncate(new_len);
                    self.canvas_h -= trail;
                }
                let start_b = (src_start as usize) * row_bytes;
                let copy_b = (count as usize) * row_bytes;
                self.canvas_rgba
                    .extend_from_slice(&next.rgba[start_b..start_b + copy_b]);
                self.canvas_h += count;
                if self.trailing_band > 0 {
                    let f_start = ((self.frame_h - self.trailing_band) as usize) * row_bytes;
                    self.canvas_rgba.extend_from_slice(&next.rgba[f_start..]);
                    self.canvas_h += self.trailing_band;
                }
            }
            ScrollDirection::Horizontal => {
                let old_w = self.canvas_w as usize;
                let trail = self.trailing_band.min(self.canvas_w) as usize;
                let keep_old = old_w.saturating_sub(trail);
                let add_cols = count as usize;
                let new_w = keep_old + add_cols + (self.trailing_band as usize);
                let h = self.canvas_h as usize;
                let mut rebuilt = vec![0u8; new_w * h * 4];

                let old_stride = old_w * 4;
                let next_stride = (next.width as usize) * 4;
                let new_stride = new_w * 4;
                let src_off = (src_start as usize) * 4;
                let add_bytes = add_cols * 4;
                let trail_bytes = (self.trailing_band as usize) * 4;
                let trail_src_off = ((self.frame_w - self.trailing_band) as usize) * 4;

                for y in 0..h {
                    let dst_row = y * new_stride;
                    let old_row = y * old_stride;
                    let next_row = y * next_stride;
                    let keep_bytes = keep_old * 4;
                    rebuilt[dst_row..dst_row + keep_bytes]
                        .copy_from_slice(&self.canvas_rgba[old_row..old_row + keep_bytes]);
                    rebuilt[dst_row + keep_bytes..dst_row + keep_bytes + add_bytes]
                        .copy_from_slice(
                            &next.rgba[next_row + src_off..next_row + src_off + add_bytes],
                        );
                    if trail_bytes > 0 {
                        let t_dst = dst_row + keep_bytes + add_bytes;
                        rebuilt[t_dst..t_dst + trail_bytes].copy_from_slice(
                            &next.rgba
                                [next_row + trail_src_off..next_row + trail_src_off + trail_bytes],
                        );
                    }
                }
                self.canvas_rgba = rebuilt;
                self.canvas_w = new_w as u32;
            }
        }
    }

    fn prepend_reverse_slices(&mut self, next: &PixelBuffer, src_start: u32, count: u32) {
        match self.config.direction {
            ScrollDirection::Vertical => {
                let row_bytes = (self.canvas_w as usize) * 4;
                let lead = self.leading_band.min(self.canvas_h) as usize;
                let lead_bytes = lead * row_bytes;
                let add_bytes = (count as usize) * row_bytes;
                let existing_tail_bytes = self.canvas_rgba.len().saturating_sub(lead_bytes);
                let mut rebuilt = Vec::with_capacity(lead_bytes + add_bytes + existing_tail_bytes);
                if lead_bytes > 0 {
                    rebuilt.extend_from_slice(&next.rgba[..lead_bytes]);
                }
                let src_b = (src_start as usize) * row_bytes;
                rebuilt.extend_from_slice(&next.rgba[src_b..src_b + add_bytes]);
                rebuilt.extend_from_slice(&self.canvas_rgba[lead_bytes..]);
                self.canvas_rgba = rebuilt;
                self.canvas_h += count;
            }
            ScrollDirection::Horizontal => {
                let old_w = self.canvas_w as usize;
                let lead = self.leading_band.min(self.canvas_w) as usize;
                let add_cols = count as usize;
                let tail_old_cols = old_w.saturating_sub(lead);
                let new_w = lead + add_cols + tail_old_cols;
                let h = self.canvas_h as usize;
                let mut rebuilt = vec![0u8; new_w * h * 4];

                let old_stride = old_w * 4;
                let next_stride = (next.width as usize) * 4;
                let new_stride = new_w * 4;
                let lead_bytes = lead * 4;
                let src_off = (src_start as usize) * 4;
                let add_bytes = add_cols * 4;
                let tail_bytes = tail_old_cols * 4;

                for y in 0..h {
                    let dst_row = y * new_stride;
                    let old_row = y * old_stride;
                    let next_row = y * next_stride;
                    if lead_bytes > 0 {
                        rebuilt[dst_row..dst_row + lead_bytes]
                            .copy_from_slice(&next.rgba[next_row..next_row + lead_bytes]);
                    }
                    rebuilt[dst_row + lead_bytes..dst_row + lead_bytes + add_bytes]
                        .copy_from_slice(
                            &next.rgba[next_row + src_off..next_row + src_off + add_bytes],
                        );
                    rebuilt[dst_row + lead_bytes + add_bytes
                        ..dst_row + lead_bytes + add_bytes + tail_bytes]
                        .copy_from_slice(
                            &self.canvas_rgba
                                [old_row + lead_bytes..old_row + lead_bytes + tail_bytes],
                        );
                }
                self.canvas_rgba = rebuilt;
                self.canvas_w = new_w as u32;
            }
        }
    }

    /// Builds a live preview strip directly from `canvas_rgba` plus exact normalized
    /// `[viewport_start_frac, viewport_end_frac]` so `ScrollPreviewView` can render PixPin's
    /// green current-viewport rectangle accurately during forward AND reverse scrolling.
    pub fn preview_frame(&self, target_cross_px: u32, max_axis_px: u32) -> ScrollPreviewFrame {
        let dir = self.config.direction;
        let src_w = self.canvas_w;
        let src_h = self.canvas_h;
        if target_cross_px == 0 || max_axis_px == 0 || src_w == 0 || src_h == 0 {
            return ScrollPreviewFrame {
                image: PixelBuffer::solid(1, 1, 0, 0, 0, 255),
                total_width: src_w,
                total_height: src_h,
                viewport_start_frac: 0.0,
                viewport_end_frac: 1.0,
                direction: dir,
            };
        }

        match dir {
            ScrollDirection::Vertical => {
                let dst_w = target_cross_px;
                let full_scaled_h = ((src_h as f32 * dst_w as f32) / src_w as f32)
                    .round()
                    .max(1.0) as u32;
                let dst_h = full_scaled_h.min(max_axis_px);

                let (src_y_start, src_h_span) = if full_scaled_h <= max_axis_px {
                    (0u32, src_h)
                } else {
                    let covered = ((dst_h as f32 * src_w as f32) / dst_w as f32)
                        .round()
                        .clamp(1.0, src_h as f32) as u32;
                    // Keep the live viewport centered/visible inside the cropped preview window
                    let vp_mid = self.viewport_offset + self.frame_h / 2;
                    let ideal_start = vp_mid.saturating_sub(covered / 2);
                    let start = ideal_start.min(src_h.saturating_sub(covered));
                    (start, covered.min(src_h.saturating_sub(start)).max(1))
                };

                let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
                for dy in 0..dst_h {
                    let rel_y = ((dy as f32 + 0.5) * src_h_span as f32 / dst_h as f32)
                        .floor()
                        .min((src_h_span - 1) as f32) as u32;
                    let sy = (src_y_start + rel_y).min(src_h - 1) as usize;
                    let src_row = sy * src_w as usize;
                    let dst_row = dy as usize * dst_w as usize;
                    for dx in 0..dst_w {
                        let sx = ((dx as f32 + 0.5) * src_w as f32 / dst_w as f32)
                            .floor()
                            .min((src_w - 1) as f32) as usize;
                        let si = (src_row + sx) * 4;
                        let di = (dst_row + dx as usize) * 4;
                        out[di..di + 4].copy_from_slice(&self.canvas_rgba[si..si + 4]);
                    }
                }

                let vp_start = ((self.viewport_offset as f32 - src_y_start as f32)
                    / src_h_span as f32)
                    .clamp(0.0, 1.0);
                let vp_end = (((self.viewport_offset + self.frame_h) as f32 - src_y_start as f32)
                    / src_h_span as f32)
                    .clamp(vp_start, 1.0);

                ScrollPreviewFrame {
                    image: PixelBuffer {
                        width: dst_w,
                        height: dst_h,
                        rgba: out,
                    },
                    total_width: src_w,
                    total_height: src_h,
                    viewport_start_frac: vp_start,
                    viewport_end_frac: vp_end,
                    direction: dir,
                }
            }
            ScrollDirection::Horizontal => {
                let dst_h = target_cross_px;
                let full_scaled_w = ((src_w as f32 * dst_h as f32) / src_h as f32)
                    .round()
                    .max(1.0) as u32;
                let dst_w = full_scaled_w.min(max_axis_px);

                let (src_x_start, src_w_span) = if full_scaled_w <= max_axis_px {
                    (0u32, src_w)
                } else {
                    let covered = ((dst_w as f32 * src_h as f32) / dst_h as f32)
                        .round()
                        .clamp(1.0, src_w as f32) as u32;
                    let vp_mid = self.viewport_offset + self.frame_w / 2;
                    let ideal_start = vp_mid.saturating_sub(covered / 2);
                    let start = ideal_start.min(src_w.saturating_sub(covered));
                    (start, covered.min(src_w.saturating_sub(start)).max(1))
                };

                let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
                for dy in 0..dst_h {
                    let sy = ((dy as f32 + 0.5) * src_h as f32 / dst_h as f32)
                        .floor()
                        .min((src_h - 1) as f32) as usize;
                    let src_row = sy * src_w as usize;
                    let dst_row = dy as usize * dst_w as usize;
                    for dx in 0..dst_w {
                        let rel_x = ((dx as f32 + 0.5) * src_w_span as f32 / dst_w as f32)
                            .floor()
                            .min((src_w_span - 1) as f32)
                            as u32;
                        let sx = (src_x_start + rel_x).min(src_w - 1) as usize;
                        let si = (src_row + sx) * 4;
                        let di = (dst_row + dx as usize) * 4;
                        out[di..di + 4].copy_from_slice(&self.canvas_rgba[si..si + 4]);
                    }
                }

                let vp_start = ((self.viewport_offset as f32 - src_x_start as f32)
                    / src_w_span as f32)
                    .clamp(0.0, 1.0);
                let vp_end = (((self.viewport_offset + self.frame_w) as f32 - src_x_start as f32)
                    / src_w_span as f32)
                    .clamp(vp_start, 1.0);

                ScrollPreviewFrame {
                    image: PixelBuffer {
                        width: dst_w,
                        height: dst_h,
                        rgba: out,
                    },
                    total_width: src_w,
                    total_height: src_h,
                    viewport_start_frac: vp_start,
                    viewport_end_frac: vp_end,
                    direction: dir,
                }
            }
        }
    }

    pub fn current_image(&self) -> PixelBuffer {
        PixelBuffer {
            width: self.canvas_w,
            height: self.canvas_h,
            rgba: self.canvas_rgba.clone(),
        }
    }

    pub fn finalize(self) -> PixelBuffer {
        PixelBuffer {
            width: self.canvas_w,
            height: self.canvas_h,
            rgba: self.canvas_rgba,
        }
    }
}

pub const SCROLL_PREVIEW_CHROME_PX: f32 = 4.0;

/// Computes the logical `(width, height)` of the live scrolling preview strip window:
/// - Vertical: fixed readable preview width beside the capture frame, growing taller dynamically.
/// - Horizontal: fixed readable preview height below/above the capture frame, growing wider dynamically.
pub fn compute_scroll_preview_window_size(
    direction: ScrollDirection,
    total_w: u32,
    total_h: u32,
    logical_capture_w: f32,
    logical_capture_h: f32,
    max_win_w: f32,
    max_win_h: f32,
) -> (f32, f32) {
    match direction {
        ScrollDirection::Vertical => {
            let inner_w = (logical_capture_w * 0.44)
                .clamp(160.0, 260.0)
                .min((max_win_w - SCROLL_PREVIEW_CHROME_PX).max(120.0));
            let aspect_h = if total_w == 0 {
                inner_w
            } else {
                inner_w * (total_h.max(1) as f32 / total_w as f32)
            };
            let max_h = max_win_h.max(120.0);
            (
                (inner_w + SCROLL_PREVIEW_CHROME_PX).round(),
                (aspect_h + SCROLL_PREVIEW_CHROME_PX)
                    .clamp(64.0, max_h)
                    .round(),
            )
        }
        ScrollDirection::Horizontal => {
            let inner_h = (logical_capture_h * 0.42)
                .clamp(110.0, 210.0)
                .min((max_win_h - SCROLL_PREVIEW_CHROME_PX).max(96.0));
            let aspect_w = if total_h == 0 {
                inner_h
            } else {
                inner_h * (total_w.max(1) as f32 / total_h as f32)
            };
            let max_w = max_win_w.max(160.0);
            (
                (aspect_w + SCROLL_PREVIEW_CHROME_PX)
                    .clamp(80.0, max_w)
                    .round(),
                (inner_h + SCROLL_PREVIEW_CHROME_PX).round(),
            )
        }
    }
}

/// Computes an adaptive wheel notch count sized to the capture box's logical scroll-axis extent
/// so auto-scroll advances ~30–45% of the frame smoothly without ever overshooting overlap.
pub fn adaptive_scroll_notches(frame_axis_px: u32, scale_factor: f32) -> i32 {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let logical_extent = frame_axis_px as f32 / scale;
    if logical_extent < 220.0 {
        1
    } else if logical_extent < 420.0 {
        2
    } else if logical_extent < 700.0 {
        3
    } else {
        4
    }
}

/// Computes fast sampled mean RGB absolute difference between two equal-sized frames
/// (used both for scroll-stop detection and smooth-scroll frame-settling stabilization).
pub fn frame_motion_diff(a: &PixelBuffer, b: &PixelBuffer) -> f32 {
    if a.width != b.width || a.height != b.height || a.width == 0 || a.height == 0 {
        return 255.0;
    }
    let step_x = (a.width / 80).max(1) as usize;
    let step_y = (a.height / 64).max(1) as usize;
    let w = a.width as usize;
    let h = a.height as usize;
    let mut sum = 0u64;
    let mut samples = 0u64;
    let mut y = 0usize;
    while y < h {
        let row = y * w;
        let mut x = 0usize;
        while x < w {
            let i = (row + x) * 4;
            sum += a.rgba[i].abs_diff(b.rgba[i]) as u64
                + a.rgba[i + 1].abs_diff(b.rgba[i + 1]) as u64
                + a.rgba[i + 2].abs_diff(b.rgba[i + 2]) as u64;
            samples += 3;
            x += step_x;
        }
        y += step_y;
    }
    if samples == 0 {
        0.0
    } else {
        sum as f32 / samples as f32
    }
}

fn slice_mean_abs_diff(
    a: &PixelBuffer,
    b: &PixelBuffer,
    dir: ScrollDirection,
    idx_a: u32,
    idx_b: u32,
    cross_step: usize,
) -> f32 {
    let mut sum = 0u64;
    let mut samples = 0u64;
    match dir {
        ScrollDirection::Vertical => {
            let w = a.width as usize;
            let off_a = (idx_a as usize) * w * 4;
            let off_b = (idx_b as usize) * w * 4;
            let mut x = 0usize;
            while x < w {
                let ia = off_a + x * 4;
                let ib = off_b + x * 4;
                sum += a.rgba[ia].abs_diff(b.rgba[ib]) as u64
                    + a.rgba[ia + 1].abs_diff(b.rgba[ib + 1]) as u64
                    + a.rgba[ia + 2].abs_diff(b.rgba[ib + 2]) as u64;
                samples += 3;
                x += cross_step;
            }
        }
        ScrollDirection::Horizontal => {
            let w = a.width as usize;
            let h = a.height as usize;
            let xa = idx_a as usize;
            let xb = idx_b as usize;
            let mut y = 0usize;
            while y < h {
                let row = y * w;
                let ia = (row + xa) * 4;
                let ib = (row + xb) * 4;
                sum += a.rgba[ia].abs_diff(b.rgba[ib]) as u64
                    + a.rgba[ia + 1].abs_diff(b.rgba[ib + 1]) as u64
                    + a.rgba[ia + 2].abs_diff(b.rgba[ib + 2]) as u64;
                samples += 3;
                y += cross_step;
            }
        }
    }
    if samples == 0 {
        0.0
    } else {
        sum as f32 / samples as f32
    }
}

fn detect_static_bands(
    prev: &PixelBuffer,
    next: &PixelBuffer,
    dir: ScrollDirection,
    threshold: f32,
) -> (u32, u32) {
    let (axis_len, cross_len) = match dir {
        ScrollDirection::Vertical => (prev.height, prev.width),
        ScrollDirection::Horizontal => (prev.width, prev.height),
    };
    let max_band = axis_len / 3;
    let step = (cross_len / 96).max(1) as usize;

    let mut lead = 0u32;
    while lead < max_band && slice_mean_abs_diff(prev, next, dir, lead, lead, step) <= threshold {
        lead += 1;
    }
    let mut trail = 0u32;
    while trail < max_band {
        let idx = axis_len - 1 - trail;
        if slice_mean_abs_diff(prev, next, dir, idx, idx, step) <= threshold {
            trail += 1;
        } else {
            break;
        }
    }
    (lead, trail)
}

/// Computes compact 1D per-slice projections (`[mean_r, mean_g, mean_b, edge_energy]`) along the
/// scroll axis for O(1)-per-slice coarse bidirectional screening across `[-max_shift..+max_shift]`.
fn compute_slice_signatures(
    buf: &PixelBuffer,
    dir: ScrollDirection,
    start: u32,
    end: u32,
) -> Vec<[f32; 4]> {
    let len = end.saturating_sub(start) as usize;
    let mut sigs = Vec::with_capacity(len);
    let cross_len = match dir {
        ScrollDirection::Vertical => buf.width as usize,
        ScrollDirection::Horizontal => buf.height as usize,
    };
    let step = (cross_len / 96).max(1);
    let w = buf.width as usize;

    for idx in start..end {
        let mut sr = 0u64;
        let mut sg = 0u64;
        let mut sb = 0u64;
        let mut edge = 0u64;
        let mut count = 0u64;
        let mut prev_luma: Option<u8> = None;

        let mut c = 0usize;
        while c < cross_len {
            let p = match dir {
                ScrollDirection::Vertical => ((idx as usize) * w + c) * 4,
                ScrollDirection::Horizontal => (c * w + (idx as usize)) * 4,
            };
            let r = buf.rgba[p];
            let g = buf.rgba[p + 1];
            let b = buf.rgba[p + 2];
            sr += r as u64;
            sg += g as u64;
            sb += b as u64;
            let luma = ((u16::from(r) * 77 + u16::from(g) * 150 + u16::from(b) * 29) >> 8) as u8;
            if let Some(pl) = prev_luma {
                edge += luma.abs_diff(pl) as u64;
            }
            prev_luma = Some(luma);
            count += 1;
            c += step;
        }
        let inv = if count > 0 { 1.0 / count as f32 } else { 0.0 };
        sigs.push([
            sr as f32 * inv,
            sg as f32 * inv,
            sb as f32 * inv,
            edge as f32 * inv,
        ]);
    }
    sigs
}

fn signature_overlap_score(prev_sig: &[[f32; 4]], next_sig: &[[f32; 4]], delta: i32) -> f32 {
    let n = prev_sig.len();
    let d = delta.unsigned_abs() as usize;
    if d >= n {
        return f32::MAX;
    }
    let overlap = n - d;
    let (p_off, n_off) = if delta > 0 { (d, 0) } else { (0, d) };
    let step = (overlap / 72).max(1);
    let mut sum = 0.0f32;
    let mut cnt = 0u32;
    let mut i = 0usize;
    while i < overlap {
        let a = prev_sig[p_off + i];
        let b = next_sig[n_off + i];
        sum += (a[0] - b[0]).abs()
            + (a[1] - b[1]).abs()
            + (a[2] - b[2]).abs()
            + (a[3] - b[3]).abs() * 1.5;
        cnt += 1;
        i += step;
    }
    if cnt == 0 {
        f32::MAX
    } else {
        sum / (cnt as f32 * 4.5)
    }
}

fn overlap_2d_score(
    prev: &PixelBuffer,
    next: &PixelBuffer,
    dir: ScrollDirection,
    interior_start: u32,
    interior_len: u32,
    delta: i32,
    cross_step: usize,
) -> f32 {
    let d = delta.unsigned_abs();
    if d >= interior_len {
        return f32::MAX;
    }
    let overlap = interior_len - d;
    let (p_start, n_start) = if delta > 0 {
        (interior_start + d, interior_start)
    } else {
        (interior_start, interior_start + d)
    };
    let step_axis = (overlap / 64).max(1);
    let mut sum = 0.0f32;
    let mut slices = 0u32;
    let mut i = 0u32;
    while i < overlap {
        sum += slice_mean_abs_diff(prev, next, dir, p_start + i, n_start + i, cross_step);
        slices += 1;
        i += step_axis;
    }
    if slices == 0 {
        f32::MAX
    } else {
        sum / slices as f32
    }
}

fn estimate_signed_shift(
    prev: &PixelBuffer,
    next: &PixelBuffer,
    dir: ScrollDirection,
    interior_start: u32,
    interior_end: u32,
    min_shift: u32,
    max_shift: u32,
) -> Option<(i32, f32)> {
    let interior_len = interior_end.saturating_sub(interior_start);
    if interior_len <= min_shift + 4 {
        return None;
    }

    let prev_sig = compute_slice_signatures(prev, dir, interior_start, interior_end);
    let next_sig = compute_slice_signatures(next, dir, interior_start, interior_end);

    // Stage 1: Screen ALL positive and negative shifts via 1D signatures and retain top candidates
    // in BOTH directions so reverse scroll is never drowned out by periodic textures.
    let mut pos_cands: Vec<(i32, f32)> = Vec::new();
    let mut neg_cands: Vec<(i32, f32)> = Vec::new();
    for d in min_shift..=max_shift {
        let di = d as i32;
        pos_cands.push((di, signature_overlap_score(&prev_sig, &next_sig, di)));
        neg_cands.push((-di, signature_overlap_score(&prev_sig, &next_sig, -di)));
    }
    pos_cands.sort_by(|a, b| a.1.total_cmp(&b.1));
    neg_cands.sort_by(|a, b| a.1.total_cmp(&b.1));

    let cross_len = match dir {
        ScrollDirection::Vertical => prev.width,
        ScrollDirection::Horizontal => prev.height,
    };
    let coarse_step = (cross_len / 96).max(1) as usize;
    let fine_step = (cross_len / 180).max(1) as usize;

    // Stage 2: Exact 2D pixel SAD verification on top candidates from both directions.
    let mut best_delta: Option<i32> = None;
    let mut best_score = f32::MAX;

    for &(cand, _) in pos_cands.iter().take(12).chain(neg_cands.iter().take(12)) {
        let s = overlap_2d_score(
            prev,
            next,
            dir,
            interior_start,
            interior_len,
            cand,
            coarse_step,
        );
        let better = s + 0.25 < best_score
            || ((s - best_score).abs() <= 0.25
                && best_delta.is_some_and(|b| cand.unsigned_abs() < b.unsigned_abs()));
        if better {
            best_score = s;
            best_delta = Some(cand);
        }
    }

    // Stage 3: ±2px local fine refinement around winner
    if let Some(approx) = best_delta {
        let sign = approx.signum();
        let mag = approx.unsigned_abs();
        for refine_mag in mag.saturating_sub(2)..=(mag + 2).min(max_shift) {
            if refine_mag < min_shift {
                continue;
            }
            let cand = sign * (refine_mag as i32);
            let s = overlap_2d_score(
                prev,
                next,
                dir,
                interior_start,
                interior_len,
                cand,
                fine_step,
            );
            let better = s + 0.15 < best_score
                || ((s - best_score).abs() <= 0.15
                    && best_delta.is_some_and(|b| cand.unsigned_abs() < b.unsigned_abs()));
            if better {
                best_score = s;
                best_delta = Some(cand);
            }
        }
    }

    best_delta.map(|d| (d, best_score))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_long_doc(width: u32, height: u32) -> PixelBuffer {
        let mut buf = PixelBuffer::solid(width, height, 255, 255, 255, 255);
        for y in 0..height {
            let band_y = y / 10;
            for x in 0..width {
                let band_x = x / 10;
                let r = ((band_y * 53 + y * 3 + band_x * 17) % 256) as u8;
                let g = ((band_y * 97 + x * 5 + y * 7) % 256) as u8;
                let b = ((band_x * 61 + band_y * 29 + y * 11) % 256) as u8;
                let i = (y as usize * width as usize + x as usize) * 4;
                buf.rgba[i] = r;
                buf.rgba[i + 1] = g;
                buf.rgba[i + 2] = b;
                buf.rgba[i + 3] = 255;
            }
        }
        buf
    }

    fn slice_vertical_sticky(
        doc: &PixelBuffer,
        scroll_y: u32,
        view_h: u32,
        header_h: u32,
        footer_h: u32,
    ) -> PixelBuffer {
        let mut frame = PixelBuffer::solid(doc.width, view_h, 0, 0, 0, 255);
        let row_bytes = doc.width as usize * 4;
        for y in 0..header_h {
            for x in 0..doc.width {
                let i = (y as usize * doc.width as usize + x as usize) * 4;
                frame.rgba[i..i + 4].copy_from_slice(&[24, 84, 180, 255]);
            }
        }
        let interior = view_h - header_h - footer_h;
        for dy in 0..interior {
            let src_y = (scroll_y + dy).min(doc.height - 1) as usize;
            let dst_y = (header_h + dy) as usize;
            frame.rgba[dst_y * row_bytes..(dst_y + 1) * row_bytes]
                .copy_from_slice(&doc.rgba[src_y * row_bytes..(src_y + 1) * row_bytes]);
        }
        for y in (view_h - footer_h)..view_h {
            for x in 0..doc.width {
                let i = (y as usize * doc.width as usize + x as usize) * 4;
                frame.rgba[i..i + 4].copy_from_slice(&[30, 35, 45, 255]);
            }
        }
        frame
    }

    fn slice_horizontal_sticky(
        doc: &PixelBuffer,
        scroll_x: u32,
        view_w: u32,
        left_w: u32,
        right_w: u32,
    ) -> PixelBuffer {
        let mut frame = PixelBuffer::solid(view_w, doc.height, 0, 0, 0, 255);
        let interior = view_w - left_w - right_w;
        for y in 0..doc.height {
            for x in 0..left_w {
                let i = (y as usize * view_w as usize + x as usize) * 4;
                frame.rgba[i..i + 4].copy_from_slice(&[24, 84, 180, 255]);
            }
            for dx in 0..interior {
                let sx = (scroll_x + dx).min(doc.width - 1) as usize;
                let si = (y as usize * doc.width as usize + sx) * 4;
                let di = (y as usize * view_w as usize + (left_w + dx) as usize) * 4;
                frame.rgba[di..di + 4].copy_from_slice(&doc.rgba[si..si + 4]);
            }
            for x in (view_w - right_w)..view_w {
                let i = (y as usize * view_w as usize + x as usize) * 4;
                frame.rgba[i..i + 4].copy_from_slice(&[30, 35, 45, 255]);
            }
        }
        frame
    }

    #[test]
    fn vertical_forward_backtrack_no_dup_and_reverse_prepend() {
        let doc = make_long_doc(160, 480);
        // Start in the MIDDLE of the document (scroll_y = 80) so we can scroll down, back up, and ABOVE start!
        let f0 = slice_vertical_sticky(&doc, 80, 140, 18, 14);
        let f1 = slice_vertical_sticky(&doc, 120, 140, 18, 14); // +40 forward
        let f2 = slice_vertical_sticky(&doc, 95, 140, 18, 14); // -25 backtrack inside existing
        let f3 = slice_vertical_sticky(&doc, 50, 140, 18, 14); // -45 reverse prepend above start!

        let mut stitcher = ScrollStitcher::new(f0, StitchConfig::default());
        assert_eq!(
            stitcher.push_frame(&f1),
            StitchStepOutcome::ExtendedForward {
                delta: 40,
                total_width: 160,
                total_height: 180,
            }
        );
        assert_eq!(stitcher.leading_static_band(), 18);
        assert_eq!(stitcher.trailing_static_band(), 14);
        assert_eq!(stitcher.viewport_offset(), 40);

        // Backtracking inside existing stitched content moves green viewport without duplicating pixels!
        assert_eq!(
            stitcher.push_frame(&f2),
            StitchStepOutcome::ViewportMoved {
                viewport_offset: 15,
                total_width: 160,
                total_height: 180,
            }
        );
        let prev_mid = stitcher.preview_frame(80, 400);
        assert!(prev_mid.viewport_start_frac > 0.05 && prev_mid.viewport_end_frac < 0.95);

        // Scrolling ABOVE original start prepends 30 new rows while preserving sticky header at top!
        assert_eq!(
            stitcher.push_frame(&f3),
            StitchStepOutcome::ExtendedReverse {
                delta: 30,
                total_width: 160,
                total_height: 210,
            }
        );
        assert_eq!(stitcher.viewport_offset(), 0);
        let out = stitcher.finalize();
        assert_eq!(out.height, 210);
        // Sticky header preserved at y=0, newly prepended top doc row at y=18 matches doc y=50
        assert_eq!(out.sample_rgba(40, 5), [24, 84, 180, 255]);
        assert_eq!(out.sample_rgba(40, 18), doc.sample_rgba(40, 50));
        // Sticky footer preserved at bottom
        assert_eq!(out.sample_rgba(40, 205), [30, 35, 45, 255]);
    }

    #[test]
    fn horizontal_forward_backtrack_and_reverse_prepend() {
        let doc = make_long_doc(480, 140);
        let f0 = slice_horizontal_sticky(&doc, 70, 150, 16, 12);
        let f1 = slice_horizontal_sticky(&doc, 115, 150, 16, 12); // +45 right
        let f2 = slice_horizontal_sticky(&doc, 90, 150, 16, 12); // -25 left backtrack
        let f3 = slice_horizontal_sticky(&doc, 40, 150, 16, 12); // -50 left -> 30 reverse prepend

        let cfg = StitchConfig {
            direction: ScrollDirection::Horizontal,
            ..Default::default()
        };
        let mut stitcher = ScrollStitcher::new(f0, cfg);

        assert_eq!(
            stitcher.push_frame(&f1),
            StitchStepOutcome::ExtendedForward {
                delta: 45,
                total_width: 195,
                total_height: 140,
            }
        );
        assert_eq!(stitcher.leading_static_band(), 16);
        assert_eq!(stitcher.trailing_static_band(), 12);

        assert_eq!(
            stitcher.push_frame(&f2),
            StitchStepOutcome::ViewportMoved {
                viewport_offset: 20,
                total_width: 195,
                total_height: 140,
            }
        );

        assert_eq!(
            stitcher.push_frame(&f3),
            StitchStepOutcome::ExtendedReverse {
                delta: 30,
                total_width: 225,
                total_height: 140,
            }
        );
        assert_eq!(stitcher.viewport_offset(), 0);
        let prev = stitcher.preview_frame(90, 500);
        assert_eq!(prev.direction, ScrollDirection::Horizontal);
        assert!(prev.viewport_start_frac <= 0.01);
        assert!(prev.viewport_end_frac > 0.6 && prev.viewport_end_frac < 0.75);

        let out = stitcher.finalize();
        assert_eq!(out.width, 225);
        assert_eq!(out.height, 140);
        assert_eq!(out.sample_rgba(4, 50), [24, 84, 180, 255]);
        assert_eq!(out.sample_rgba(16, 50), doc.sample_rgba(40, 50));
        assert_eq!(out.sample_rgba(220, 50), [30, 35, 45, 255]);
    }

    #[test]
    fn enforces_height_budget_and_adaptive_notches() {
        let doc = make_long_doc(120, 500);
        let cfg = StitchConfig {
            max_extent: 160,
            ..Default::default()
        };
        let f0 = slice_vertical_sticky(&doc, 0, 120, 0, 0);
        let f1 = slice_vertical_sticky(&doc, 60, 120, 0, 0);

        let mut stitcher = ScrollStitcher::new(f0, cfg);
        assert_eq!(
            stitcher.push_frame(&f1),
            StitchStepOutcome::BudgetReached {
                total_width: 120,
                total_height: 160,
            }
        );
        assert_eq!(adaptive_scroll_notches(180, 1.0), 1);
        assert_eq!(adaptive_scroll_notches(360, 1.0), 2);
        assert_eq!(adaptive_scroll_notches(600, 1.0), 3);
        assert_eq!(adaptive_scroll_notches(900, 1.0), 4);
    }
}
