// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Smooth drawing for every Glint window.
//!
//! Plain GDI draws round shapes without anti-aliasing (stair-stepped
//! corners and circles). Shapes go through GDI+ here, anti-aliased, onto
//! the same device context; text stays with GDI (ClearType). Fonts pick
//! Windows 11's own UI faces when the PC has them.

use std::cell::Cell;
use std::sync::OnceLock;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, POINT, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;

/// Starts GDI+ once, at Glint's start, and loads Glint's icon fonts.
pub fn startup() {
    let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
    let mut token = 0usize;
    unsafe {
        let _ = GdiplusStartup(&mut token, &input, std::ptr::null_mut());
    }
    load_icon_fonts();
}

// Phosphor's icons (MIT), cut down to the glyphs in glyphs.rs.
static PHOSPHOR: &[u8] = include_bytes!("../assets/phosphor.ttf");
static PHOSPHOR_BOLD: &[u8] = include_bytes!("../assets/phosphor-bold.ttf");
static PHOSPHOR_FILL: &[u8] = include_bytes!("../assets/phosphor-fill.ttf");

/// Which Phosphor weight to draw with.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Weight {
    Regular,
    /// Thicker strokes: the dock, where icons are small and must read at a glance.
    Bold,
    Fill,
}

/// Adds the icon fonts for Glint alone: nothing is installed, and they go
/// away with the process.
fn load_icon_fonts() {
    for data in [PHOSPHOR, PHOSPHOR_BOLD, PHOSPHOR_FILL] {
        let mut n = 0u32;
        let h = unsafe { AddFontMemResourceEx(data.as_ptr().cast(), data.len() as u32, None, &mut n) };
        if h.is_invalid() || n == 0 {
            crate::util::log("couldn't load the icon font");
        }
    }
}

/// Phosphor at `height` pixels (CreateFont's height: negative for the
/// glyph's em size), regular or filled. The caller owns the font. Made
/// directly, not through `pick_face`: fonts added from memory can't be
/// enumerated, so the installed-face check would miss them.
pub fn icon_font(height: i32, weight: Weight) -> HFONT {
    let face = match weight {
        Weight::Regular => w!("Phosphor"),
        Weight::Bold => w!("Phosphor-Bold"),
        Weight::Fill => w!("Phosphor-Fill"),
    };
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            face,
        )
    }
}

fn argb(c: COLORREF) -> u32 {
    let (r, g, b) = (c.0 & 0xFF, (c.0 >> 8) & 0xFF, (c.0 >> 16) & 0xFF);
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

thread_local! {
    /// The GDI+ surface of the paint in progress (see `Batch`): its DC and
    /// graphics.
    static BATCH: Cell<(isize, *mut GpGraphics)> = const { Cell::new((0, std::ptr::null_mut())) };
}

unsafe fn new_graphics(dc: HDC) -> Option<*mut GpGraphics> {
    let mut g: *mut GpGraphics = std::ptr::null_mut();
    if GdipCreateFromHDC(dc, &mut g).0 != 0 || g.is_null() {
        return None;
    }
    let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias8x8);
    let _ = GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    Some(g)
}

/// One GDI+ surface shared by every shape drawn on `dc` until it's
/// dropped, instead of one per shape. Make one per paint, on the memory
/// DC, after selecting its bitmap and before drawing.
pub struct Batch {
    prev: (isize, *mut GpGraphics),
}

pub unsafe fn batch(dc: HDC) -> Batch {
    let prev = BATCH.with(|b| b.get());
    if let Some(g) = new_graphics(dc) {
        BATCH.with(|b| b.set((dc.0 as isize, g)));
    }
    Batch { prev }
}

impl Drop for Batch {
    fn drop(&mut self) {
        let (_, g) = BATCH.with(|b| b.replace(self.prev));
        if !g.is_null() && g != self.prev.1 {
            unsafe {
                let _ = GdipDeleteGraphics(g);
            }
        }
    }
}

/// An anti-aliased GDI+ surface on `dc`, flushed when dropped (so GDI text
/// drawn afterwards lands on top). Borrows the paint's `Batch` surface when
/// there is one for this DC.
struct Surface {
    g: *mut GpGraphics,
    owned: bool,
}

impl Surface {
    unsafe fn new(dc: HDC) -> Option<Surface> {
        let (bdc, bg) = BATCH.with(|b| b.get());
        if bdc == dc.0 as isize && !bg.is_null() {
            return Some(Surface { g: bg, owned: false });
        }
        new_graphics(dc).map(|g| Surface { g, owned: true })
    }

    unsafe fn fill_path(&self, path: *mut GpPath, color: COLORREF) {
        let mut brush: *mut GpSolidFill = std::ptr::null_mut();
        if GdipCreateSolidFill(argb(color), &mut brush).0 == 0 {
            let _ = GdipFillPath(self.g, brush.cast(), path);
            let _ = GdipDeleteBrush(brush.cast());
        }
    }

