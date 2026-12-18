// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! The "update ready" card: bottom-right, above the dock, in Glint's look.
//! It waits for an answer (Restart now / Next launch) and sends it to the
//! main window as `msg` with WPARAM 1 (restart now) or 0 (next launch).

use std::cell::RefCell;

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::glyphs;
use crate::search::{ACCENT, BG, DIM, LINE, ROW_SEL, TEXT};

#[derive(Clone, Copy, PartialEq)]
enum Hot {
    Now,
    Later,
}

struct Card {
    hwnd: HWND,
    owner: HWND,
    msg: u32,
    title: String,
    body: String,
    hot: Option<Hot>,
    scale: f32,
}

thread_local! {
    static CARD: RefCell<Option<Card>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Card) -> R) -> Option<R> {
    CARD.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.as_mut().map(f)))
}

pub fn is_visible() -> bool {
    with(|c| unsafe { IsWindowVisible(c.hwnd).as_bool() }).unwrap_or(false)
}

const W: f32 = 380.0;
const H: f32 = 164.0;

/// Shows the card; the answer goes to `owner` as `msg`.
pub fn show(owner: HWND, msg: u32, title: &str, body: &str) {
    unsafe {
        let hwnd = match with(|c| c.hwnd) {
            Some(h) => h,
            None => {
                let Ok(hinst) = windows::Win32::System::LibraryLoader::GetModuleHandleW(None) else { return };
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(proc_),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: w!("GlintPrompt"),
                    ..Default::default()
                };
                RegisterClassExW(&wc);
                let Ok(h) = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                    w!("GlintPrompt"),
                    w!("Glint update"),
                    WS_POPUP,
                    0,
                    0,
                    10,
                    10,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                ) else {
                    return;
                };
                let dark = BOOL(1);
                let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const BOOL).cast(), 4);
                let round = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, (&round as *const DWM_WINDOW_CORNER_PREFERENCE).cast(), 4);
                let border = LINE;
                let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, (&border as *const COLORREF).cast(), 4);
                CARD.with(|c| {
                    *c.borrow_mut() = Some(Card { hwnd: h, owner, msg, title: String::new(), body: String::new(), hot: None, scale: 1.0 })
                });
                h
            }
        };
        let scale = crate::layout::primary_scale();
        with(|c| {
            c.owner = owner;
            c.msg = msg;
            c.title = title.to_string();
            c.body = body.to_string();
            c.hot = None;
            c.scale = scale;
        });
        // Bottom-right of the main screen's work area (above the dock).
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&mut work as *mut RECT).cast()), Default::default());
        let (w, h) = ((W * scale) as i32, (H * scale) as i32);
        let gap = (14.0 * scale) as i32;
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), work.right - w - gap, work.bottom - h - gap, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

pub fn hide() {
    if let Some(h) = with(|c| c.hwnd) {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

fn buttons(scale: f32) -> (RECT, RECT) {
    let px = |v: f32| (v * scale).round() as i32;
    let (w, h) = (px(W), px(H));
    let pad = px(18.0);
    let now = RECT { left: w - pad - px(124.0), top: h - pad - px(36.0), right: w - pad, bottom: h - pad };
    let later = RECT { left: now.left - px(10.0) - px(118.0), top: now.top, right: now.left - px(10.0), bottom: now.bottom };
    (now, later)
}

fn hit(x: i32, y: i32) -> Option<Hot> {
    let scale = with(|c| c.scale).unwrap_or(1.0);
    let (now, later) = buttons(scale);
    let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    if inside(&now) {
        Some(Hot::Now)
    } else if inside(&later) {
        Some(Hot::Later)
    } else {
        None
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pos = || ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            let _ = SetCursor(LoadCursorW(None, IDC_ARROW).ok());
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let (x, y) = pos();
            let h = hit(x, y);
            if with(|c| std::mem::replace(&mut c.hot, h) != h).unwrap_or(false) {
                let _ = InvalidateRect(Some(hwnd), None, false);
                // Hover goes away when the pointer leaves.
                let mut t = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
                    dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut t);
            }
            LRESULT(0)
        }
        windows::Win32::UI::Controls::WM_MOUSELEAVE => {
            with(|c| c.hot = None);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = pos();
            if let Some(h) = hit(x, y) {
                let (owner, m) = with(|c| (c.owner, c.msg)).unwrap_or_default();
                hide();
                let _ = PostMessageW(Some(owner), m, WPARAM((h == Hot::Now) as usize), LPARAM(0));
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
    if let Some((title, body, hot, scale)) = with(|c| (c.title.clone(), c.body.clone(), c.hot, c.scale)) {
        let px = |v: f32| (v * scale).round() as i32;
        let font = |h: f32, weight: i32, face: PCWSTR| {
            CreateFontW(-px(h), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, crate::gfx::pick_face(face, -px(h)))
        };
        let (title_f, body_f, btn_f, glyph_f) = (font(15.0, 600, w!("Segoe UI")), font(13.0, 400, w!("Segoe UI")), font(13.0, 600, w!("Segoe UI")), crate::gfx::icon_font(-px(19.8), crate::gfx::Weight::Regular));
        let text = |s: &str, mut r: RECT, f: HFONT, color: COLORREF, flags: DRAW_TEXT_FORMAT| {
            SelectObject(mem, f.into());
            SetTextColor(mem, color);
            let mut w: Vec<u16> = s.encode_utf16().collect();
            crate::util::draw_text(mem, &mut w, &mut r, flags | DT_NOPREFIX);
        };
        let pad = px(18.0);
        // An accent "download done" mark, the title and the explanation.
        text(glyphs::DOWNLOAD_SIMPLE, RECT { left: pad, top: pad, right: pad + px(26.0), bottom: pad + px(24.0) }, glyph_f, ACCENT, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
        text(&title, RECT { left: pad + px(32.0), top: pad, right: rc.right - pad, bottom: pad + px(24.0) }, title_f, TEXT, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        text(&body, RECT { left: pad, top: pad + px(34.0), right: rc.right - pad, bottom: rc.bottom - pad - px(46.0) }, body_f, DIM, DT_LEFT | DT_WORDBREAK);
        let (now, later) = buttons(scale);
        crate::gfx::round_rect(mem, now, px(18.0), if hot == Some(Hot::Now) { COLORREF(255 | (190 << 8) | (90 << 16)) } else { ACCENT });
        text("Restart now", now, btn_f, BG, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
        crate::gfx::round_rect(mem, later, px(18.0), if hot == Some(Hot::Later) { COLORREF(56 | (52 << 8) | (46 << 16)) } else { ROW_SEL });
        text("Next launch", later, btn_f, TEXT, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
        for f in [title_f, body_f, btn_f, glyph_f] {
            let _ = DeleteObject(f.into());
        }
    }
    let _ = BitBlt(hdc, 0, 0, rc.right, rc.bottom, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}
