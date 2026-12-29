// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Window previews: hovering an open app in the dock shows a live picture
//! of each of its windows above it (Windows' own DWM thumbnails, drawn by
//! the compositor, so they cost Glint next to nothing). Click one to bring
//! it forward, × or middle-click to close it.

use std::cell::RefCell;

use windows::core::w;
use windows::core::BOOL;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::glyphs;
use crate::search::{BG, DIM, LINE, ROW_SEL, TEXT};

const T_SHOW: usize = 1;
const T_HIDE: usize = 2;
/// Hover this long before previews appear (moving between apps is instant).
const SHOW_DELAY: u32 = 320;
const HIDE_DELAY: u32 = 320;

// Sizes at 100% scale.
const CARD_W: f32 = 224.0;
const THUMB_H: f32 = 126.0;
const PAD: f32 = 10.0;
const TITLE_H: f32 = 24.0;
const GAP: f32 = 8.0;

#[derive(Clone, Copy, PartialEq)]
enum Hot {
    Card(usize),
    Close(usize),
}

struct Preview {
    hwnd: HWND,
    windows: Vec<HWND>,
    thumbs: Vec<Option<isize>>,
    /// Waiting for the hover delay: the windows and where to show them.
    pending: Option<(Vec<HWND>, i32, i32, f32)>,
    cx: i32,
    top: i32,
    scale: f32,
    /// Card size after shrinking to fit the screen.
    k: f32,
    hot: Option<Hot>,
    tracking: bool,
}

thread_local! {
    static P: RefCell<Option<Preview>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Preview) -> R) -> Option<R> {
    P.with(|p| p.try_borrow_mut().ok().and_then(|mut p| p.as_mut().map(f)))
}

fn ensure_window() -> Option<HWND> {
    if let Some(h) = with(|p| p.hwnd) {
        return Some(h);
    }
    unsafe {
        let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintPreview"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("GlintPreview"),
            w!("Glint previews"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?;
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const BOOL).cast(), 4);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&round as *const DWM_WINDOW_CORNER_PREFERENCE).cast(), 4);
        let border = LINE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&border as *const COLORREF).cast(), 4);
        P.with(|p| {
            *p.borrow_mut() = Some(Preview {
                hwnd,
                windows: Vec::new(),
                thumbs: Vec::new(),
                pending: None,
                cx: 0,
                top: 0,
                scale: 1.0,
                k: 1.0,
                hot: None,
                tracking: false,
            })
        });
        Some(hwnd)
    }
}

pub fn is_visible() -> bool {
    with(|p| unsafe { IsWindowVisible(p.hwnd).as_bool() }).unwrap_or(false)
}

/// The pointer is on an open app in the dock: preview `windows` above the
/// point (`cx`, `top`) in screen coordinates.
pub fn hover(windows: Vec<HWND>, cx: i32, top: i32, scale: f32) {
    if !crate::cfg().previews || windows.is_empty() {
        unhover();
        return;
    }
    let Some(hwnd) = ensure_window() else { return };
    unsafe {
        let _ = KillTimer(Some(hwnd), T_HIDE);
    }
    if is_visible() {
        // Already showing: switch straight to this app.
        let same = with(|p| p.windows == windows && p.cx == cx).unwrap_or(false);
        if !same {
            show(windows, cx, top, scale);
        }
        return;
    }
    with(|p| p.pending = Some((windows, cx, top, scale)));
    unsafe {
        SetTimer(Some(hwnd), T_SHOW, SHOW_DELAY, None);
    }
}

/// The pointer left the app (or the dock): previews go after a moment,
/// unless it moves onto them.
pub fn unhover() {
    let Some(hwnd) = with(|p| {
        p.pending = None;
        p.hwnd
    }) else {
        return;
    };
    unsafe {
        let _ = KillTimer(Some(hwnd), T_SHOW);
        if IsWindowVisible(hwnd).as_bool() {
            SetTimer(Some(hwnd), T_HIDE, HIDE_DELAY, None);
        }
    }
}

