/// Generates a crisp 32x32 anti-aliased RGBA system tray icon matching Snipark's brand mark:
/// tilted cobalt-blue rounded card held by a coral-red paperclip on a soft ice-white squircle
/// (or muted slate-grey palette when clipboard capture is paused).
pub fn tray_icon_rgba(paused: bool) -> (Vec<u8>, u32, u32) {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    let (card_top, card_bot, clip_col, tile_top, tile_bot) = if paused {
        (
            (118.0f32, 128.0f32, 144.0f32),
            (88.0f32, 98.0f32, 114.0f32),
            (176.0f32, 134.0f32, 128.0f32),
            (238.0f32, 241.0f32, 246.0f32),
            (218.0f32, 224.0f32, 232.0f32),
        )
    } else {
        (
            (46.0f32, 116.0f32, 246.0f32),
            (24.0f32, 82.0f32, 214.0f32),
            (252.0f32, 94.0f32, 74.0f32),
            (242.0f32, 248.0f32, 255.0f32),
            (218.0f32, 236.0f32, 252.0f32),
        )
    };

    // Counter-clockwise tilt matching assets/Snipark.png (~11.5 degrees)
    let angle = -0.20f32;
    let cos_a = angle.cos();
    let sin_a = angle.sin();
    let inv_size = 1.0 / size as f32;

    for y in 0..size {
        for x in 0..size {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;

            // 4x4 supersampling for silky smooth curves at 32x32 and 16x16 taskbar scales
            for sy in 0..4 {
                let py = (y as f32 + (sy as f32 + 0.5) * 0.25) * inv_size;
                for sx in 0..4 {
                    let px = (x as f32 + (sx as f32 + 0.5) * 0.25) * inv_size;

                    // 1. Soft ice-sky continuous superellipse squircle backdrop
                    let nx = ((px - 0.5) / 0.455).abs();
                    let ny = ((py - 0.5) / 0.455).abs();
                    if nx.powf(4.6) + ny.powf(4.6) > 1.0 {
                        continue;
                    }

                    let tg = ((px * 0.35 + py * 0.65 - 0.08) / 0.84).clamp(0.0, 1.0);
                    let mut r = lerp(tile_top.0, tile_bot.0, tg);
                    let mut g = lerp(tile_top.1, tile_bot.1, tg);
                    let mut b = lerp(tile_top.2, tile_bot.2, tg);

                    // Subtle cool border rim so the light squircle stays crisp over light taskbars
                    let d_tile = (nx.powf(4.6) + ny.powf(4.6)).powf(1.0 / 4.6);
                    if d_tile > 0.945 {
                        let rim_t = ((d_tile - 0.945) / 0.055).clamp(0.0, 1.0) * 0.24;
                        r = lerp(r, 120.0, rim_t);
                        g = lerp(g, 152.0, rim_t);
                        b = lerp(b, 198.0, rim_t);
                    }

                    // Transform into tilted card local space centered at (0.50, 0.56)
                    let dx = px - 0.50;
                    let dy = py - 0.56;
                    let lx = dx * cos_a - dy * sin_a;
                    let ly = dx * sin_a + dy * cos_a;

                    // 2. Soft drop shadow beneath tilted card
                    let d_sh = sd_round_box(lx - 0.015, ly - 0.032, 0.275, 0.275, 0.068);
                    if d_sh < 0.075 {
                        let sh = (1.0 - d_sh.max(0.0) / 0.075) * 0.18;
                        r = lerp(r, 18.0, sh);
                        g = lerp(g, 38.0, sh);
                        b = lerp(b, 84.0, sh);
                    }

                    // 3. Back arch of the coral-red paperclip (peeking behind the top edge of the card)
                    let d_clip_back = sd_capsule_loop_back(lx, ly);
                    if d_clip_back <= 0.0 {
                        r = clip_col.0 * 0.90;
                        g = clip_col.1 * 0.90;
                        b = clip_col.2 * 0.90;
                    }

                    // 4. Main tilted cobalt-blue card
                    let d_card = sd_round_box(lx, ly, 0.275, 0.275, 0.068);
                    if d_card <= 0.0 {
                        let ct = ((ly + 0.275) / 0.55).clamp(0.0, 1.0);
                        r = lerp(card_top.0, card_bot.0, ct);
                        g = lerp(card_top.1, card_bot.1, ct);
                        b = lerp(card_top.2, card_bot.2, ct);
                        // Soft inner highlight on top-left bevel
                        if d_card > -0.025 && ly < 0.0 {
                            r = lerp(r, 160.0, 0.18);
                            g = lerp(g, 200.0, 0.18);
                            b = lerp(b, 255.0, 0.18);
                        }
                    }

                    // 5. Front coral-red paperclip U-prong over the card face (with tiny shadow)
                    let d_clip_front_sh = sd_capsule_loop_front(lx - 0.010, ly - 0.018);
                    if d_card <= 0.0 && d_clip_front_sh < 0.032 {
                        let sh = (1.0 - d_clip_front_sh.max(0.0) / 0.032) * 0.24;
                        r = lerp(r, 10.0, sh);
                        g = lerp(g, 24.0, sh);
                        b = lerp(b, 64.0, sh);
                    }
                    let d_clip_front = sd_capsule_loop_front(lx, ly);
                    if d_clip_front <= 0.0 {
                        let hi = (1.0 - (ly + 0.34).clamp(0.0, 0.34) / 0.34) * 0.14;
                        r = lerp(clip_col.0, 255.0, hi);
                        g = lerp(clip_col.1, 185.0, hi);
                        b = lerp(clip_col.2, 170.0, hi);
                    }

                    acc_r += r;
                    acc_g += g;
                    acc_b += b;
                    acc_a += 1.0;
                }
            }

            let idx = ((y * size + x) * 4) as usize;
            if acc_a > 0.0 {
                rgba[idx] = (acc_r / acc_a).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = (acc_g / acc_a).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = (acc_b / acc_a).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = ((acc_a / 16.0) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    (rgba, size, size)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn sd_round_box(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let dx = px.abs() - (hx - r);
    let dy = py.abs() - (hy - r);
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay)).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

/// Top arch of the paperclip looping behind the upper card edge.
#[inline]
fn sd_capsule_loop_back(lx: f32, ly: f32) -> f32 {
    let cx = -0.025f32;
    let cy = -0.278f32;
    let rad = 0.088f32;
    let half_w = 0.028f32;
    // Upper semicircular arch (ly <= cy) + left leg going down behind the card
    let d_arc = if ly <= cy {
        ((lx - cx).hypot(ly - cy) - rad).abs() - half_w
    } else {
        1.0
    };
    let d_left = sd_segment(lx, ly, cx - rad, cy, cx - rad, -0.23) - half_w;
    d_arc.min(d_left)
}

/// Front descending leg + bottom U-turn + inner prong resting cleanly over the cobalt card.
#[inline]
fn sd_capsule_loop_front(lx: f32, ly: f32) -> f32 {
    let cx = -0.025f32;
    let cy_top = -0.278f32;
    let rad_outer = 0.088f32;
    let right_x = cx + rad_outer;
    let inner_x = right_x - 0.104;
    let bot_cy = -0.105f32;
    let bot_r = 0.052f32;
    let half_w = 0.028f32;

    let d_right_leg = sd_segment(lx, ly, right_x, cy_top, right_x, bot_cy) - half_w;
    let d_bot_arc = if ly >= bot_cy {
        ((lx - (inner_x + bot_r)).hypot(ly - bot_cy) - bot_r).abs() - half_w
    } else {
        1.0
    };
    let d_inner_leg = sd_segment(lx, ly, inner_x, bot_cy, inner_x, -0.215) - half_w;
    d_right_leg.min(d_bot_arc).min(d_inner_leg)
}
