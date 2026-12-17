/// Generates a crisp 32x32 RGBA tray emblem for Snipark (rounded cobalt card with white clip bar).
pub fn tray_icon_rgba(paused: bool) -> (Vec<u8>, u32, u32) {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    let (bg_r, bg_g, bg_b) = if paused {
        (110u8, 122u8, 138u8)
    } else {
        (24u8, 84u8, 180u8)
    };

    for y in 0..size {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            let in_card = (4..28).contains(&x) && (5..29).contains(&y);
            let corner_cut = (x == 4 || x == 27) && (y == 5 || y == 28);
            let in_clip = (11..21).contains(&x) && (2..8).contains(&y);
            let in_line1 = (9..23).contains(&x) && (13..16).contains(&y);
            let in_line2 = (9..20).contains(&x) && (19..22).contains(&y);

            if in_clip {
                rgba[idx] = 241;
                rgba[idx + 1] = 244;
                rgba[idx + 2] = 248;
                rgba[idx + 3] = 255;
            } else if in_card && !corner_cut {
                if in_line1 || in_line2 {
                    rgba[idx] = 255;
                    rgba[idx + 1] = 255;
                    rgba[idx + 2] = 255;
                    rgba[idx + 3] = 245;
                } else {
                    rgba[idx] = bg_r;
                    rgba[idx + 1] = bg_g;
                    rgba[idx + 2] = bg_b;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }

    (rgba, size, size)
}