    unsafe fn pen(&self, color: COLORREF, width: f32) -> *mut GpPen {
        let mut pen: *mut GpPen = std::ptr::null_mut();
        let _ = GdipCreatePen1(argb(color), width, UnitPixel, &mut pen);
        if !pen.is_null() {
            let _ = GdipSetPenLineCap197819(pen, LineCapRound, LineCapRound, DashCapRound);
        }
        pen
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            if self.owned {
                let _ = GdipDeleteGraphics(self.g);
            } else {
                // Finish this shape before any GDI text goes on top.
                let _ = GdipFlush(self.g, FlushIntentionSync);
            }
        }
    }
}

/// A rounded-rectangle path. `diameter` is the corner circle's size (the
/// same meaning as GDI's RoundRect), capped to the rectangle.
unsafe fn rounded_path(r: RECT, diameter: f32) -> *mut GpPath {
    let mut path: *mut GpPath = std::ptr::null_mut();
    let _ = GdipCreatePath(FillModeAlternate, &mut path);
    let (x, y) = (r.left as f32, r.top as f32);
    let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    let d = diameter.min(w).min(h).max(0.0);
    if d < 1.0 {
        let _ = GdipAddPathRectangle(path, x, y, w, h);
        return path;
    }
    let _ = GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    let _ = GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
    let _ = GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
    let _ = GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
    let _ = GdipClosePathFigure(path);
    path
}

/// A filled rounded rectangle (or pill, when `diameter` ≥ the height).
pub unsafe fn round_rect(dc: HDC, r: RECT, diameter: i32, color: COLORREF) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let Some(s) = Surface::new(dc) else { return };
    let path = rounded_path(r, diameter as f32);
    s.fill_path(path, color);
    let _ = GdipDeletePath(path);
}

/// A rounded rectangle's outline, `width` pixels wide, inside `r`.
pub unsafe fn round_outline(dc: HDC, r: RECT, diameter: i32, color: COLORREF, width: f32) {
    let Some(s) = Surface::new(dc) else { return };
    let half = (width / 2.0).ceil() as i32;
    let inner = RECT { left: r.left + half, top: r.top + half, right: r.right - half, bottom: r.bottom - half };
    let path = rounded_path(inner, diameter as f32 - width);
    let pen = s.pen(color, width);
    let _ = GdipDrawPath(s.g, pen, path);
    let _ = GdipDeletePen(pen);
    let _ = GdipDeletePath(path);
}

/// A filled circle or ellipse in the box `r`.
pub unsafe fn ellipse(dc: HDC, r: RECT, color: COLORREF) {
    let Some(s) = Surface::new(dc) else { return };
    let mut brush: *mut GpSolidFill = std::ptr::null_mut();
    if GdipCreateSolidFill(argb(color), &mut brush).0 == 0 {
        let _ = GdipFillEllipse(s.g, brush.cast(), r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
        let _ = GdipDeleteBrush(brush.cast());
    }
}

/// A connected line with round ends and joins.
pub unsafe fn lines(dc: HDC, pts: &[POINT], width: f32, color: COLORREF) {
    let Some(s) = Surface::new(dc) else { return };
    let p: Vec<PointF> = pts.iter().map(|p| PointF { X: p.x as f32, Y: p.y as f32 }).collect();
    let pen = s.pen(color, width);
    let _ = GdipDrawLines(s.g, pen, p.as_ptr(), p.len() as i32);
    let _ = GdipDeletePen(pen);
}

/// Like `lines`, with points between pixels (for smooth animation).
pub unsafe fn lines_f(dc: HDC, pts: &[(f32, f32)], width: f32, color: COLORREF) {
    let Some(s) = Surface::new(dc) else { return };
    let p: Vec<PointF> = pts.iter().map(|(x, y)| PointF { X: *x, Y: *y }).collect();
    let pen = s.pen(color, width);
    let _ = GdipDrawLines(s.g, pen, p.as_ptr(), p.len() as i32);
    let _ = GdipDeletePen(pen);
}


/// A filled polygon.
pub unsafe fn polygon(dc: HDC, pts: &[(f32, f32)], color: COLORREF) {
    let Some(s) = Surface::new(dc) else { return };
    let p: Vec<PointF> = pts.iter().map(|(x, y)| PointF { X: *x, Y: *y }).collect();
    let mut brush: *mut GpSolidFill = std::ptr::null_mut();
    if GdipCreateSolidFill(argb(color), &mut brush).0 == 0 {
        let _ = GdipFillPolygon(s.g, brush.cast(), p.as_ptr(), p.len() as i32, FillModeAlternate);
        let _ = GdipDeleteBrush(brush.cast());
    }
}

/// An arc of the circle around (cx, cy), stroked with round ends. Angles
/// in degrees, clockwise from 3 o'clock (so 270 is straight up).
pub unsafe fn arc(dc: HDC, cx: f32, cy: f32, radius: f32, start: f32, sweep: f32, width: f32, color: COLORREF) {
    let Some(s) = Surface::new(dc) else { return };
    let pen = s.pen(color, width);
    let d = 2.0 * radius;
    let _ = GdipDrawArc(s.g, pen, cx - radius, cy - radius, d, d, start, sweep);
    let _ = GdipDeletePen(pen);
}

/// A rounded rectangle path in float coordinates (`radius` per corner).
unsafe fn rounded_path_f(x: f32, y: f32, w: f32, h: f32, radius: f32) -> *mut GpPath {
    let mut path: *mut GpPath = std::ptr::null_mut();
    let _ = GdipCreatePath(FillModeAlternate, &mut path);
    let d = (2.0 * radius).min(w).min(h).max(0.0);
    if d < 0.5 {
        let _ = GdipAddPathRectangle(path, x, y, w, h);
        return path;
    }
    let _ = GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    let _ = GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
    let _ = GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
    let _ = GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
    let _ = GdipClosePathFigure(path);
    path
}

/// A filled rounded rectangle at sub-pixel positions (small icons).
pub unsafe fn round_rect_f(dc: HDC, x: f32, y: f32, w: f32, h: f32, radius: f32, color: COLORREF) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(s) = Surface::new(dc) else { return };
    let path = rounded_path_f(x, y, w, h, radius);
    s.fill_path(path, color);
    let _ = GdipDeletePath(path);
}

