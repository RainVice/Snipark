//! Background bidirectional scrolling-screenshot worker loop, thread-safe worker controls,
//! preview layout solver, and Screen Recording permission prompt view.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Render,
    WeakEntity, Window, div, prelude::*, px,
};
use snipark_capture::{
    PermissionState, PixelRect, SCROLL_PREVIEW_CHROME_PX, ScreenCapturePort, ScrollDirection,
    ScrollPreviewFrame, ScrollStitcher, StitchConfig, StitchStepOutcome, adaptive_scroll_notches,
    compute_scroll_preview_window_size, frame_motion_diff,
};
use snipark_domain::{Point, Rect, ResolvedLocale, ThemeMode};
use snipark_i18n::{TextKey, t, t_args};
use snipark_platform::{
    is_macos, is_windows, native_window_logical_origin, position_floating_window,
    raise_floating_window,
};

use crate::capture::controller::{CaptureCoordinator, ScrollFinishAction};
use crate::capture::scroll_hud_view::{ScrollPreviewView, ScrollStatusNotice, ScrollToolbarView};
use crate::shared::config_store::DismissPanel;
use crate::shared::icons::Icon;
use crate::shared::theme::ThemeTokens;
use crate::shared::ui_kit::{SolidButtonTone, raw_window_handle_of, solid_button, subtle_button};

pub(crate) type PreviewSlot =
    Arc<Mutex<Option<(AnyWindowHandle, WeakEntity<ScrollPreviewView>, Rect)>>>;
pub(crate) type ToolbarSlot = Arc<Mutex<Option<(AnyWindowHandle, WeakEntity<ScrollToolbarView>)>>>;

pub(crate) struct ScrollWorkerControl {
    pub finish_action: AtomicU8,
    pub auto_enabled: AtomicBool,
    pub direction: AtomicU8, // 0 = Vertical, 1 = Horizontal
    pub reset_seq: AtomicU64,
}

impl ScrollWorkerControl {
    pub fn new() -> Self {
        Self {
            finish_action: AtomicU8::new(ScrollFinishAction::Running as u8),
            auto_enabled: AtomicBool::new(false),
            direction: AtomicU8::new(0),
            reset_seq: AtomicU64::new(0),
        }
    }

    pub fn action(&self) -> ScrollFinishAction {
        ScrollFinishAction::from_u8(self.finish_action.load(Ordering::Acquire))
    }

    pub fn direction(&self) -> ScrollDirection {
        if self.direction.load(Ordering::Acquire) == 1 {
            ScrollDirection::Horizontal
        } else {
            ScrollDirection::Vertical
        }
    }
}

