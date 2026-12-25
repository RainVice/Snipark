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
    pub max_extend_diff: f32,
    pub fixed_band_threshold: f32,
    pub stop_duplicate_limit: u32,
}

impl Default for StitchConfig {
    fn default() -> Self {
        Self {
            direction: ScrollDirection::Vertical,
            max_extent: 24_000,
            max_bytes: 256 * 1024 * 1024,
            min_shift: 3,
            max_shift_ratio: 0.85,
            max_diff_per_pixel: 15.0,
            max_extend_diff: 13.5,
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
/// - Locates incoming frames **directly against the ground-truth stitched canvas** around
///   `viewport_offset` with trimmed-slice 2D SAD (immune to moving scrollbars & hover highlights),
///   eliminating cumulative drift, post-scroll stalls, and reverse-scroll jumping.
/// - Supports forward scrolling (Down / Right), zero-duplication backtracking inside already
///   stitched content (`ViewportMoved`), and reverse extension (Up / Left) prepending before the
///   start while preserving true sticky headers/footers/sidebars without misclassifying blank
///   page margins.
/// - Maintains smooth preview pan hysteresis so the live preview strip and green viewport frame
///   never jump abruptly during reverse scrolling.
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
    /// Start coordinate inside scrollable canvas content (`0 ..= content_len - view_len`).
    viewport_offset: u32,
    /// Last accepted signed shift (used by anti-jump direction-reversal sanity check).
    last_delta: i32,
    /// Consecutive failed matches (triggers wider canvas re-localization so fast scrolling never stalls).
    consecutive_misses: u32,
    /// Smoothly damped start offset along the scroll axis for cropped preview rendering.
    preview_pan_offset: u32,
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
            last_delta: 0,
            consecutive_misses: 0,
            preview_pan_offset: 0,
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

    fn canvas_as_view(&self) -> CanvasView<'_> {
        CanvasView {
            width: self.canvas_w,
            height: self.canvas_h,
            rgba: &self.canvas_rgba,
        }
    }

    pub fn push_frame(&mut self, next: &PixelBuffer) -> StitchStepOutcome {
        let dir = self.config.direction;
        let axis_len = self.frame_axis_len();
        if next.width != self.frame_w || next.height != self.frame_h || axis_len < 16 {
            return StitchStepOutcome::MatchFailed;
        }

        // Fast whole-frame stationary check (tight 0.35 threshold so sparse light-mode webpages
        // with only 1-2% ink pixels scrolling never get misclassified as stationary).
        let whole_diff = frame_motion_diff(&self.last_frame, next);
        if whole_diff < 0.35 {
            self.stopped_streak = self.stopped_streak.saturating_add(1);
            return StitchStepOutcome::DuplicateOrStopped;
        }

        // Detect true sticky leading/trailing bars (trimming blank page margins so solid white
        // top/left document backgrounds are never misclassified as sticky chrome).
        // Note: when `leading_band` shrinks from `old_lead` to `new_lead`, both `content_len` and
        // `view_len` grow by the same `(old_lead - new_lead)` so `viewport_offset` stays invariant!
        let static_thresh = self.config.fixed_band_threshold.min(0.85);
        let (det_lead, det_trail) = detect_static_bands(&self.last_frame, next, dir, static_thresh);
        if self.frame_count == 1 {
            self.leading_band = det_lead;
            self.trailing_band = det_trail;
        } else {
            self.leading_band = self.leading_band.min(det_lead);
            self.trailing_band = self.trailing_band.min(det_trail);
        }

        let interior_start = self.leading_band;
        let interior_end = axis_len.saturating_sub(self.trailing_band);
        if interior_end <= interior_start + self.config.min_shift + 8 {
            return StitchStepOutcome::MatchFailed;
        }
        let view_len = interior_end - interior_start;
        let stitched_len = self.canvas_axis_len();
        let content_len = stitched_len.saturating_sub(self.leading_band + self.trailing_band);
        if content_len < view_len {
            return StitchStepOutcome::MatchFailed;
        }
        self.viewport_offset = self
            .viewport_offset
            .min(content_len.saturating_sub(view_len));

        let min_overlap = ((view_len as f32 * 0.14).round() as u32)
            .max(16)
            .min(view_len.saturating_sub(self.config.min_shift));
        let base_max_step = ((view_len as f32) * self.config.max_shift_ratio)
            .floor()
            .max(self.config.min_shift as f32) as u32;
        let max_step = if self.consecutive_misses >= 1 {
            // Widen canvas search after a missed frame so fast scroll bursts recover immediately.
            base_max_step.saturating_mul(2)
        } else {
            base_max_step
        };
        let max_step = max_step.min(content_len.saturating_add(view_len));
        if max_step < self.config.min_shift {
            return StitchStepOutcome::MatchFailed;
        }

        // Direct-canvas localization: find exact `pos` in pure scrollable canvas coordinates
        // `[-(view_len - min_overlap) ..= content_len - min_overlap]` around `viewport_offset`.
        let match_res = locate_frame_on_canvas(
            self.canvas_as_view(),
            &self.last_frame,
            next,
            dir,
            self.leading_band,
            content_len,
            interior_start,
            view_len,
            self.viewport_offset,
            self.last_delta,
            self.config.min_shift,
            max_step,
            min_overlap,
        );

        let Some(matched) = match_res else {
            self.consecutive_misses = self.consecutive_misses.saturating_add(1);
            return StitchStepOutcome::MatchFailed;
        };

        let anchor = self.viewport_offset as i32;
        let delta = matched.pos - anchor;

        // Relative anti-jitter stationary guard: stays put when zero-movement anchor fits almost
        // as well, while still accepting exact sparse-page shifts (e.g. anchor_sad=0.8 -> sad=0.05).
        let stationary_limit = (matched.sad * 1.25 + 0.25).min(matched.sad + 0.9);
        if delta.unsigned_abs() < self.config.min_shift || matched.anchor_sad <= stationary_limit {
            self.stopped_streak = self.stopped_streak.saturating_add(1);
            return StitchStepOutcome::DuplicateOrStopped;
        }

        let next_pos = matched.pos as i64;
        let view_len_i64 = view_len as i64;
        let content_len_i64 = content_len as i64;
        let is_extension = next_pos < 0 || next_pos + view_len_i64 > content_len_i64;
        let max_allowed_sad = if is_extension {
            self.config.max_extend_diff
        } else {
            self.config.max_diff_per_pixel
        };
        if matched.sad > max_allowed_sad {
            self.consecutive_misses = self.consecutive_misses.saturating_add(1);
            return StitchStepOutcome::MatchFailed;
        }

        // Anti-jump ambiguity / sudden reversal guard:
        // Require a crisp unambiguous lock before prepending in reverse or accepting a large
        // opposite-direction jump.
        let sudden_large_reversal = self.last_delta != 0
            && delta.signum() != self.last_delta.signum()
            && delta.unsigned_abs() > view_len / 3;
        if (next_pos < 0 || sudden_large_reversal)
            && matched.sad > 4.0
            && matched.second_best_sad < matched.sad + 2.0
        {
            self.consecutive_misses = self.consecutive_misses.saturating_add(1);
            return StitchStepOutcome::MatchFailed;
        }

        // Frame-to-frame agreement check ONLY when the direct-canvas match isn't already crisp
        // AND `delta` fits inside a single frame overlap (so fast scroll recovery against `canvas`
        // is never blocked by a stale `last_frame`).
        let cross_len = match dir {
            ScrollDirection::Vertical => self.frame_w,
            ScrollDirection::Horizontal => self.frame_h,
        };
        let verify_step = (cross_len / 96).max(1) as usize;
        if matched.sad > 5.5 && delta.unsigned_abs() + min_overlap <= view_len {
            let ff_sad = overlap_2d_score(
                &self.last_frame,
                next,
                dir,
                interior_start,
                view_len,
                delta,
                verify_step,
            );
            if ff_sad > (matched.sad + 7.5).max(max_allowed_sad + 4.0) {
                self.consecutive_misses = self.consecutive_misses.saturating_add(1);
                return StitchStepOutcome::MatchFailed;
            }
        }
        self.consecutive_misses = 0;

        // Case 1: Inside already-stitched bounds -> zero duplication, zero-drift green box lock!
        if next_pos >= 0 && next_pos + view_len_i64 <= content_len_i64 {
            self.viewport_offset = next_pos as u32;
            self.last_delta = delta;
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

        if next_pos + view_len_i64 > content_len_i64 {
            // Case 2: Extend forward (Down for Vertical, Right for Horizontal)
            let needed = (next_pos + view_len_i64 - content_len_i64) as u32;
            let allowed = needed.min(budget_extra);
            if allowed == 0 {
                return StitchStepOutcome::BudgetReached {
                    total_width: self.canvas_w,
                    total_height: self.canvas_h,
                };
            }
            let src_start = interior_end.saturating_sub(needed);
            self.append_forward_slices(next, src_start, allowed);
            let new_content_len = self
                .canvas_axis_len()
                .saturating_sub(self.leading_band + self.trailing_band);
            self.viewport_offset = new_content_len.saturating_sub(view_len);
            self.last_delta = delta;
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
            let src_start = interior_start + (needed - allowed);
            self.prepend_reverse_slices(next, src_start, allowed);
            // Shift pan anchor by prepended amount so the preview strip glides instead of jumping!
            self.preview_pan_offset = self.preview_pan_offset.saturating_add(allowed);
            self.viewport_offset = 0;
            self.last_delta = delta;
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

    fn update_smooth_pan(&mut self, src_axis_len: u32, covered: u32, vp_axis_len: u32) -> u32 {
        let max_start = src_axis_len.saturating_sub(covered);
        let mut pan = self.preview_pan_offset.min(max_start);
        let vp_start = self.viewport_offset;
        let vp_end = (vp_start + vp_axis_len).min(src_axis_len);
        // Keep a comfortable 10% breathing margin inside the cropped preview window so the
        // preview image stays rock-steady while backtracking and only glides when reaching edges.
        let margin = (covered / 10).min(vp_axis_len / 4);
        if vp_start < pan.saturating_add(margin) {
            pan = vp_start.saturating_sub(margin);
        } else if vp_end > pan.saturating_add(covered).saturating_sub(margin) {
            pan = vp_end
                .saturating_add(margin)
                .saturating_sub(covered)
                .min(max_start);
        }
        self.preview_pan_offset = pan;
        pan
    }

    /// Builds a live preview strip directly from `canvas_rgba` plus exact normalized
    /// `[viewport_start_frac, viewport_end_frac]` so `ScrollPreviewView` renders PixPin's
    /// green current-viewport rectangle smoothly during forward AND reverse scrolling.
    pub fn preview_frame(&mut self, target_cross_px: u32, max_axis_px: u32) -> ScrollPreviewFrame {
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
                    self.preview_pan_offset = 0;
                    (0u32, src_h)
                } else {
                    let covered = ((dst_h as f32 * src_w as f32) / dst_w as f32)
                        .round()
                        .clamp(1.0, src_h as f32) as u32;
                    let start = self.update_smooth_pan(src_h, covered, self.frame_h);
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
                    self.preview_pan_offset = 0;
                    (0u32, src_w)
                } else {
                    let covered = ((dst_w as f32 * src_h as f32) / dst_h as f32)
                        .round()
                        .clamp(1.0, src_w as f32) as u32;
                    let start = self.update_smooth_pan(src_w, covered, self.frame_w);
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

#[derive(Clone, Copy)]
struct CanvasView<'a> {
    width: u32,
    height: u32,
    rgba: &'a [u8],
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

fn slice_mean_abs_diff_view(
    a: CanvasView<'_>,
    b: CanvasView<'_>,
    dir: ScrollDirection,
    idx_a: u32,
    idx_b: u32,
    cross_step: usize,
) -> f32 {
    let mut sum = 0u64;
    let mut samples = 0u64;
    let cross = match dir {
        ScrollDirection::Vertical => a.width.min(b.width) as usize,
        ScrollDirection::Horizontal => a.height.min(b.height) as usize,
    };
    match dir {
        ScrollDirection::Vertical => {
            let off_a = (idx_a as usize) * (a.width as usize) * 4;
            let off_b = (idx_b as usize) * (b.width as usize) * 4;
            let mut x = 0usize;
            while x < cross {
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
            let aw = a.width as usize;
            let bw = b.width as usize;
            let xa = idx_a as usize;
            let xb = idx_b as usize;
            let mut y = 0usize;
            while y < cross {
                let ia = (y * aw + xa) * 4;
                let ib = (y * bw + xb) * 4;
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

fn slice_mean_abs_diff(
    a: &PixelBuffer,
    b: &PixelBuffer,
    dir: ScrollDirection,
    idx_a: u32,
    idx_b: u32,
    cross_step: usize,
) -> f32 {
    let va = CanvasView {
        width: a.width,
        height: a.height,
        rgba: &a.rgba,
    };
    let vb = CanvasView {
        width: b.width,
        height: b.height,
        rgba: &b.rgba,
    };
    slice_mean_abs_diff_view(va, vb, dir, idx_a, idx_b, cross_step)
}

/// Detects true sticky leading/trailing UI chrome while trimming blank solid document margins
/// (e.g. a white top/left page gutter identical to the scrolling interior) so blank margins
/// never get misclassified as sticky headers and cause splice jumps during reverse scrolling.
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
    if lead > 0 && lead < axis_len {
        let interior_ref = lead;
        while lead > 0 {
            let check = lead - 1;
            let same_as_prev_int =
                slice_mean_abs_diff(prev, prev, dir, check, interior_ref, step) <= threshold * 1.6;
            let same_as_next_int =
                slice_mean_abs_diff(next, next, dir, check, interior_ref, step) <= threshold * 1.6;
            if same_as_prev_int && same_as_next_int {
                lead -= 1;
            } else {
                break;
            }
        }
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
    if trail > 0 && trail < axis_len {
        let interior_ref = axis_len - 1 - trail;
        while trail > 0 {
            let check = axis_len - trail;
            let same_as_prev_int =
                slice_mean_abs_diff(prev, prev, dir, check, interior_ref, step) <= threshold * 1.6;
            let same_as_next_int =
                slice_mean_abs_diff(next, next, dir, check, interior_ref, step) <= threshold * 1.6;
            if same_as_prev_int && same_as_next_int {
                trail -= 1;
            } else {
                break;
            }
        }
    }

    (lead, trail)
}

/// Computes compact 1D per-slice projections (`[mean_r, mean_g, mean_b, edge_energy]`) along the
/// scroll axis for O(1)-per-slice coarse bidirectional screening.
fn compute_slice_signatures_raw(
    rgba: &[u8],
    width: u32,
    height: u32,
    dir: ScrollDirection,
    start: u32,
    end: u32,
) -> Vec<[f32; 4]> {
    let len = end.saturating_sub(start) as usize;
    let mut sigs = Vec::with_capacity(len);
    let cross_len = match dir {
        ScrollDirection::Vertical => width as usize,
        ScrollDirection::Horizontal => height as usize,
    };
    let step = (cross_len / 96).max(1);
    let w = width as usize;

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
            let r = rgba[p];
            let g = rgba[p + 1];
            let b = rgba[p + 2];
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

/// Evaluates how much distinct visual texture exists inside `sigs[start..start+len]`
/// (combining cross-axis edges and slice-to-slice transitions) so uniform blank bands cannot
/// hijack small-overlap shift estimation.
fn overlap_texture_energy(sigs: &[[f32; 4]], start: usize, len: usize) -> f32 {
    if len < 2 || start + len > sigs.len() {
        return 0.0;
    }
    let step = (len / 48).max(1);
    let mut sum = 0.0f32;
    let mut cnt = 0u32;
    let mut i = 0usize;
    while i < len {
        let cur = sigs[start + i];
        let mut e = cur[3];
        if i + step < len {
            let nxt = sigs[start + i + step];
            e +=
                ((cur[0] - nxt[0]).abs() + (cur[1] - nxt[1]).abs() + (cur[2] - nxt[2]).abs()) / 3.0;
        }
        sum += e;
        cnt += 1;
        i += step;
    }
    if cnt == 0 { 0.0 } else { sum / cnt as f32 }
}

fn trimmed_slice_mean(diffs: &mut [f32]) -> f32 {
    if diffs.is_empty() {
        return f32::MAX;
    }
    if diffs.len() >= 8 {
        diffs.sort_by(|a, b| a.total_cmp(b));
        // Drop the worst 15% of slices so a moving scrollbar thumb, blinking cursor, hover bar,
        // or sticky-header shadow inside the capture box never breaks frame matching.
        let keep = ((diffs.len() * 85) / 100).max(1);
        let sum: f32 = diffs[..keep].iter().sum();
        sum / keep as f32
    } else {
        let sum: f32 = diffs.iter().sum();
        sum / diffs.len() as f32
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
    let mut diffs = Vec::with_capacity(68);
    let mut i = 0u32;
    while i < overlap {
        diffs.push(slice_mean_abs_diff(
            prev,
            next,
            dir,
            p_start + i,
            n_start + i,
            cross_step,
        ));
        i += step_axis;
    }
    trimmed_slice_mean(&mut diffs)
}

#[allow(clippy::too_many_arguments)]
fn canvas_overlap_2d_score(
    canvas: CanvasView<'_>,
    next: &PixelBuffer,
    dir: ScrollDirection,
    content_start: u32,
    content_len: u32,
    interior_start: u32,
    view_len: u32,
    pos: i32,
    cross_step: usize,
) -> Option<(f32, u32)> {
    let c_start = pos.max(0) as u32;
    let c_end = (pos + view_len as i32).min(content_len as i32);
    if c_end <= c_start as i32 {
        return None;
    }
    let overlap = (c_end - c_start as i32) as u32;
    let n_start = (c_start as i32 - pos) as u32;
    let next_view = CanvasView {
        width: next.width,
        height: next.height,
        rgba: &next.rgba,
    };
    let step_axis = (overlap / 64).max(1);
    let mut diffs = Vec::with_capacity(68);
    let mut i = 0u32;
    while i < overlap {
        diffs.push(slice_mean_abs_diff_view(
            canvas,
            next_view,
            dir,
            content_start + c_start + i,
            interior_start + n_start + i,
            cross_step,
        ));
        i += step_axis;
    }
    if diffs.is_empty() {
        None
    } else {
        Some((trimmed_slice_mean(&mut diffs), overlap))
    }
}

struct CanvasMatch {
    pos: i32,
    sad: f32,
    anchor_sad: f32,
    second_best_sad: f32,
}

#[allow(clippy::too_many_arguments)]
fn locate_frame_on_canvas(
    canvas: CanvasView<'_>,
    _last_frame: &PixelBuffer,
    next: &PixelBuffer,
    dir: ScrollDirection,
    content_start: u32,
    content_len: u32,
    interior_start: u32,
    view_len: u32,
    viewport_offset: u32,
    _last_delta: i32,
    min_shift: u32,
    max_step: u32,
    min_overlap: u32,
) -> Option<CanvasMatch> {
    if view_len <= min_shift + 4 || content_len < view_len {
        return None;
    }
    let anchor = viewport_offset as i32;
    let min_pos_global = -(view_len as i32 - min_overlap as i32);
    let max_pos_global = content_len as i32 - min_overlap as i32;
    let pos_min = (anchor - max_step as i32).max(min_pos_global);
    let pos_max = (anchor + max_step as i32).min(max_pos_global);
    if pos_min > pos_max {
        return None;
    }

    // Slice range of `canvas` needed to cover all candidate positions [pos_min..=pos_max].
    let c_win_start = pos_min.max(0) as u32;
    let c_win_end = ((pos_max + view_len as i32).min(content_len as i32)).max(0) as u32;
    if c_win_end <= c_win_start {
        return None;
    }

    let canvas_sig = compute_slice_signatures_raw(
        canvas.rgba,
        canvas.width,
        canvas.height,
        dir,
        content_start + c_win_start,
        content_start + c_win_end,
    );
    let next_sig = compute_slice_signatures_raw(
        &next.rgba,
        next.width,
        next.height,
        dir,
        interior_start,
        interior_start + view_len,
    );

    let sig_score_for = |pos: i32| -> Option<f32> {
        let c_start = pos.max(0) as u32;
        let c_end = (pos + view_len as i32).min(content_len as i32);
        if c_end <= c_start as i32 {
            return None;
        }
        let overlap = (c_end - c_start as i32) as usize;
        if (overlap as u32) < min_overlap {
            return None;
        }
        let c_off = (c_start - c_win_start) as usize;
        let n_off = (c_start as i32 - pos) as usize;
        if c_off + overlap > canvas_sig.len() || n_off + overlap > next_sig.len() {
            return None;
        }
        let overlap_ratio = overlap as f32 / view_len as f32;
        // Reject ONLY truly uniform zero-texture blank fills (0.06) so normal light-mode webpages
        // with 85%+ white background and sparse thin text lines are never rejected.
        if overlap_ratio < 0.78 && overlap_texture_energy(&next_sig, n_off, overlap) < 0.06 {
            return None;
        }
        let step = (overlap / 72).max(1);
        let mut sum = 0.0f32;
        let mut cnt = 0u32;
        let mut i = 0usize;
        while i < overlap {
            let a = canvas_sig[c_off + i];
            let b = next_sig[n_off + i];
            sum += (a[0] - b[0]).abs()
                + (a[1] - b[1]).abs()
                + (a[2] - b[2]).abs()
                + (a[3] - b[3]).abs() * 1.5;
            cnt += 1;
            i += step;
        }
        if cnt == 0 {
            return None;
        }
        let raw = sum / (cnt as f32 * 4.5);
        // Gentle full-overlap preference + tiny proximity tiebreaker that breaks periodic ties
        // without overshadowing exact matches on sparse light-mode pages.
        let adj =
            raw + 0.25 * (1.0 - overlap_ratio) + 0.0012 * ((pos - anchor).unsigned_abs() as f32);
        Some(adj)
    };

    // Stage 1: Separate forward & reverse candidate buckets so neither direction is starved.
    let mut rev_cands: Vec<(i32, f32)> = Vec::new();
    let mut fwd_cands: Vec<(i32, f32)> = Vec::new();
    for pos in pos_min..=pos_max {
        let dist = (pos - anchor).unsigned_abs();
        if dist < min_shift {
            continue;
        }
        if let Some(sc) = sig_score_for(pos) {
            if pos < anchor {
                rev_cands.push((pos, sc));
            } else {
                fwd_cands.push((pos, sc));
            }
        }
    }
    rev_cands.sort_by(|a, b| a.1.total_cmp(&b.1));
    fwd_cands.sort_by(|a, b| a.1.total_cmp(&b.1));

    let cross_len = match dir {
        ScrollDirection::Vertical => next.width,
        ScrollDirection::Horizontal => next.height,
    };
    let coarse_step = (cross_len / 96).max(1) as usize;
    let fine_step = (cross_len / 180).max(1) as usize;

    let anchor_sad = canvas_overlap_2d_score(
        canvas,
        next,
        dir,
        content_start,
        content_len,
        interior_start,
        view_len,
        anchor,
        coarse_step,
    )
    .map(|(s, _)| s)
    .unwrap_or(f32::MAX);

    let effective_cost = |pos: i32, sad: f32, overlap: u32| -> f32 {
        let ratio = (overlap as f32 / view_len as f32).clamp(0.0, 1.0);
        sad + 0.30 * (1.0 - ratio) + 0.0015 * ((pos - anchor).unsigned_abs() as f32)
    };

    // Stage 2: Exact 2D verification on top forward and reverse candidates.
    let mut verified: Vec<(i32, f32, f32)> = Vec::new(); // (pos, raw_sad, eff_cost)
    for &(cand, _) in rev_cands.iter().take(12).chain(fwd_cands.iter().take(12)) {
        if let Some((sad, overlap)) = canvas_overlap_2d_score(
            canvas,
            next,
            dir,
            content_start,
            content_len,
            interior_start,
            view_len,
            cand,
            coarse_step,
        ) {
            if overlap < min_overlap {
                continue;
            }
            let eff = effective_cost(cand, sad, overlap);
            verified.push((cand, sad, eff));
        }
    }

    let (approx_pos, mut best_sad, mut best_eff) = verified
        .iter()
        .copied()
        .min_by(|a, b| a.2.total_cmp(&b.2))?;
    let mut best_pos = approx_pos;

    // Stage 3: ±2px fine-step refinement around the best verified position.
    for cand in (approx_pos - 2).max(pos_min)..=(approx_pos + 2).min(pos_max) {
        if (cand - anchor).unsigned_abs() < min_shift {
            continue;
        }
        if let Some((sad, overlap)) = canvas_overlap_2d_score(
            canvas,
            next,
            dir,
            content_start,
            content_len,
            interior_start,
            view_len,
            cand,
            fine_step,
        ) {
            if overlap < min_overlap {
                continue;
            }
            let ratio = overlap as f32 / view_len as f32;
            let c_start = cand.max(0) as u32;
            let n_off = (c_start as i32 - cand) as usize;
            if ratio < 0.78
                && n_off + overlap as usize <= next_sig.len()
                && overlap_texture_energy(&next_sig, n_off, overlap as usize) < 0.06
            {
                continue;
            }
            let eff = effective_cost(cand, sad, overlap);
            if eff + 0.05 < best_eff
                || ((eff - best_eff).abs() <= 0.05
                    && (cand - anchor).unsigned_abs() < (best_pos - anchor).unsigned_abs())
            {
                best_eff = eff;
                best_sad = sad;
                best_pos = cand;
            }
        }
    }

    // Best distinct competing peak (at least 12px away) for ambiguity / anti-jump detection.
    let second_best_sad = verified
        .iter()
        .filter(|&&(p, _, _)| (p - best_pos).unsigned_abs() >= 12)
        .map(|&(_, s, _)| s)
        .fold(f32::MAX, f32::min);

    Some(CanvasMatch {
        pos: best_pos,
        sad: best_sad,
        anchor_sad,
        second_best_sad,
    })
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
    fn reverse_scroll_stays_monotonic_with_white_margins_and_periodic_stripes() {
        // Real webpage simulation: blank white top/bottom margins + periodic card borders + unique text
        let mut doc = PixelBuffer::solid(200, 640, 250, 250, 252, 255);
        for y in 45..600 {
            let card = y / 28;
            let in_card = y % 28;
            for x in 12..188 {
                let i = (y as usize * 200 + x as usize) * 4;
                if in_card == 0 || in_card == 27 {
                    // Periodic horizontal divider every 28px!
                    doc.rgba[i..i + 4].copy_from_slice(&[210, 215, 225, 255]);
                } else if (8..=16).contains(&in_card) && x < (50 + ((card * 37) % 130)) {
                    // Distinct per-line ink signature
                    let r = ((card * 41 + x * 3) % 200) as u8;
                    let g = ((card * 23 + in_card * 9) % 200) as u8;
                    let b = ((card * 67 + x * 5) % 200) as u8;
                    doc.rgba[i..i + 4].copy_from_slice(&[r, g, b, 255]);
                }
            }
        }

        // Start at scroll_y = 60, scroll down to 240 in steps, then smoothly reverse ALL the way to 10!
        let mut st = ScrollStitcher::new(
            slice_vertical_sticky(&doc, 60, 180, 0, 0),
            StitchConfig::default(),
        );
        for &sy in &[90u32, 130, 175, 215, 240] {
            let f = slice_vertical_sticky(&doc, sy, 180, 0, 0);
            let out = st.push_frame(&f);
            assert!(
                matches!(out, StitchStepOutcome::ExtendedForward { .. }),
                "expected forward extend at sy={sy}, got {out:?}"
            );
        }
        // Blank white margins must NOT have been misclassified as sticky header/footer!
        assert_eq!(st.leading_static_band(), 0);
        assert_eq!(st.trailing_static_band(), 0);
        assert_eq!(st.current_height(), 180 + (240 - 60));

        // Reverse backtrack across the already-captured content (240 -> 60): strictly monotonic, ZERO dup!
        let mut prev_vp = st.viewport_offset();
        let saved_h = st.current_height();
        for &sy in &[220u32, 195, 165, 132, 100, 72, 60] {
            let f = slice_vertical_sticky(&doc, sy, 180, 0, 0);
            let out = st.push_frame(&f);
            assert!(
                matches!(out, StitchStepOutcome::ViewportMoved { .. }),
                "expected ViewportMoved at sy={sy}, got {out:?}"
            );
            assert_eq!(
                st.current_height(),
                saved_h,
                "must not duplicate height on reverse"
            );
            assert!(
                st.viewport_offset() < prev_vp,
                "viewport_offset jumped backward: {} -> {}",
                prev_vp,
                st.viewport_offset()
            );
            assert_eq!(st.viewport_offset(), sy - 60);
            prev_vp = st.viewport_offset();
        }

        // Continue reversing PAST the original start (60 -> 35 -> 10) -> clean reverse prepend!
        for &(sy, expected_delta) in &[(35u32, 25u32), (10u32, 25u32)] {
            let f = slice_vertical_sticky(&doc, sy, 180, 0, 0);
            let out = st.push_frame(&f);
            assert!(
                matches!(out, StitchStepOutcome::ExtendedReverse { delta, .. } if delta == expected_delta),
                "expected ExtendedReverse({expected_delta}) at sy={sy}, got {out:?}"
            );
            assert_eq!(st.viewport_offset(), 0);
        }

        let final_img = st.finalize();
        // Final stitched height covers doc[10 .. 240+180] = 410px with exact pixel match!
        assert_eq!(final_img.height, 410);
        for check_y in [20i32, 60, 120, 210, 320, 395] {
            assert_eq!(
                final_img.sample_rgba(40, check_y),
                doc.sample_rgba(40, 10 + check_y),
                "pixel mismatch at y={check_y}"
            );
        }
    }

    #[test]
    fn horizontal_reverse_scroll_stays_monotonic_with_white_margins_and_columns() {
        // Real wide table / Kanban board simulation: white margins + periodic vertical dividers + unique cells
        let mut doc = PixelBuffer::solid(640, 180, 250, 250, 252, 255);
        for x in 45..600 {
            let col = x / 32;
            let in_col = x % 32;
            for y in 12..168 {
                let i = (y as usize * 640 + x as usize) * 4;
                if in_col == 0 || in_col == 31 {
                    doc.rgba[i..i + 4].copy_from_slice(&[208, 214, 224, 255]);
                } else if (6..=24).contains(&in_col) && y < (50 + ((col * 43) % 110)) {
                    let r = ((col * 53 + y * 3) % 200) as u8;
                    let g = ((col * 29 + in_col * 7) % 200) as u8;
                    let b = ((col * 71 + y * 5) % 200) as u8;
                    doc.rgba[i..i + 4].copy_from_slice(&[r, g, b, 255]);
                }
            }
        }

        let cfg = StitchConfig {
            direction: ScrollDirection::Horizontal,
            ..Default::default()
        };
        let mut st = ScrollStitcher::new(slice_horizontal_sticky(&doc, 60, 180, 0, 0), cfg);
        for &sx in &[95u32, 140, 190, 235] {
            let f = slice_horizontal_sticky(&doc, sx, 180, 0, 0);
            let out = st.push_frame(&f);
            assert!(
                matches!(out, StitchStepOutcome::ExtendedForward { .. }),
                "expected horizontal forward extend at sx={sx}, got {out:?}"
            );
        }
        assert_eq!(st.leading_static_band(), 0);
        assert_eq!(st.trailing_static_band(), 0);
        let saved_w = st.current_width();
        assert_eq!(saved_w, 180 + (235 - 60));

        // Smooth reverse backtrack (235 -> 60): strictly monotonic, ZERO jump, ZERO dup!
        let mut prev_vp = st.viewport_offset();
        for &sx in &[210u32, 182, 150, 118, 86, 60] {
            let f = slice_horizontal_sticky(&doc, sx, 180, 0, 0);
            let out = st.push_frame(&f);
            assert!(
                matches!(out, StitchStepOutcome::ViewportMoved { .. }),
                "expected horizontal ViewportMoved at sx={sx}, got {out:?}"
            );
            assert_eq!(st.current_width(), saved_w);
            assert!(st.viewport_offset() < prev_vp);
            assert_eq!(st.viewport_offset(), sx - 60);
            prev_vp = st.viewport_offset();
        }

        // Reverse past start (60 -> 30 -> 12) -> clean reverse prepend!
        for &(sx, expected_delta) in &[(30u32, 30u32), (12u32, 18u32)] {
            let f = slice_horizontal_sticky(&doc, sx, 180, 0, 0);
            let out = st.push_frame(&f);
            assert!(
                matches!(out, StitchStepOutcome::ExtendedReverse { delta, .. } if delta == expected_delta),
                "expected horizontal ExtendedReverse({expected_delta}) at sx={sx}, got {out:?}"
            );
            assert_eq!(st.viewport_offset(), 0);
        }

        let final_img = st.finalize();
        assert_eq!(final_img.width, 180 + (235 - 12));
        for check_x in [20i32, 70, 150, 250, 380] {
            assert_eq!(
                final_img.sample_rgba(check_x, 40),
                doc.sample_rgba(12 + check_x, 40),
                "horizontal pixel mismatch at x={check_x}"
            );
        }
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
        assert_eq!(stitcher.current_height(), 160);
        assert_eq!(adaptive_scroll_notches(180, 1.0), 1);
        assert_eq!(adaptive_scroll_notches(360, 1.0), 2);
        assert_eq!(adaptive_scroll_notches(600, 1.0), 3);
        assert_eq!(adaptive_scroll_notches(900, 1.0), 4);
    }

    #[test]
    fn light_mode_sparse_webpage_with_moving_scrollbar_stitches_10_scrolls_and_reverses() {
        // Simulates a realistic light-mode webpage: 88% uniform white background, thin sparse dark
        // text lines of varying lengths/patterns, AND a moving vertical scrollbar thumb on the
        // right edge (14px wide) that moves monotonically as the page scrolls!
        let w = 360u32;
        let doc_h = 1600u32;
        let view_h = 240u32;
        let mut doc = PixelBuffer::solid(w, doc_h, 255, 255, 255, 255);
        for line_idx in 0..(doc_h / 26) {
            let base_y = line_idx * 26 + 6;
            let text_w = 50 + ((line_idx * 73 + 29) % 210);
            for dy in 0..8u32 {
                let y = base_y + dy;
                if y >= doc_h {
                    continue;
                }
                for x in 28..(28 + text_w).min(w - 24) {
                    // Sparse glyph strokes (~25% of bounding box -> ~2-3% of entire row!)
                    let glyph =
                        (x.wrapping_mul(17) ^ line_idx.wrapping_mul(31) ^ dy.wrapping_mul(13)) % 11;
                    if glyph < 3 {
                        let i = (y as usize * w as usize + x as usize) * 4;
                        let shade = (36 + ((line_idx * 19 + x * 3) % 70)) as u8;
                        doc.rgba[i..i + 4].copy_from_slice(&[shade, shade, shade + 8, 255]);
                    }
                }
            }
        }

        let make_frame = |scroll_y: u32| -> PixelBuffer {
            let mut f = slice_vertical_sticky(&doc, scroll_y, view_h, 0, 0);
            // Draw right-edge scrollbar track + moving thumb inside the capture region!
            let max_scroll = (doc_h - view_h).max(1);
            let thumb_h = 36u32;
            let thumb_y =
                ((scroll_y as f32 / max_scroll as f32) * (view_h - thumb_h) as f32).round() as u32;
            for y in 0..view_h {
                for x in (w - 14)..w {
                    let i = (y as usize * w as usize + x as usize) * 4;
                    let in_thumb =
                        y >= thumb_y && y < thumb_y + thumb_h && x >= w - 11 && x < w - 3;
                    let col = if in_thumb {
                        [130, 136, 148, 255]
                    } else {
                        [240, 242, 246, 255]
                    };
                    f.rgba[i..i + 4].copy_from_slice(&col);
                }
            }
            f
        };

        // 10 consecutive forward scrolls (mix of small 45px ticks and fast 135px = 56% viewport jumps!)
        let forward_positions = [120u32, 175, 240, 320, 455, 530, 660, 740, 865, 960, 1080];
        let mut st = ScrollStitcher::new(make_frame(forward_positions[0]), StitchConfig::default());
        for &sy in &forward_positions[1..] {
            let out = st.push_frame(&make_frame(sy));
            assert!(
                matches!(out, StitchStepOutcome::ExtendedForward { .. }),
                "expected ExtendedForward at scroll_y={sy}, got {out:?}"
            );
            let expected_h = view_h + (sy - forward_positions[0]);
            assert!(
                st.current_height().abs_diff(expected_h) <= 2,
                "height drift at scroll_y={sy}: got {}, expected ~{expected_h}",
                st.current_height()
            );
        }

        // Reverse smoothly across 5 backtrack steps + 2 reverse-prepend steps above original start!
        let saved_h = st.current_height();
        for &sy in &[980u32, 850, 690, 510, 340, 180] {
            let out = st.push_frame(&make_frame(sy));
            assert!(
                matches!(out, StitchStepOutcome::ViewportMoved { .. }),
                "expected ViewportMoved at reverse scroll_y={sy}, got {out:?}"
            );
            assert_eq!(st.current_height(), saved_h);
        }
        for &sy in &[70u32, 15] {
            let out = st.push_frame(&make_frame(sy));
            assert!(
                matches!(out, StitchStepOutcome::ExtendedReverse { .. }),
                "expected ExtendedReverse at scroll_y={sy}, got {out:?}"
            );
            assert_eq!(st.viewport_offset(), 0);
        }
    }
}