/// A rounded rectangle's outline at sub-pixel positions, centred on the
/// given edges.
pub unsafe fn round_outline_f(dc: HDC, x: f32, y: f32, w: f32, h: f32, radius: f32, width: f32, color: COLORREF) {
    let Some(s) = Surface::new(dc) else { return };
    let path = rounded_path_f(x, y, w, h, radius);
    let pen = s.pen(color, width);
    let _ = GdipDrawPath(s.g, pen, path);
    let _ = GdipDeletePen(pen);
    let _ = GdipDeletePath(path);
}

/// Rounds an image's corners smoothly: paints `bg` outside the rounded
/// rectangle `r` (call right after drawing the image there).
pub unsafe fn round_corners(dc: HDC, r: RECT, diameter: i32, bg: COLORREF) {
    let Some(s) = Surface::new(dc) else { return };
    let path = rounded_path(r, diameter as f32);
    // The rectangle plus the rounded shape, alternate fill: just the corners.
    let _ = GdipAddPathRectangle(path, r.left as f32 - 1.0, r.top as f32 - 1.0, (r.right - r.left) as f32 + 2.0, (r.bottom - r.top) as f32 + 2.0);
    s.fill_path(path, bg);
    let _ = GdipDeletePath(path);
}

// --- Fonts -------------------------------------------------------------------

fn installed(face: &str) -> bool {
    unsafe {
        let dc = GetDC(None);
        let mut lf = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
        for (i, c) in face.encode_utf16().take(31).enumerate() {
            lf.lfFaceName[i] = c;
        }
        let mut found = false;
        unsafe extern "system" fn cb(_: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, l: windows::Win32::Foundation::LPARAM) -> i32 {
            *(l.0 as *mut bool) = true;
            0
        }
        EnumFontFamiliesExW(dc, &lf, Some(cb), windows::Win32::Foundation::LPARAM(&mut found as *mut bool as isize), 0);
        ReleaseDC(None, dc);
        found
    }
}

struct Faces {
    variable: bool,
    fluent: bool,
}

fn faces() -> &'static Faces {
    static F: OnceLock<Faces> = OnceLock::new();
    F.get_or_init(|| Faces { variable: installed("Segoe UI Variable Text"), fluent: installed("Segoe Fluent Icons") })
}

/// Swaps in Windows 11's faces: Segoe UI Variable (its Display cut for big
/// text, Text for the rest) for Segoe UI, and Segoe Fluent Icons for the
/// older Segoe MDL2 Assets. `height` is CreateFont's (negative) pixel height.
pub fn pick_face(face: PCWSTR, height: i32) -> PCWSTR {
    let name = unsafe { face.to_string().unwrap_or_default() };
    let f = faces();
    match name.as_str() {
        "Segoe UI" if f.variable => {
            if height.abs() >= 26 {
                w!("Segoe UI Variable Display")
            } else {
                w!("Segoe UI Variable Text")
            }
        }
        "Segoe MDL2 Assets" if f.fluent => w!("Segoe Fluent Icons"),
        _ => face,
    }
}