/// Computes the non-overlapping floating rect for `ScrollPreviewView` beside (Vertical) or
/// below/above (Horizontal) the scrolling capture region without colliding with `tb_rect`.
pub(crate) fn compute_scroll_preview_rect(
    dir: ScrollDirection,
    total_w: u32,
    total_h: u32,
    logical_rect: Rect,
    tb_rect: Rect,
    display_logical: Rect,
) -> Rect {
    let max_preview_win_w = (display_logical.size.width - 48.0).clamp(220.0, 1200.0);
    let max_preview_win_h = (display_logical.size.height - 48.0).clamp(180.0, 960.0);
    let (pw, mut ph) = compute_scroll_preview_window_size(
        dir,
        total_w,
        total_h,
        logical_rect.size.width,
        logical_rect.size.height,
        max_preview_win_w,
        max_preview_win_h,
    );
    let min_x = display_logical.left() + 8.0;
    let min_y = display_logical.top() + 8.0;
    let max_x = display_logical.right() - 8.0;
    let max_y = display_logical.bottom() - 8.0;
    match dir {
        ScrollDirection::Vertical => {
            let right_clear_x = logical_rect.right().max(tb_rect.right()) + 12.0;
            let left_clear_x = logical_rect.left().min(tb_rect.left()) - 12.0 - pw;
            let (px_x, horiz_hits_tb) = if right_clear_x + pw <= max_x {
                (right_clear_x, false)
            } else if left_clear_x >= min_x {
                (left_clear_x, false)
            } else if logical_rect.right() + 12.0 + pw <= max_x {
                let x = logical_rect.right() + 12.0;
                let hits = x < tb_rect.right() + 8.0 && x + pw > tb_rect.left() - 8.0;
                (x, hits)
            } else if logical_rect.left() - 12.0 - pw >= min_x {
                let x = logical_rect.left() - 12.0 - pw;
                let hits = x < tb_rect.right() + 8.0 && x + pw > tb_rect.left() - 8.0;
                (x, hits)
            } else {
                let x = (max_x - pw).max(min_x);
                let hits = x < tb_rect.right() + 8.0 && x + pw > tb_rect.left() - 8.0;
                (x, hits)
            };

            let px_y = if horiz_hits_tb {
                let room_above = (tb_rect.top() - 10.0 - min_y).max(0.0);
                let room_below = (max_y - (tb_rect.bottom() + 10.0)).max(0.0);
                if room_above >= room_below {
                    ph = ph.min(room_above.max(96.0));
                    logical_rect
                        .top()
                        .clamp(min_y, (tb_rect.top() - 10.0 - ph).max(min_y))
                } else {
                    let top_b = tb_rect.bottom() + 10.0;
                    ph = ph.min(room_below.max(96.0));
                    top_b.min((max_y - ph).max(min_y))
                }
            } else {
                logical_rect.top().clamp(min_y, (max_y - ph).max(min_y))
            };
            Rect::new(px_x, px_y, pw, ph)
        }
        ScrollDirection::Horizontal => {
            let px_x = logical_rect.left().clamp(min_x, (max_x - pw).max(min_x));
            let below_top = tb_rect.bottom() + 10.0;
            let room_below = (max_y - below_top).max(0.0);
            let above_bottom = logical_rect.top().min(tb_rect.top()) - 10.0;
            let room_above = (above_bottom - min_y).max(0.0);
            let px_y = if room_below >= ph {
                below_top
            } else if room_above >= ph {
                above_bottom - ph
            } else if room_below >= room_above && room_below >= 64.0 {
                ph = room_below;
                below_top
            } else if room_above >= 64.0 {
                ph = room_above;
                above_bottom - ph
            } else {
                ph = ph.min((tb_rect.top() - 8.0 - min_y).max(64.0));
                min_y
            };
            Rect::new(px_x, px_y, pw, ph)
        }
    }
}

pub(crate) struct ScrollWorkerLaunch {
    pub capture_port: Arc<dyn ScreenCapturePort>,
    pub ctrl_worker: Arc<ScrollWorkerControl>,
    pub preview_slot: PreviewSlot,
    pub toolbar_slot: ToolbarSlot,
    pub phys_rect: PixelRect,
    pub logical_rect: Rect,
    pub tb_rect: Rect,
    pub display_logical: Rect,
    pub scale_factor: f32,
    pub locale: ResolvedLocale,
}

struct ScrollUiUpdate {
    preview: Option<ScrollPreviewFrame>,
    total_w: u32,
    total_h: u32,
    dir: ScrollDirection,
    budget_hit: bool,
    auto_on: bool,
    status_notice: Option<ScrollStatusNotice>,
}