/// Hides the previews right away (a click, a drag, a menu).
pub fn hide() {
    let Some(hwnd) = with(|p| {
        p.pending = None;
        p.hot = None;
        p.hwnd
    }) else {
        return;
    };
    unsafe {
        let _ = KillTimer(Some(hwnd), T_SHOW);
        let _ = KillTimer(Some(hwnd), T_HIDE);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    release_thumbs();
}

fn release_thumbs() {
    let thumbs = with(|p| std::mem::take(&mut p.thumbs)).unwrap_or_default();
    for t in thumbs.into_iter().flatten() {
        unsafe {
            let _ = DwmUnregisterThumbnail(t);
        }
    }
}

/// Card `i`'s box, its picture's box and its × in the preview window.
fn card_rects(scale: f32, k: f32, i: usize) -> (RECT, RECT, RECT) {
    let px = |v: f32| (v * scale * k).round() as i32;
    let left = px(GAP) + i as i32 * (px(CARD_W) + px(GAP));
    let card = RECT { left, top: px(GAP), right: left + px(CARD_W), bottom: px(GAP) + px(PAD + TITLE_H + 6.0 + THUMB_H + PAD) };
    let thumb = RECT {
        left: card.left + px(PAD),
        top: card.top + px(PAD + TITLE_H + 6.0),
        right: card.right - px(PAD),
        bottom: card.bottom - px(PAD),
    };
    let c = px(TITLE_H);
    let close = RECT { left: card.right - px(PAD) - c + px(4.0), top: card.top + px(PAD) - px(2.0), right: card.right - px(PAD) + px(4.0), bottom: card.top + px(PAD) + c - px(2.0) };
    (card, thumb, close)
}

fn show(windows: Vec<HWND>, cx: i32, top: i32, scale: f32) {
    release_thumbs();
    let Some(hwnd) = with(|p| p.hwnd) else { return };
    let n = windows.len().max(1);
    // Shrink the cards if they wouldn't fit across the screen.
    let m = crate::layout::primary_monitor_rect();
    let room = (m.right - m.left) as f32 - 40.0;
    let full = (n as f32 * (CARD_W + GAP) + GAP) * scale;
    let k = (room / full).clamp(0.45, 1.0);
    let (last, _, _) = card_rects(scale, k, n - 1);
    let width = last.right + (GAP * scale * k).round() as i32;
    let height = last.bottom + (GAP * scale * k).round() as i32;
    let x = (cx - width / 2).clamp(m.left + 8, (m.right - 8 - width).max(m.left + 8));
    let y = top - height - (8.0 * scale) as i32;

    // A live picture for every window that isn't minimized.
    let mut thumbs = Vec::new();
    for (i, w) in windows.iter().enumerate() {
        let (_, area, _) = card_rects(scale, k, i);
        let t = unsafe {
            if IsIconic(*w).as_bool() {
                None
            } else {
                DwmRegisterThumbnail(hwnd, *w).ok()
            }
        };
        if let Some(t) = t {
            let size = unsafe { DwmQueryThumbnailSourceSize(t) }.unwrap_or_default();
            let (aw, ah) = ((area.right - area.left) as f32, (area.bottom - area.top) as f32);
            let fit = if size.cx > 0 && size.cy > 0 { (aw / size.cx as f32).min(ah / size.cy as f32) } else { 1.0 };
            let (tw, th) = ((size.cx as f32 * fit) as i32, (size.cy as f32 * fit) as i32);
            let dest = RECT {
                left: area.left + (area.right - area.left - tw) / 2,
                top: area.top + (area.bottom - area.top - th) / 2,
                right: area.left + (area.right - area.left - tw) / 2 + tw,
                bottom: area.top + (area.bottom - area.top - th) / 2 + th,
            };
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: dest,
                opacity: 255,
                fVisible: BOOL(1),
                fSourceClientAreaOnly: BOOL(0),
                ..Default::default()
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(t, &props);
            }
        }
        thumbs.push(t);
    }
    with(|p| {
        p.windows = windows;
        p.thumbs = thumbs;
        p.cx = cx;
        p.top = top;
        p.scale = scale;
        p.k = k;
        p.hot = None;
        p.pending = None;
    });
    crate::dock::hide_label_pub();
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn hit(x: i32, y: i32) -> Option<Hot> {
    with(|p| {
        let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        (0..p.windows.len()).find_map(|i| {
            let (card, _, close) = card_rects(p.scale, p.k, i);
            if inside(&close) {
                Some(Hot::Close(i))
            } else if inside(&card) {
                Some(Hot::Card(i))
            } else {
                None
            }
        })
    })
    .flatten()
}

/// Closes window `i` (asks it to, as its own × would) and drops its card.
fn close(i: usize) {
    let Some(w) = with(|p| p.windows.get(i).copied()).flatten() else { return };
    unsafe {
        let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    let rest = with(|p| {
        let mut rest = p.windows.clone();
        rest.remove(i);
        (rest, p.cx, p.top, p.scale)
    });
    match rest {
        Some((rest, cx, top, scale)) if !rest.is_empty() => show(rest, cx, top, scale),
        _ => hide(),
    }
    crate::dock::refresh_soon();
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pos = || ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => {
            let _ = KillTimer(Some(hwnd), wp.0);
            match wp.0 {
                T_SHOW => {
                    if let Some((windows, cx, top, scale)) = with(|p| p.pending.take()).flatten() {
                        show(windows, cx, top, scale);
                    }
                }
                T_HIDE => hide(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let _ = KillTimer(Some(hwnd), T_HIDE);
            let (x, y) = pos();
            let h = hit(x, y);
            let changed = with(|p| {
                if !p.tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    let _ = TrackMouseEvent(&mut t);
                    p.tracking = true;
                }
                let c = p.hot != h;
                p.hot = h;
                c
            })
            .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|p| {
                p.tracking = false;
                p.hot = None;
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
            unhover();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = pos();
            match hit(x, y) {
                Some(Hot::Close(i)) => close(i),
                Some(Hot::Card(i)) => {
                    if let Some(w) = with(|p| p.windows.get(i).copied()).flatten() {
                        hide();
                        crate::layout::bring_forward(w);
                    }
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            let (x, y) = pos();
            if let Some(Hot::Card(i) | Hot::Close(i)) = hit(x, y) {
                close(i);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// A window's small icon, without waiting on the app.
fn small_icon(w: HWND) -> HICON {
    unsafe {
        let h = GetClassLongPtrW(w, GCLP_HICONSM);
        let h = if h == 0 { GetClassLongPtrW(w, GCLP_HICON) } else { h };
        HICON(h as *mut _)
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, rc.right.max(1), rc.bottom.max(1));
    let old = SelectObject(mem, bmp.into());
    SetBkMode(mem, TRANSPARENT);
    let bg = CreateSolidBrush(BG);
    FillRect(mem, &rc, bg);
    let _ = DeleteObject(bg.into());
    let Some((windows, thumbs, scale, k, hot)) = with(|p| (p.windows.clone(), p.thumbs.clone(), p.scale, p.k, p.hot)) else {
        let _ = EndPaint(hwnd, &ps);
        return;
    };
    let px = |v: f32| (v * scale * k).round() as i32;
    let font = |h: f32, face: windows::core::PCWSTR| {
        CreateFontW(-px(h), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, crate::gfx::pick_face(face, -px(h)))
    };
    let title_f = font(12.5, w!("Segoe UI"));
    let glyph_f = crate::gfx::icon_font(-px(11.0), crate::gfx::Weight::Regular);
    let big_glyph = font(11.5, w!("Segoe UI"));
    let text = |s: &str, mut r: RECT, f: HFONT, color: COLORREF, flags: DRAW_TEXT_FORMAT| {
        SelectObject(mem, f.into());
        SetTextColor(mem, color);
        let mut w: Vec<u16> = s.encode_utf16().collect();
        crate::util::draw_text(mem, &mut w, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
    };
    for (i, w) in windows.iter().enumerate() {
        let (card, area, close) = card_rects(scale, k, i);
        let card_hot = matches!(hot, Some(Hot::Card(j) | Hot::Close(j)) if j == i);
        if card_hot {
            crate::gfx::round_rect(mem, card, px(14.0), ROW_SEL);
        }
        // Icon and title.
        let icon = small_icon(*w);
        let isz = px(16.0);
        let ty = card.top + px(PAD) + (px(TITLE_H) - isz) / 2 - px(2.0);
        if !icon.is_invalid() {
            let _ = DrawIconEx(mem, card.left + px(PAD), ty, icon, isz, isz, 0, None, DI_NORMAL);
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(*w, &mut buf) as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        let title_r = RECT {
            left: card.left + px(PAD) + isz + px(8.0),
            top: card.top + px(PAD) - px(2.0),
            right: if card_hot { close.left - px(4.0) } else { card.right - px(PAD) },
            bottom: card.top + px(PAD) + px(TITLE_H) - px(2.0),
        };
        text(&title, title_r, title_f, TEXT, DT_LEFT);
        if card_hot {
            let close_hot = hot == Some(Hot::Close(i));
            if close_hot {
                crate::gfx::round_rect(mem, close, px(8.0), COLORREF(232 | (17 << 8) | (35 << 16)));
            }
            text(glyphs::X, close, glyph_f, TEXT, DT_CENTER);
        }
        // Where the live picture goes; minimized windows get their icon.
        if thumbs.get(i).copied().flatten().is_none() {
            crate::gfx::round_rect(mem, area, px(8.0), COLORREF(34 | (32 << 8) | (36 << 16)));
            let big = {
                let h = GetClassLongPtrW(*w, GCLP_HICON);
                if h == 0 { icon } else { HICON(h as *mut _) }
            };
            let s = px(32.0);
            let (cx, cy) = ((area.left + area.right) / 2, (area.top + area.bottom) / 2);
            if !big.is_invalid() {
                let _ = DrawIconEx(mem, cx - s / 2, cy - s / 2 - px(8.0), big, s, s, 0, None, DI_NORMAL);
            }
            text("Minimized", RECT { left: area.left, top: cy + s / 2 - px(4.0), right: area.right, bottom: cy + s / 2 + px(16.0) }, big_glyph, DIM, DT_CENTER);
        }
    }
    for f in [title_f, glyph_f, big_glyph] {
        let _ = DeleteObject(f.into());
    }
    let _ = BitBlt(hdc, 0, 0, rc.right, rc.bottom, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}
