//! Shared, platform-independent icon renderer for the tray and EXE resources.
//!
//! Uses analytical SDF geometry with explicit pixel-grid hinting at small
//! taskbar sizes (16–32 px) so straight outer edges, the 1 px machined rim,
//! viewfinder brackets, and the glowing center selection pane snap to integer
//! pixel boundaries instead of blurring across fractional subpixels.

#[inline]
fn sd_rounded_box(px: f32, py: f32, half_w: f32, half_h: f32, radius: f32) -> f32 {
    let r = radius.min(half_w).min(half_h).max(0.0);
    let qx = px.abs() - (half_w - r);
    let qy = py.abs() - (half_h - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

/// Signed distance in pixel coordinates to a pixel-hinted rounded L-bracket
/// in the top-left (`sign = -1.0`) or bottom-right (`sign = 1.0`) quadrant.
#[inline]
fn sd_corner_bracket_px(
    dx: f32,
    dy: f32,
    sign: f32,
    centerline: f32,
    corner_r: f32,
    arm_end: f32,
) -> f32 {
    let x = dx * sign;
    let y = dy * sign;
    let inner = (centerline - corner_r).max(arm_end);

    let d_h = sd_segment(x, y, arm_end, centerline, inner, centerline);
    let d_v = sd_segment(x, y, centerline, arm_end, centerline, inner);
    let d_arc = if x >= inner && y >= inner {
        ((x - inner).hypot(y - inner) - corner_r).abs()
    } else {
        let ex = x - inner;
        let ey = y - inner;
        (ex - corner_r).hypot(ey).min(ex.hypot(ey - corner_r))
    };
    d_h.min(d_v).min(d_arc)
}

#[inline]
fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    [
        a[0] * inv + b[0] * t,
        a[1] * inv + b[1] * t,
        a[2] * inv + b[2] * t,
    ]
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

struct IconMetrics {
    badge_half: f32,
    badge_r: f32,
    rim_w: f32,
    pane_half: f32,
    pane_r: f32,
    bracket_center: f32,
    bracket_half_w: f32,
    bracket_r: f32,
    bracket_arm_end: f32,
    glow_strength: f32,
    use_squircle: bool,
}

/// Pixel-grid-hinted vector geometry: snaps all straight outer edges, borders,
/// center selection pane edges, and viewfinder bracket arms to integer pixel
/// boundaries at small taskbar sizes (16–32 px), while transitioning seamlessly
/// into a continuous superellipse at 40–256 px.
fn icon_metrics(size: usize) -> IconMetrics {
    let s = size as f32;
    let half = s * 0.5;
    if size <= 36 {
        let pad = if size <= 20 { 0.0 } else { 1.0 };
        let badge_half = half - pad;
        let rim_w = 1.0;
        let (pane_half, bracket_outer, stroke_w, badge_r, pane_r, bracket_r, arm_end) = match size {
            // 16px: 1 rim + 1 gap + 1 white + 2 moat + 6 blue + 2 moat + 1 white + 1 gap + 1 rim
            0..=17 => (3.0, 6.0, 1.0, 4.0, 1.0, 1.5, 1.5),
            // 20px: 1 rim + 1 gap + 2 white + 2 moat + 8 blue + 2 moat + 2 white + 1 gap + 1 rim
            18..=21 => (4.0, 8.0, 2.0, 4.5, 1.5, 2.0, 2.0),
            // 24px: 1 pad + 1 rim + 1 gap + 2 white + 3 moat + 8 blue ... -> 10px blue + 2px moat!
            22..=26 => (5.0, 9.0, 2.0, 5.5, 2.0, 2.2, 2.0),
            // 28px: 1 pad + 1 rim + 1 gap + 2 white + 3 moat + 12 blue ... -> 10px blue + 3px moat!
            27..=30 => (5.0, 11.0, 2.0, 6.5, 2.0, 2.6, 2.5),
            // 32px: 1 pad + 1 rim + 2 gap + 2 white + 3 moat + 14 blue -> 12px blue + 3px moat + 3px white!
            _ => (6.0, 12.0, 3.0, 7.5, 2.5, 3.0, 3.0),
        };
        IconMetrics {
            badge_half,
            badge_r,
            rim_w,
            pane_half,
            pane_r,
            bracket_center: bracket_outer - stroke_w * 0.5,
            bracket_half_w: stroke_w * 0.5,
            bracket_r,
            bracket_arm_end: arm_end,
            glow_strength: 0.14,
            use_squircle: false,
        }
    } else {
        let badge_half = s * 0.45;
        IconMetrics {
            badge_half,
            badge_r: s * 0.22,
            rim_w: (s * 0.024).max(1.5),
            pane_half: s * 0.165,
            pane_r: s * 0.052,
            bracket_center: s * 0.285,
            bracket_half_w: s * 0.035,
            bracket_r: s * 0.08,
            bracket_arm_end: s * 0.065,
            glow_strength: 0.26,
            use_squircle: true,
        }
    }
}

/// Render the "Tokyo Night Day Porcelain Aperture" icon at any target pixel size
/// using an analytical SDF shader with 8x8 supersampling (premultiplied BGRA8 output).
pub(crate) fn render_icon_pixels(size: usize) -> Vec<u8> {
    let mut pixels = vec![0u8; size * size * 4];
    const SAMPLES: usize = 8;
    let inv_samples = 1.0 / SAMPLES as f32;
    let sample_count = (SAMPLES * SAMPLES) as f32;
    let center = size as f32 * 0.5;
    let m = icon_metrics(size);

    for y in 0..size {
        for x in 0..size {
            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;

            for sy in 0..SAMPLES {
                let dy = y as f32 + (sy as f32 + 0.5) * inv_samples - center;
                for sx in 0..SAMPLES {
                    let dx = x as f32 + (sx as f32 + 0.5) * inv_samples - center;

                    // 1. Pixel-snapped rounded container (continuous squircle at >=40px).
                    let badge_d = if m.use_squircle {
                        let p = 4.2_f32;
                        let ax = (dx.abs() / m.badge_half).powf(p);
                        let ay = (dy.abs() / m.badge_half).powf(p);
                        ((ax + ay).powf(1.0 / p) - 1.0) * m.badge_half
                    } else {
                        sd_rounded_box(dx, dy, m.badge_half, m.badge_half, m.badge_r)
                    };
                    if badge_d > 0.0 {
                        continue;
                    }

                    // 2. Tokyo Night Day cool porcelain-lavender vertical gradient base.
                    let vt = ((dy + m.badge_half) / (2.0 * m.badge_half)).clamp(0.0, 1.0);
                    let mut rgb = if vt < 0.5 {
                        lerp3([251.0, 252.0, 255.0], [236.0, 239.0, 248.0], vt * 2.0)
                    } else {
                        lerp3(
                            [236.0, 239.0, 248.0],
                            [215.0, 221.0, 238.0],
                            (vt - 0.5) * 2.0,
                        )
                    };

                    // 3. Soft sky-cobalt ambient wash behind the center selection pane.
                    let norm_r2 = (dx * dx + dy * dy) / (m.badge_half * m.badge_half);
                    let glow = (m.glow_strength * 0.72) * (-norm_r2 / 0.36).exp();
                    rgb = lerp3(rgb, [168.0, 204.0, 255.0], glow);

                    // 4. Tactile subtle elevation shadow beneath the blue selection pane (large sizes).
                    let pane_d = sd_rounded_box(dx, dy, m.pane_half, m.pane_half, m.pane_r);
                    if size >= 40 && pane_d > 0.0 {
                        let sh_d = sd_rounded_box(
                            dx,
                            dy - size as f32 * 0.022,
                            m.pane_half,
                            m.pane_half,
                            m.pane_r,
                        )
                        .max(0.0);
                        let sh_blur = size as f32 * 0.06;
                        let sh_a = 0.20 * (-(sh_d / sh_blur).powi(2) * 2.1).exp();
                        rgb = lerp3(rgb, [34.0, 56.0, 118.0], sh_a);
                    }

                    // 5. Crisp 1px Tokyo Day indigo-slate rim (top-lit, grounded bottom) so
                    //    the light porcelain badge stays razor-sharp on bright white taskbars.
                    if badge_d >= -m.rim_w {
                        let rim_col = lerp3([148.0, 162.0, 202.0], [104.0, 118.0, 162.0], vt);
                        let rim_strength = if size <= 36 { 0.94 } else { 0.88 };
                        rgb = lerp3(rgb, rim_col, rim_strength);
                    } else if size >= 40 && badge_d >= -m.rim_w * 2.0 && dy < 0.0 {
                        // Delicate ceramic inner top specular highlight.
                        let sheen = (1.0 - vt * 2.0).clamp(0.0, 1.0) * 0.65;
                        rgb = lerp3(rgb, [255.0, 255.0, 255.0], sheen);
                    }

                    // 6. Luminous Tokyo Night Day cobalt selection pane (#4EA8FF -> #2E7DE9 -> #215CCC).
                    if pane_d <= 0.0 {
                        let diag = ((dx + dy) / (m.pane_half * 2.4) + 0.5).clamp(0.0, 1.0);
                        let mut pane = if diag < 0.5 {
                            lerp3([78.0, 168.0, 255.0], [46.0, 125.0, 233.0], diag * 2.0)
                        } else {
                            lerp3(
                                [46.0, 125.0, 233.0],
                                [31.0, 88.0, 198.0],
                                (diag - 0.5) * 2.0,
                            )
                        };
                        if size >= 24 {
                            let sheen = smoothstep(-m.rim_w * 1.1, 0.0, pane_d)
                                * smoothstep(0.2 * m.pane_half, -0.7 * m.pane_half, dx + dy);
                            pane = lerp3(pane, [224.0, 242.0, 255.0], sheen * 0.42);
                        }
                        rgb = pane;
                    }

                    // 7. Sweeping diagonal Tokyo Day Deep Indigo Ink viewfinder brackets.
                    let b_tl = sd_corner_bracket_px(
                        dx,
                        dy,
                        -1.0,
                        m.bracket_center,
                        m.bracket_r,
                        m.bracket_arm_end,
                    );
                    let b_br = sd_corner_bracket_px(
                        dx,
                        dy,
                        1.0,
                        m.bracket_center,
                        m.bracket_r,
                        m.bracket_arm_end,
                    );
                    if b_tl.min(b_br) <= m.bracket_half_w {
                        rgb = lerp3([54.0, 74.0, 132.0], [36.0, 50.0, 94.0], vt);
                    }

                    acc_r += rgb[0];
                    acc_g += rgb[1];
                    acc_b += rgb[2];
                    acc_a += 255.0;
                }
            }

            let offset = (y * size + x) * 4;
            let a = (acc_a / sample_count).round().clamp(0.0, 255.0) as u8;
            let b = (acc_b / sample_count).round().clamp(0.0, a as f32) as u8;
            let g = (acc_g / sample_count).round().clamp(0.0, a as f32) as u8;
            let r = (acc_r / sample_count).round().clamp(0.0, a as f32) as u8;
            pixels[offset] = b;
            pixels[offset + 1] = g;
            pixels[offset + 2] = r;
            pixels[offset + 3] = a;
        }
    }
    pixels
}