pub(crate) fn spawn_scroll_stitch_worker(
    launch: ScrollWorkerLaunch,
    cx: &mut Context<CaptureCoordinator>,
) {
    let ScrollWorkerLaunch {
        capture_port,
        ctrl_worker,
        preview_slot,
        toolbar_slot,
        phys_rect,
        logical_rect,
        tb_rect,
        display_logical,
        scale_factor,
        locale,
    } = launch;

    let phys_center = (
        phys_rect.x + (phys_rect.width as i32) / 2,
        phys_rect.y + (phys_rect.height as i32) / 2,
    );
    let logical_center = Point {
        x: logical_rect.left() + logical_rect.size.width * 0.5,
        y: logical_rect.top() + logical_rect.size.height * 0.5,
    };
    let render_scale = scale_factor.clamp(1.0, 2.0);

    let build_preview_for = move |stitcher: &mut ScrollStitcher| -> ScrollPreviewFrame {
        let dir = stitcher.direction();
        let (tw, th) = stitcher.dimensions();
        let rect = compute_scroll_preview_rect(dir, tw, th, logical_rect, tb_rect, display_logical);
        let (cross_px, max_axis_px) = match dir {
            ScrollDirection::Vertical => (
                ((rect.size.width - SCROLL_PREVIEW_CHROME_PX).max(64.0) * render_scale).round()
                    as u32,
                ((rect.size.height - SCROLL_PREVIEW_CHROME_PX).max(64.0) * render_scale).round()
                    as u32,
            ),
            ScrollDirection::Horizontal => (
                ((rect.size.height - SCROLL_PREVIEW_CHROME_PX).max(64.0) * render_scale).round()
                    as u32,
                ((rect.size.width - SCROLL_PREVIEW_CHROME_PX).max(64.0) * render_scale).round()
                    as u32,
            ),
        };
        stitcher.preview_frame(cross_px, max_axis_px)
    };

    cx.spawn(async move |this, cx| {
        // Let closing fullscreen opaque capture overlays leave the OS compositor.
        cx.background_executor()
            .timer(Duration::from_millis(90))
            .await;
        if ctrl_worker.action() != ScrollFinishAction::Running {
            let _ = this.update(cx, |c, cx| c.close_scroll_windows(cx));
            return;
        }

        let cap_init = capture_port.clone();
        let init_dir = ctrl_worker.direction();
        let init_res = cx
            .background_executor()
            .spawn(async move {
                let initial = cap_init.capture_screen_pixel_rect(phys_rect)?;
                let cfg = StitchConfig {
                    direction: init_dir,
                    ..StitchConfig::default()
                };
                let mut stitcher = ScrollStitcher::new(initial, cfg);
                let preview = build_preview_for(&mut stitcher);
                Ok::<_, snipark_capture::CaptureError>((stitcher, preview))
            })
            .await;

        let (stitcher_cell, init_preview) = match init_res {
            Ok((st, prev)) => (Arc::new(Mutex::new(Some(st))), prev),
            Err(err) => {
                let _ = this.update(cx, |c, cx| {
                    c.close_scroll_windows(cx);
                    let msg = t_args(
                        locale,
                        TextKey::ToastScreenshotFailed,
                        &[("error", &err.to_string())],
                    );
                    (c.callbacks.on_toast)(msg, true, cx);
                });
                return;
            }
        };

        let push_scroll_ui = |upd: ScrollUiUpdate, cx: &mut gpui::AsyncApp| {
            let mut preview_resized = false;
            if let Some(prev_frame) = upd.preview {
                let next_rect = compute_scroll_preview_rect(
                    upd.dir,
                    upd.total_w,
                    upd.total_h,
                    logical_rect,
                    tb_rect,
                    display_logical,
                );
                let slot_snapshot = preview_slot.lock().ok().and_then(|mut guard| {
                    let (handle, weak, cur_rect) = guard.as_mut()?;
                    let size_changed = (next_rect.size.height - cur_rect.size.height).abs() >= 1.0
                        || (next_rect.size.width - cur_rect.size.width).abs() >= 1.0;
                    let pos_changed = (next_rect.origin.x - cur_rect.origin.x).abs() >= 1.0
                        || (next_rect.origin.y - cur_rect.origin.y).abs() >= 1.0;
                    let resized = size_changed || pos_changed;
                    let prev_expected = *cur_rect;
                    if resized {
                        *cur_rect = next_rect;
                    }
                    Some((*handle, weak.clone(), next_rect, prev_expected, resized))
                });
                if let Some((handle, weak, next_rect, prev_expected, resized)) = slot_snapshot {
                    preview_resized = resized;
                    let status_for_prev = upd.status_notice;
                    let _ = handle.update(cx, |_, window, cx| {
                        if resized {
                            // Respect manual window drag by preserving live origin when user moved preview!
                            let (cur_x, cur_y) = raw_window_handle_of(window)
                                .and_then(native_window_logical_origin)
                                .unwrap_or_else(|| {
                                    let wb = window.bounds();
                                    (wb.origin.x.as_f32(), wb.origin.y.as_f32())
                                });
                            let user_dragged = (cur_x - prev_expected.origin.x).abs() > 8.0
                                || (cur_y - prev_expected.origin.y).abs() > 8.0;
                            let applied = if user_dragged {
                                Rect::new(
                                    cur_x.clamp(
                                        display_logical.left() + 8.0,
                                        (display_logical.right() - next_rect.size.width - 8.0)
                                            .max(display_logical.left() + 8.0),
                                    ),
                                    cur_y.clamp(
                                        display_logical.top() + 8.0,
                                        (display_logical.bottom() - next_rect.size.height - 8.0)
                                            .max(display_logical.top() + 8.0),
                                    ),
                                    next_rect.size.width,
                                    next_rect.size.height,
                                )
                            } else {
                                next_rect
                            };
                            if is_windows() || is_macos() {
                                if let Some(raw) = raw_window_handle_of(window) {
                                    position_floating_window(raw, applied, scale_factor);
                                }
                            } else {
                                window.resize(gpui::size(
                                    px(applied.size.width),
                                    px(applied.size.height),
                                ));
                            }
                            window.bounds_changed(cx);
                        }
                        let _ = weak.update(cx, |pv, cx| {
                            pv.update_preview(prev_frame, status_for_prev, window, cx);
                        });
                        window.refresh();
                    });
                }
            } else if let Some((handle, weak, _)) = preview_slot.lock().ok().and_then(|g| g.clone())
            {
                let status_for_prev = upd.status_notice;
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = weak.update(cx, |pv, cx| {
                        pv.set_status_notice(status_for_prev, cx);
                    });
                    window.refresh();
                });
            }

            let tb_opt = toolbar_slot.lock().ok().and_then(|g| g.clone());
            if let Some((tb_handle, tb_weak)) = tb_opt {
                let _ = tb_handle.update(cx, |_, tb_win, cx| {
                    let _ = tb_weak.update(cx, |tb, cx| {
                        tb.sync_status(
                            upd.total_w,
                            upd.total_h,
                            upd.dir,
                            upd.auto_on,
                            upd.status_notice,
                            cx,
                        );
                    });
                    if preview_resized && let Some(tb_raw) = raw_window_handle_of(tb_win) {
                        raise_floating_window(tb_raw);
                    }
                    tb_win.refresh();
                });
            }
            if upd.budget_hit {
                let _ = this.update(cx, |c, cx| {
                    let msg = t(locale, TextKey::CaptureScrollBudgetHit).to_string();
                    (c.callbacks.on_toast)(msg, false, cx);
                });
            }
        };

        let (iw, ih) = (init_preview.total_width, init_preview.total_height);
        push_scroll_ui(
            ScrollUiUpdate {
                preview: Some(init_preview),
                total_w: iw,
                total_h: ih,
                dir: init_dir,
                budget_hit: false,
                auto_on: false,
                status_notice: Some(ScrollStatusNotice::Ready),
            },
            cx,
        );

        let mut seen_reset_seq = ctrl_worker.reset_seq.load(Ordering::Acquire);
        let mut post_msg_stalls: u32 = 0;

        while ctrl_worker.action() == ScrollFinishAction::Running {
            let cur_reset_seq = ctrl_worker.reset_seq.load(Ordering::Acquire);
            if cur_reset_seq != seen_reset_seq {
                seen_reset_seq = cur_reset_seq;
                post_msg_stalls = 0;
                let next_dir = ctrl_worker.direction();
                let cap_r = capture_port.clone();
                let st_r = stitcher_cell.clone();
                let reset_out = cx
                    .background_executor()
                    .spawn(async move {
                        let fresh = cap_r.capture_screen_pixel_rect(phys_rect).ok()?;
                        let cfg = StitchConfig {
                            direction: next_dir,
                            ..StitchConfig::default()
                        };
                        let mut st = ScrollStitcher::new(fresh, cfg);
                        let prev = build_preview_for(&mut st);
                        let (w, h) = st.dimensions();
                        if let Ok(mut guard) = st_r.lock() {
                            *guard = Some(st);
                        }
                        Some((prev, w, h))
                    })
                    .await;
                if let Some((prev, w, h)) = reset_out {
                    push_scroll_ui(
                        ScrollUiUpdate {
                            preview: Some(prev),
                            total_w: w,
                            total_h: h,
                            dir: next_dir,
                            budget_hit: false,
                            auto_on: false,
                            status_notice: Some(ScrollStatusNotice::Ready),
                        },
                        cx,
                    );
                }
                continue;
            }

            let auto_enabled = ctrl_worker.auto_enabled.load(Ordering::Acquire);
            let poll_ms = if auto_enabled { 40 } else { 55 };
            cx.background_executor()
                .timer(Duration::from_millis(poll_ms))
                .await;
            if ctrl_worker.action() != ScrollFinishAction::Running {
                break;
            }

            let cur_dir = ctrl_worker.direction();
            let cap_step = capture_port.clone();
            let st_step = stitcher_cell.clone();
            let ctrl_step = ctrl_worker.clone();
            let use_fallback = post_msg_stalls >= 2;

            let step_out = cx
                .background_executor()
                .spawn(async move {
                    let mut auto_moved = false;
                    let frame = if auto_enabled {
                        let axis_px = match cur_dir {
                            ScrollDirection::Vertical => phys_rect.height,
                            ScrollDirection::Horizontal => phys_rect.width,
                        };
                        let notches = adaptive_scroll_notches(axis_px, scale_factor);
                        let cursor_inside = cap_step
                            .current_cursor_physical_pos()
                            .is_some_and(|(cx_p, cy_p)| phys_rect.contains_point(cx_p, cy_p));
                        let before = cap_step.capture_screen_pixel_rect(phys_rect).ok()?;
                        let _ = cap_step.send_scroll_wheel_at(
                            phys_center,
                            logical_center,
                            notches,
                            cur_dir,
                            use_fallback && cursor_inside,
                        );

                        let mut prev_poll = before.clone();
                        let mut settled = before.clone();
                        let mut saw_motion = false;
                        for _ in 0..7 {
                            if ctrl_step.action() != ScrollFinishAction::Running
                                || !ctrl_step.auto_enabled.load(Ordering::Acquire)
                            {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(35));
                            let Some(cur_poll) = cap_step.capture_screen_pixel_rect(phys_rect).ok()
                            else {
                                break;
                            };
                            let step_diff = frame_motion_diff(&prev_poll, &cur_poll);
                            if !saw_motion && frame_motion_diff(&before, &cur_poll) >= 1.8 {
                                saw_motion = true;
                            }
                            settled = cur_poll;
                            if saw_motion && step_diff < 1.2 {
                                break;
                            }
                            prev_poll = settled.clone();
                        }
                        auto_moved = saw_motion;
                        settled
                    } else {
                        cap_step.capture_screen_pixel_rect(phys_rect).ok()?
                    };

                    let mut guard = st_step.lock().ok()?;
                    let stitcher = guard.as_mut()?;
                    let outcome = stitcher.push_frame(&frame);
                    let (tw, th) = stitcher.dimensions();
                    match outcome {
                        StitchStepOutcome::ExtendedForward { .. }
                        | StitchStepOutcome::ExtendedReverse { .. }
                        | StitchStepOutcome::ViewportMoved { .. } => {
                            let preview = build_preview_for(stitcher);
                            Some((
                                Some(preview),
                                tw,
                                th,
                                false,
                                ctrl_step.auto_enabled.load(Ordering::Acquire),
                                false,
                                true,
                                false,
                            ))
                        }
                        StitchStepOutcome::BudgetReached { .. } => {
                            ctrl_step.auto_enabled.store(false, Ordering::Release);
                            let preview = build_preview_for(stitcher);
                            Some((Some(preview), tw, th, true, false, true, true, false))
                        }
                        StitchStepOutcome::DuplicateOrStopped
                            if auto_enabled && stitcher.is_scroll_stopped() =>
                        {
                            ctrl_step.auto_enabled.store(false, Ordering::Release);
                            Some((None, tw, th, false, false, false, auto_moved, true))
                        }
                        _ => Some((
                            None,
                            tw,
                            th,
                            false,
                            ctrl_step.auto_enabled.load(Ordering::Acquire),
                            false,
                            auto_moved,
                            false,
                        )),
                    }
                })
                .await;

            if let Some((preview, tw, th, budget_hit, auto_on, should_break, moved, auto_stopped)) =
                step_out
            {
                if auto_enabled {
                    if moved {
                        post_msg_stalls = 0;
                    } else {
                        post_msg_stalls = post_msg_stalls.saturating_add(1);
                    }
                } else {
                    post_msg_stalls = 0;
                }
                let notice = if budget_hit {
                    Some(ScrollStatusNotice::BudgetHit)
                } else if auto_stopped {
                    Some(ScrollStatusNotice::AutoStopped)
                } else if auto_enabled && post_msg_stalls >= 3 {
                    Some(ScrollStatusNotice::Stalled)
                } else {
                    None
                };
                if preview.is_some() || budget_hit || auto_stopped || !auto_on || notice.is_some() {
                    push_scroll_ui(
                        ScrollUiUpdate {
                            preview,
                            total_w: tw,
                            total_h: th,
                            dir: cur_dir,
                            budget_hit,
                            auto_on,
                            status_notice: notice,
                        },
                        cx,
                    );
                }
                if should_break {
                    break;
                }
            }
        }

        let exit_action = ctrl_worker.action();
        let final_img = cx
            .background_executor()
            .spawn(async move {
                if exit_action == ScrollFinishAction::Cancel {
                    return None;
                }
                let stitcher = stitcher_cell.lock().ok().and_then(|mut g| g.take())?;
                Some(stitcher.finalize())
            })
            .await;

        let _ = this.update(cx, |coord, cx| {
            coord.finish_scroll_worker_session(exit_action, final_img, logical_rect, cx);
        });
    })
    .detach();
}

