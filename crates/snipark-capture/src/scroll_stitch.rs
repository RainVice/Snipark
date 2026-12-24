use crate::model::PixelBuffer;

#[derive(Debug, Clone)]
pub struct StitchConfig {
    pub max_height: u32,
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
            max_height: 24_000,
            max_bytes: 256 * 1024 * 1024,
            min_shift: 12,
            max_shift_ratio: 0.85,
            max_diff_per_pixel: 12.0,
            fixed_band_threshold: 1.5,
            stop_duplicate_limit: 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StitchStepOutcome {
    Initial,
    Appended { delta_y: u32, total_height: u32 },
    DuplicateOrStopped,
    MatchFailed,
    BudgetReached { total_height: u32 },
}

/// Deterministic vertical scrolling screenshot stitcher (`doc/12-capture.md`).
/// Handles sticky top headers / bottom footers, repeated pattern deduplication, scroll-stop
/// detection, manual termination, and strict memory/height budgets.
pub struct ScrollStitcher {
    config: StitchConfig,
    width: u32,
    frame_height: u32,
    header_rows: u32,
    footer_rows: u32,
    body_rgba: Vec<u8>,
    body_rows: u32,
    last_frame: PixelBuffer,
    frame_count: u32,
    stopped_streak: u32,
}

impl ScrollStitcher {
    pub fn new(initial: PixelBuffer, config: StitchConfig) -> Self {
        let width = initial.width;
        let frame_height = initial.height;
        let body_rgba = initial.rgba.clone();
        Self {
            config,
            width,
            frame_height,
            header_rows: 0,
            footer_rows: 0,
            body_rgba,
            body_rows: frame_height,
            last_frame: initial,
            frame_count: 1,
            stopped_streak: 0,
        }
    }

    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }

    pub fn header_rows(&self) -> u32 {
        self.header_rows
    }

    pub fn footer_rows(&self) -> u32 {
        self.footer_rows
    }

    pub fn current_height(&self) -> u32 {
        self.body_rows
    }

    pub fn is_scroll_stopped(&self) -> bool {
        self.stopped_streak >= self.config.stop_duplicate_limit
    }

