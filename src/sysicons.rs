// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Wi-Fi, volume and battery icons drawn as smooth shapes (GDI+, anti-
//! aliased) rather than font glyphs, so they show the live state: signal
//! bars, one speaker wave per 25% of volume, the battery's charge, and a
//! plug while it charges. Each is drawn centred on (cx, cy) at size `s`
//! (pixels), so it sits exactly in the middle of its spot.

use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::HDC;

use crate::gfx;

/// Low battery: red.
pub const LOW: COLORREF = COLORREF(80 | (90 << 8) | (230 << 16));

/// Wi-Fi: a dot and three arcs. `level` is 1–4 lit parts (`icons::wifi_level`),
/// or None when not connected (all dim, with a cross).
pub unsafe fn wifi(dc: HDC, cx: f32, cy: f32, s: f32, level: Option<u32>, on: COLORREF, off: COLORREF) {
    let w = 0.11 * s;
    // The fan's point, low enough that the whole icon is centred.
    let apex = cy + 0.30 * s;
    let lit = level.unwrap_or(0);
    for (i, r) in [0.22, 0.42, 0.62].into_iter().enumerate() {
        let color = if level.is_some() && lit >= i as u32 + 2 { on } else { off };
        gfx::arc(dc, cx, apex, r * s, 225.0, 90.0, w, color);
    }
    let dot = 0.08 * s;
    let dot_c = apex - 0.02 * s;
    let color = if level.is_some() && lit >= 1 { on } else { off };
    gfx::round_rect_f(dc, cx - dot, dot_c - dot, 2.0 * dot, 2.0 * dot, dot, color);
    if level.is_none() {
        // Not connected: a small cross at the bottom right.
        let (x, y, k) = (cx + 0.34 * s, cy + 0.26 * s, 0.13 * s);
        gfx::lines_f(dc, &[(x - k, y - k), (x + k, y + k)], 0.1 * s, on);
        gfx::lines_f(dc, &[(x - k, y + k), (x + k, y - k)], 0.1 * s, on);
    }
}

/// How many waves a volume shows: one per 25% (none at 0).
pub fn waves(volume: f32) -> u32 {
    if volume <= 0.005 {
        0
    } else {
        ((volume * 4.0).ceil() as u32).clamp(1, 4)
    }
}

/// Volume: a speaker with up to four waves, or a cross when muted (or no
/// output device).
pub unsafe fn speaker(dc: HDC, cx: f32, cy: f32, s: f32, volume: Option<f32>, muted: bool, on: COLORREF, off: COLORREF) {
    let x0 = cx - 0.56 * s;
    let p = |x: f32, y: f32| (x0 + x * s, cy + y * s);
    let body = [p(0.0, -0.14), p(0.19, -0.14), p(0.44, -0.37), p(0.44, 0.37), p(0.19, 0.14), p(0.0, 0.14)];
    gfx::polygon(dc, &body, on);
    // A thin outline in the same colour softens the corners.
    let mut outline = body.to_vec();
    outline.push(body[0]);
    gfx::lines_f(dc, &outline, 0.07 * s, on);
    let (wx, _) = p(0.36, 0.0);
    match volume {
        Some(v) if !muted => {
            let n = waves(v);
            for (i, r) in [0.22, 0.37, 0.52, 0.67].into_iter().enumerate() {
                let color = if (i as u32) < n { on } else { off };
                gfx::arc(dc, wx, cy, r * s, -40.0, 80.0, 0.085 * s, color);
            }
        }
        _ => {
            let (x, k) = (x0 + 0.82 * s, 0.17 * s);
            gfx::lines_f(dc, &[(x - k, cy - k), (x + k, cy + k)], 0.1 * s, on);
            gfx::lines_f(dc, &[(x - k, cy + k), (x + k, cy - k)], 0.1 * s, on);
        }
    }
}

/// Charging: Windows 11's green.
pub const CHARGING: COLORREF = COLORREF(95 | (203 << 8) | (108 << 16));
/// Energy saver on: Glint's amber.
pub const SAVER: COLORREF = COLORREF(59 | (169 << 8) | (242 << 16));
const BOLT: COLORREF = COLORREF(255 | (255 << 8) | (255 << 16));
const BOLT_EDGE: COLORREF = COLORREF(24 | (23 << 8) | (26 << 16));

/// Battery: the outline and the charge filling it. The charge is green
/// with a white lightning bolt while charging, amber while energy saver is
/// on, red when low on battery, and plain (`on`) otherwise.
pub unsafe fn battery(dc: HDC, cx: f32, cy: f32, s: f32, percent: u8, plugged: bool, saver: bool, on: COLORREF) {
    let (bw, bh) = (1.04 * s, 0.56 * s);
    let x = cx - 0.56 * s;
    let y = cy - bh / 2.0;
    let stroke = 0.08 * s;
    let low = !plugged && percent <= 15;
    let edge = if low { LOW } else { on };
    gfx::round_outline_f(dc, x, y, bw, bh, 0.15 * s, stroke, edge);
    // The terminal on the right.
    let nub_h = 0.22 * s;
    gfx::round_rect_f(dc, x + bw + 0.03 * s, cy - nub_h / 2.0, 0.08 * s, nub_h, 0.03 * s, edge);
    // The charge.
    let inset = 0.12 * s;
    let (iw, ih) = (bw - 2.0 * inset, bh - 2.0 * inset);
    let fill_w = if percent == 0 { 0.0 } else { (iw * percent.min(100) as f32 / 100.0).max(0.08 * s) };
    let fill = if saver {
        SAVER
    } else if low {
        LOW
    } else if plugged {
        CHARGING
    } else {
        on
    };
    gfx::round_rect_f(dc, x + inset, y + inset, fill_w, ih, 0.05 * s, fill);
    if plugged {
        // A lightning bolt across the middle, outlined so it reads on the charge.
        let bx = x + bw / 2.0;
        let pts = [(0.06, -0.31), (-0.13, 0.04), (-0.01, 0.04), (-0.06, 0.31), (0.13, -0.04), (0.01, -0.04)];
        let bolt: Vec<(f32, f32)> = pts.iter().map(|(px, py)| (bx + px * s, cy + py * s)).collect();
        let mut ring = bolt.clone();
        ring.push(bolt[0]);
        gfx::lines_f(dc, &ring, 0.09 * s, BOLT_EDGE);
        gfx::polygon(dc, &bolt, BOLT);
    }
}