/// Modal prompt surfaced when macOS Screen Recording permission has not yet been granted.
/// Supports keyboard navigation (`Esc` cancel, `Enter` open System Settings) and live re-checking.
pub(crate) struct PermissionPromptView {
    locale: ResolvedLocale,
    theme_mode: ThemeMode,
    port: Arc<dyn ScreenCapturePort>,
    coord: Entity<CaptureCoordinator>,
    focus_handle: FocusHandle,
    still_denied_notice: bool,
}

impl PermissionPromptView {
    pub fn new(
        locale: ResolvedLocale,
        theme_mode: ThemeMode,
        port: Arc<dyn ScreenCapturePort>,
        coord: Entity<CaptureCoordinator>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            locale,
            theme_mode,
            port,
            coord,
            focus_handle: cx.focus_handle(),
            still_denied_notice: false,
        }
    }

    fn handle_dismiss(&mut self, _: &DismissPanel, _window: &mut Window, cx: &mut Context<Self>) {
        self.coord.update(cx, |c, cx| c.close_permission_prompt(cx));
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.to_ascii_lowercase().as_str() {
            "escape" => {
                cx.stop_propagation();
                self.coord.update(cx, |c, cx| c.close_permission_prompt(cx));
            }
            "enter" | "return" => {
                cx.stop_propagation();
                self.port.open_permission_settings();
            }
            _ => {}
        }
    }

    fn recheck_permission(&mut self, cx: &mut Context<Self>) {
        if self.port.permission_state() == PermissionState::Granted {
            let coord = self.coord.clone();
            coord.update(cx, |c, cx| {
                c.close_permission_prompt(cx);
                c.start_screenshot(cx);
            });
        } else {
            self.still_denied_notice = true;
            cx.notify();
        }
    }
}