    pub fn push_frame(&mut self, next: &PixelBuffer) -> StitchStepOutcome {
        if next.width != self.width || next.height != self.frame_height || next.height < 8 {
            return StitchStepOutcome::MatchFailed;
        }

        let row_bytes = (self.width as usize) * 4;
        if self.body_rows >= self.config.max_height || self.body_rgba.len() >= self.config.max_bytes
        {
            return StitchStepOutcome::BudgetReached {
                total_height: self.body_rows,
            };
        }

        // Check whole-frame near-equality (scroll reached end or frame unchanged)
        let whole_diff = region_mean_abs_diff(&self.last_frame, next, 0, self.frame_height, 0, 4);
        if whole_diff < self.config.fixed_band_threshold {
            self.stopped_streak = self.stopped_streak.saturating_add(1);
            return StitchStepOutcome::DuplicateOrStopped;
        }

        // Detect sticky top header / bottom footer on the first moving pair, and refine conservatively
        let (detected_header, detected_footer) =
            detect_static_bands(&self.last_frame, next, self.config.fixed_band_threshold);
        if self.frame_count == 1 {
            self.header_rows = detected_header;
            self.footer_rows = detected_footer;
        } else {
            self.header_rows = self.header_rows.min(detected_header);
            self.footer_rows = self.footer_rows.min(detected_footer);
        }

        let interior_start = self.header_rows;
        let interior_end = self.frame_height.saturating_sub(self.footer_rows);
        if interior_end <= interior_start + self.config.min_shift + 4 {
            return StitchStepOutcome::MatchFailed;
        }
        let interior_h = interior_end - interior_start;
        let max_shift = ((interior_h as f32) * self.config.max_shift_ratio)
            .floor()
            .max(self.config.min_shift as f32) as u32;
        let max_shift = max_shift.min(interior_h.saturating_sub(4));

        // Search downward vertical scroll shift `dy` such that:
        // prev[interior_start + dy .. interior_end] ~= next[interior_start .. interior_end - dy]
        let mut best_shift: Option<u32> = None;
        let mut best_score = f32::MAX;

        // Coarse pass (step 2) then local exact refinement for fast real-time stitching
        let step_x = (self.width / 120).max(1) as usize;
        let mut dy = self.config.min_shift;
        while dy <= max_shift {
            let overlap = interior_h - dy;
            let score = overlap_score(
                &self.last_frame,
                next,
                interior_start + dy,
                interior_start,
                overlap,
                step_x,
            );
            if score < best_score {
                best_score = score;
                best_shift = Some(dy);
            }
            dy += 2;
        }

        if let Some(approx) = best_shift {
            for cand in approx.saturating_sub(2)..=(approx + 2).min(max_shift) {
                if cand < self.config.min_shift {
                    continue;
                }
                let overlap = interior_h - cand;
                let score = overlap_score(
                    &self.last_frame,
                    next,
                    interior_start + cand,
                    interior_start,
                    overlap,
                    step_x.min(2),
                );
                if score < best_score {
                    best_score = score;
                    best_shift = Some(cand);
                }
            }
        }

        let Some(delta_y) = best_shift else {
            return StitchStepOutcome::MatchFailed;
        };
        if best_score > self.config.max_diff_per_pixel {
            return StitchStepOutcome::MatchFailed;
        }

        // Newly revealed strip inside `next` sits immediately before the sticky bottom footer.
        let src_start_row = interior_end - delta_y;
        let max_extra_rows_h = self.config.max_height.saturating_sub(self.body_rows);
        let max_extra_rows_b =
            ((self.config.max_bytes.saturating_sub(self.body_rgba.len())) / row_bytes) as u32;
        let allowed = delta_y.min(max_extra_rows_h).min(max_extra_rows_b);

        if allowed == 0 {
            return StitchStepOutcome::BudgetReached {
                total_height: self.body_rows,
            };
        }

        // Keep sticky footer pinned cleanly at the very bottom when rebuilding.
        let footer_cut = self.footer_rows.min(self.body_rows);
        if footer_cut > 0 && self.frame_count > 0 {
            let trim_bytes = (footer_cut as usize) * row_bytes;
            let new_len = self.body_rgba.len().saturating_sub(trim_bytes);
            self.body_rgba.truncate(new_len);
            self.body_rows -= footer_cut;
        }

        let start_b = (src_start_row as usize) * row_bytes;
        let append_b = (allowed as usize) * row_bytes;
        self.body_rgba
            .extend_from_slice(&next.rgba[start_b..start_b + append_b]);
        self.body_rows += allowed;

        if self.footer_rows > 0 {
            let f_start = ((self.frame_height - self.footer_rows) as usize) * row_bytes;
            self.body_rgba.extend_from_slice(&next.rgba[f_start..]);
            self.body_rows += self.footer_rows;
        }

        self.last_frame = next.clone();
        self.frame_count += 1;
        self.stopped_streak = 0;

        if allowed < delta_y {
            StitchStepOutcome::BudgetReached {
                total_height: self.body_rows,
            }
        } else {
            StitchStepOutcome::Appended {
                delta_y: allowed,
                total_height: self.body_rows,
            }
        }
    }

    /// Builds a fixed-width live preview strip directly from `body_rgba` without cloning the full
    /// stitched buffer. While scaled height fits within `max_height`, renders the entire stitched
    /// image at exact 1:1 proportion so the floating preview window grows taller naturally; once
    /// stitched length exceeds `max_height`, crops the latest bottom tail at full readable width
    /// instead of squishing the image horizontally.
    pub fn preview_strip_tail(&self, target_width: u32, max_height: u32) -> PixelBuffer {
        let src_w = self.width;
        let src_h = self.body_rows;
        if target_width == 0 || max_height == 0 || src_w == 0 || src_h == 0 {
            return PixelBuffer::solid(1, 1, 0, 0, 0, 255);
        }
        let dst_w = target_width;
        let full_scaled_h = ((src_h as f32 * dst_w as f32) / src_w as f32)
            .round()
            .max(1.0) as u32;
        let dst_h = full_scaled_h.min(max_height);
        let (src_y_start, src_h_span) = if full_scaled_h <= max_height {
            (0u32, src_h)
        } else {
            let covered = ((dst_h as f32 * src_w as f32) / dst_w as f32)
                .round()
                .clamp(1.0, src_h as f32) as u32;
            let start = src_h.saturating_sub(covered);
            (start, src_h.saturating_sub(start).max(1))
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
                out[di..di + 4].copy_from_slice(&self.body_rgba[si..si + 4]);
            }
        }
        PixelBuffer {
            width: dst_w,
            height: dst_h,
            rgba: out,
        }
    }

    pub fn current_image(&self) -> PixelBuffer {
        PixelBuffer {
            width: self.width,
            height: self.body_rows,
            rgba: self.body_rgba.clone(),
        }
    }

    pub fn finalize(self) -> PixelBuffer {
        PixelBuffer {
            width: self.width,
            height: self.body_rows,
            rgba: self.body_rgba,
        }
    }
}

pub const SCROLL_PREVIEW_CHROME_PX: f32 = 6.0;

/// Computes the logical `(width, height)` of the live scrolling preview strip window so it
/// keeps a fixed readable preview width and grows smoothly taller as frames stitch, clamping
/// cleanly only once reaching `max_window_height` (never squishing width).
pub fn compute_scroll_preview_window_size(
    image_width: u32,
    total_image_height: u32,
    logical_capture_width: f32,
    max_window_height: f32,
) -> (f32, f32) {
    let inner_w = (logical_capture_width * 0.42).clamp(160.0, 260.0);
    let aspect_h = if image_width == 0 {
        inner_w
    } else {
        inner_w * (total_image_height.max(1) as f32 / image_width as f32)
    };
    let max_h = max_window_height.max(120.0);
    let win_w = (inner_w + SCROLL_PREVIEW_CHROME_PX).round();
    let win_h = (aspect_h + SCROLL_PREVIEW_CHROME_PX)
        .clamp(64.0, max_h)
        .round();
    (win_w, win_h)
}

fn row_mean_abs_diff(a: &PixelBuffer, b: &PixelBuffer, y_a: u32, y_b: u32, step_x: usize) -> f32 {
    let w = a.width as usize;
    let off_a = (y_a as usize) * w * 4;
    let off_b = (y_b as usize) * w * 4;
    let mut sum = 0u64;
    let mut samples = 0u64;
    let mut x = 0usize;
    while x < w {
        let ia = off_a + x * 4;
        let ib = off_b + x * 4;
        sum += a.rgba[ia].abs_diff(b.rgba[ib]) as u64
            + a.rgba[ia + 1].abs_diff(b.rgba[ib + 1]) as u64
            + a.rgba[ia + 2].abs_diff(b.rgba[ib + 2]) as u64;
        samples += 3;
        x += step_x;
    }
    if samples == 0 {
        0.0
    } else {
        sum as f32 / samples as f32
    }
}

fn region_mean_abs_diff(
    a: &PixelBuffer,
    b: &PixelBuffer,
    start_a: u32,
    height: u32,
    start_b: u32,
    step_x: usize,
) -> f32 {
    let step_y = (height / 80).max(1);
    let mut sum = 0.0f32;
    let mut rows = 0u32;
    let mut dy = 0;
    while dy < height {
        sum += row_mean_abs_diff(a, b, start_a + dy, start_b + dy, step_x);
        rows += 1;
        dy += step_y;
    }
    if rows == 0 { 0.0 } else { sum / rows as f32 }
}

fn overlap_score(
    prev: &PixelBuffer,
    next: &PixelBuffer,
    prev_start: u32,
    next_start: u32,
    overlap: u32,
    step_x: usize,
) -> f32 {
    let step_y = (overlap / 64).max(1);
    let mut sum = 0.0f32;
    let mut rows = 0u32;
    let mut y = 0;
    while y < overlap {
        sum += row_mean_abs_diff(prev, next, prev_start + y, next_start + y, step_x);
        rows += 1;
        y += step_y;
    }
    if rows == 0 {
        f32::MAX
    } else {
        sum / rows as f32
    }
}