impl Focusable for PermissionPromptView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PermissionPromptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ThemeTokens::resolve(self.theme_mode, window.appearance());
        let port = self.port.clone();
        let coord_close = self.coord.clone();
        let weak_recheck = cx.entity().downgrade();

        div()
            .id("perm-prompt-root")
            .size_full()
            .bg(theme.solid_panel_bg)
            .border_1()
            .border_color(theme.border)
            .p(px(20.0))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(12.0))
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::handle_dismiss))
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(t(self.locale, TextKey::CapturePermissionTitle)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .text_color(theme.text_secondary)
                            .child(t(self.locale, TextKey::CapturePermissionHint)),
                    )
                    .when(self.still_denied_notice, |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.danger)
                                .child(t(self.locale, TextKey::SettingCaptureScreenPermMissing)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(subtle_button(
                        "perm-cancel",
                        t(self.locale, TextKey::CaptureActionCancel),
                        true,
                        None,
                        Some(theme.border),
                        theme,
                        move |_w, cx| {
                            coord_close.update(cx, |c, cx| c.close_permission_prompt(cx));
                        },
                    ))
                    .child(subtle_button(
                        "perm-recheck",
                        t(self.locale, TextKey::CapturePermissionRecheck),
                        true,
                        Some(Icon::Refresh),
                        Some(theme.border),
                        theme,
                        move |_w, cx| {
                            let _ = weak_recheck.update(cx, |v, cx| v.recheck_permission(cx));
                        },
                    ))
                    .child(solid_button(
                        "perm-open",
                        t(self.locale, TextKey::CapturePermissionOpenSettings),
                        SolidButtonTone::Primary,
                        true,
                        Some(Icon::Settings),
                        theme,
                        move |_w, _cx| {
                            port.open_permission_settings();
                        },
                    )),
            )
    }
}