fn detect_static_bands(prev: &PixelBuffer, next: &PixelBuffer, threshold: f32) -> (u32, u32) {
    let max_band = prev.height / 3;
    let step_x = (prev.width / 96).max(1) as usize;
    let mut header = 0u32;
    while header < max_band && row_mean_abs_diff(prev, next, header, header, step_x) <= threshold {
        header += 1;
    }
    let mut footer = 0u32;
    while footer < max_band {
        let y = prev.height - 1 - footer;
        if row_mean_abs_diff(prev, next, y, y, step_x) <= threshold {
            footer += 1;
        } else {
            break;
        }
    }
    (header, footer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_long_doc(width: u32, height: u32) -> PixelBuffer {
        let mut buf = PixelBuffer::solid(width, height, 255, 255, 255, 255);
        for y in 0..height {
            // Distinct non-repeating color wave + horizontal stripe pattern per row
            let band = y / 10;
            let r = ((band * 53 + y * 3) % 256) as u8;
            let g = ((band * 97 + y * 7) % 256) as u8;
            let b = ((band * 29 + y * 11) % 256) as u8;
            for x in 0..width {
                let i = (y as usize * width as usize + x as usize) * 4;
                let mod_x = ((x / 16) * 19 % 40) as u8;
                buf.rgba[i] = r.wrapping_add(mod_x);
                buf.rgba[i + 1] = g.wrapping_sub(mod_x / 2);
                buf.rgba[i + 2] = b.wrapping_add(if x % 32 < 8 { 60 } else { 0 });
                buf.rgba[i + 3] = 255;
            }
        }
        buf
    }

    fn slice_with_sticky_bars(
        doc: &PixelBuffer,
        scroll_y: u32,
        view_h: u32,
        header_h: u32,
        footer_h: u32,
    ) -> PixelBuffer {
        let mut frame = PixelBuffer::solid(doc.width, view_h, 0, 0, 0, 255);
        let row_bytes = doc.width as usize * 4;
        // Fixed header
        for y in 0..header_h {
            for x in 0..doc.width {
                let i = (y as usize * doc.width as usize + x as usize) * 4;
                frame.rgba[i..i + 4].copy_from_slice(&[24, 84, 180, 255]);
            }
        }
        // Scrolling interior
        let interior = view_h - header_h - footer_h;
        for dy in 0..interior {
            let src_y = (scroll_y + dy).min(doc.height - 1) as usize;
            let dst_y = (header_h + dy) as usize;
            frame.rgba[dst_y * row_bytes..(dst_y + 1) * row_bytes]
                .copy_from_slice(&doc.rgba[src_y * row_bytes..(src_y + 1) * row_bytes]);
        }
        // Fixed footer
        for y in (view_h - footer_h)..view_h {
            for x in 0..doc.width {
                let i = (y as usize * doc.width as usize + x as usize) * 4;
                frame.rgba[i..i + 4].copy_from_slice(&[30, 35, 45, 255]);
            }
        }
        frame
    }

    #[test]
    fn stitches_scrolling_frames_excluding_sticky_header_and_footer() {
        let doc = make_long_doc(160, 420);
        let f0 = slice_with_sticky_bars(&doc, 0, 140, 20, 16);
        let f1 = slice_with_sticky_bars(&doc, 40, 140, 20, 16);
        let f2 = slice_with_sticky_bars(&doc, 85, 140, 20, 16);

        let mut stitcher = ScrollStitcher::new(f0, StitchConfig::default());
        assert_eq!(
            stitcher.push_frame(&f1),
            StitchStepOutcome::Appended {
                delta_y: 40,
                total_height: 180
            }
        );
        assert_eq!(stitcher.header_rows(), 20);
        assert_eq!(stitcher.footer_rows(), 16);

        assert_eq!(
            stitcher.push_frame(&f2),
            StitchStepOutcome::Appended {
                delta_y: 45,
                total_height: 225
            }
        );

        // Duplicate frames trigger scroll-stop detection
        assert_eq!(
            stitcher.push_frame(&f2),
            StitchStepOutcome::DuplicateOrStopped
        );
        assert_eq!(
            stitcher.push_frame(&f2),
            StitchStepOutcome::DuplicateOrStopped
        );
        assert_eq!(
            stitcher.push_frame(&f2),
            StitchStepOutcome::DuplicateOrStopped
        );
        assert!(stitcher.is_scroll_stopped());

        let result = stitcher.finalize();
        assert_eq!(result.height, 225);
        // Header stays at top, footer stays at bottom, interior matches doc row 120 without duplication
        assert_eq!(result.sample_rgba(10, 5), [24, 84, 180, 255]);
        assert_eq!(result.sample_rgba(10, 220), [30, 35, 45, 255]);
        assert_eq!(result.sample_rgba(50, 20 + 120), doc.sample_rgba(50, 120));
    }

    #[test]
    fn enforces_max_height_budget() {
        let doc = make_long_doc(120, 320);
        let cfg = StitchConfig {
            max_height: 140,
            ..StitchConfig::default()
        };
        let f0 = slice_with_sticky_bars(&doc, 0, 120, 0, 0);
        let f1 = slice_with_sticky_bars(&doc, 50, 120, 0, 0);
        let mut stitcher = ScrollStitcher::new(f0, cfg);
        assert_eq!(
            stitcher.push_frame(&f1),
            StitchStepOutcome::BudgetReached { total_height: 140 }
        );
        assert_eq!(stitcher.current_height(), 140);
    }

    #[test]
    fn scroll_preview_strip_grows_without_squishing_and_tails_when_taller_than_screen() {
        let doc = make_long_doc(200, 900);
        let f0 = slice_with_sticky_bars(&doc, 0, 160, 20, 16);
        let f1 = slice_with_sticky_bars(&doc, 80, 160, 20, 16);
        let f2 = slice_with_sticky_bars(&doc, 160, 160, 20, 16);
        let f3 = slice_with_sticky_bars(&doc, 240, 160, 20, 16);

        let mut stitcher = ScrollStitcher::new(f0, StitchConfig::default());
        let (w0, h0) =
            compute_scroll_preview_window_size(200, stitcher.current_height(), 400.0, 720.0);
        assert!(matches!(
            stitcher.push_frame(&f1),
            StitchStepOutcome::Appended { .. }
        ));
        let (w1, h1) =
            compute_scroll_preview_window_size(200, stitcher.current_height(), 400.0, 720.0);
        assert!(matches!(
            stitcher.push_frame(&f2),
            StitchStepOutcome::Appended { .. }
        ));
        let (w2, h2) =
            compute_scroll_preview_window_size(200, stitcher.current_height(), 400.0, 720.0);
        assert!(matches!(
            stitcher.push_frame(&f3),
            StitchStepOutcome::Appended { .. }
        ));
        let (w3, h3) =
            compute_scroll_preview_window_size(200, stitcher.current_height(), 400.0, 720.0);

        // Width stays fixed and readable while height grows smoothly with stitched length!
        assert_eq!(w0, w1);
        assert_eq!(w1, w2);
        assert_eq!(w2, w3);
        assert!(h1 > h0 && h2 > h1 && h3 > h2);
        // Very tall capture clamps height to screen budget without shrinking width
        let (w_huge, h_huge) = compute_scroll_preview_window_size(200, 4000, 400.0, 720.0);
        assert_eq!(w_huge, w0);
        assert_eq!(h_huge, 720.0);

        // Full proportional strip when under max_height preserves width & sticky top header
        let full_strip = stitcher.preview_strip_tail(160, 600);
        assert_eq!(full_strip.width, 160);
        assert_eq!(full_strip.height, 320); // 400 * 160 / 200
        assert_eq!(full_strip.sample_rgba(10, 1), [24, 84, 180, 255]);
        assert_eq!(
            full_strip.sample_rgba(10, full_strip.height as i32 - 2),
            [30, 35, 45, 255]
        );

        // Tail crop when scaled height exceeds max_height keeps full width and shows bottom tail
        let tail_strip = stitcher.preview_strip_tail(160, 180);
        assert_eq!(tail_strip.width, 160);
        assert_eq!(tail_strip.height, 180);
        assert_eq!(tail_strip.sample_rgba(10, 178), [30, 35, 45, 255]);

        let final_img = stitcher.finalize();
        assert_eq!(final_img.width, 200);
        assert_eq!(final_img.height, 400);
    }
}
