// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Glint's own right-click menus, in its colours, in place of Windows'
//! light ones. `show` works like TrackPopupMenu with TPM_RETURNCMD: it runs
//! until an item is chosen or the menu is dismissed, then returns the
//! choice. The menu is topmost and always opens above the dock.

use std::cell::RefCell;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::glyphs;
use crate::search::{ACCENT, BG, DIM, LINE, TEXT};
use crate::util;

const HOT: COLORREF = COLORREF(56 | (52 << 8) | (46 << 16));

// Sizes at 100%.
const PAD: f32 = 6.0;
const ROW: f32 = 34.0;
const HEADER: f32 = 30.0;
const SEP: f32 = 9.0;
const MIN_W: f32 = 200.0;

#[derive(Clone, Debug)]
pub enum Item {
    /// A choice: its id (returned by `show`), label, a shortcut shown on the
    /// right, and a check mark.
    Action { id: u32, label: String, shortcut: Option<String>, checked: bool },
    /// A title row that can't be chosen (an app's name).
    Header(String),
    Separator,
}

impl Item {
    pub fn action(id: u32, label: impl Into<String>) -> Item {
        Item::Action { id, label: label.into(), shortcut: None, checked: false }
    }
    fn height(&self) -> f32 {
        match self {
            Item::Action { .. } => ROW,
            Item::Header(_) => HEADER,
            Item::Separator => SEP,
        }
    }
    fn selectable(&self) -> bool {
        matches!(self, Item::Action { .. })
    }
}

struct Menu {
    hwnd: HWND,
    items: Vec<Item>,
    hover: Option<usize>,
    /// Some(choice) once it's over; the inner None is "dismissed".
    result: Option<Option<u32>>,
    scale: f32,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Menu) -> R) -> Option<R> {
    MENU.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.as_mut().map(f)))
}

fn register() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(proc_),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintMenu"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

/// Where a menu opens: `x` is its centre (or left edge), `bottom` its
/// bottom edge. The dock's top is passed in so it never covers the menu.
pub struct Place {
    pub x: i32,
    pub bottom: i32,
    pub centered: bool,
}

/// The top of the dock's space at the bottom of the main screen: menus open
/// above it.
pub fn above_dock(cursor: POINT) -> Place {
    let m = crate::layout::primary_monitor_rect();
    let reserve = crate::dock::reserve(&crate::cfg());
    let limit = m.bottom - reserve;
    Place { x: cursor.x, bottom: cursor.y.min(limit), centered: true }
}

/// Shows the menu and waits for a choice (None: dismissed).
pub fn show(items: Vec<Item>, place: Place) -> Option<u32> {
    if items.iter().all(|i| !i.selectable()) {
        return None;
    }
    // Another menu still open (shouldn't happen): close it first.
    if let Some(old) = with(|m| {
        m.result = Some(None);
        m.hwnd
    }) {
        unsafe {
            let _ = DestroyWindow(old);
        }
    }
    register();
    let hwnd = unsafe {
        let Ok(h) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("GlintMenu"),
            w!("Glint menu"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            GetModuleHandleW(None).ok().map(|m| m.into()),
            None,
        ) else {
            return None;
        };
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const u32).cast(), 4);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let border = LINE;
        let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, (&border as *const COLORREF).cast(), 4);
        h
    };
    let scale = (unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0).max(1.0);
    let (w, h) = measure(hwnd, &items, scale);
    MENU.with(|c| *c.borrow_mut() = Some(Menu { hwnd, items, hover: None, result: None, scale }));
    let m = crate::layout::primary_monitor_rect();
    let margin = (8.0 * scale) as i32;
    let left = if place.centered { place.x - w / 2 } else { place.x };
    let left = left.clamp(m.left + margin, m.right - w - margin);
    let top = (place.bottom - h).max(m.top + margin);
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), left, top, w, h, SWP_SHOWWINDOW);
        util::force_foreground(hwnd);
        let _ = SetCapture(hwnd);
        // Its own message loop, like TrackPopupMenu, until there's an answer.
        let mut msg = MSG::default();
        loop {
            if with(|m| m.result.is_some()).unwrap_or(true) {
                break;
            }
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                // WM_QUIT: hand it back to the main loop.
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
    }
    let result = MENU.with(|c| c.borrow_mut().take()).and_then(|m| m.result).flatten();
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    result
}

fn fonts(scale: f32) -> (HFONT, HFONT, HFONT) {
    let font = |px: f32, weight: i32| unsafe {
        let h = -((px * scale).round() as i32);
        CreateFontW(h, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, crate::gfx::pick_face(w!("Segoe UI"), h))
    };
    (font(12.5, 400), font(12.0, 600), crate::gfx::icon_font(-((14.0 * scale).round() as i32), crate::gfx::Weight::Bold))
}

fn measure(hwnd: HWND, items: &[Item], scale: f32) -> (i32, i32) {
    let px = |v: f32| (v * scale).round() as i32;
    let (body, head, icon) = fonts(scale);
    let mut widest = 0;
    unsafe {
        let dc = GetDC(Some(hwnd));
        for it in items {
            let (text, font) = match it {
                Item::Action { label, shortcut, .. } => {
                    (format!("{label}{}", shortcut.as_ref().map(|s| format!("      {s}")).unwrap_or_default()), body)
                }
                Item::Header(t) => (t.clone(), head),
                Item::Separator => continue,
            };
            SelectObject(dc, font.into());
            let w: Vec<u16> = text.encode_utf16().collect();
            let mut size = SIZE::default();
            if !w.is_empty() {
                let _ = GetTextExtentPoint32W(dc, &w, &mut size);
            }
            widest = widest.max(size.cx);
        }
        ReleaseDC(Some(hwnd), dc);
        for f in [body, head, icon] {
            let _ = DeleteObject(f.into());
        }
    }
    // Room for the check mark on the left and padding on the right.
    let w = (widest + px(36.0 + 18.0) + 2 * px(PAD)).max(px(MIN_W));
    let h = items.iter().map(|i| px(i.height())).sum::<i32>() + 2 * px(PAD);
    (w, h)
}

/// Each item's rectangle in the client area.
fn rows(m: &Menu, width: i32) -> Vec<RECT> {
    let px = |v: f32| (v * m.scale).round() as i32;
    let mut y = px(PAD);
    m.items
        .iter()
        .map(|it| {
            let r = RECT { left: px(PAD), top: y, right: width - px(PAD), bottom: y + px(it.height()) };
            y = r.bottom;
            r
        })
        .collect()
}

fn item_at(hwnd: HWND, x: i32, y: i32) -> Option<usize> {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    with(|m| {
        rows(m, rc.right)
            .iter()
            .position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
            .filter(|&i| m.items[i].selectable())
    })
    .flatten()
}

fn inside(hwnd: HWND, x: i32, y: i32) -> bool {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    x >= 0 && y >= 0 && x < rc.right && y < rc.bottom
}

fn finish(choice: Option<u32>) {
    with(|m| {
        if m.result.is_none() {
            m.result = Some(choice);
        }
    });
}

fn choose(i: usize) {
    let id = with(|m| match m.items.get(i) {
        Some(Item::Action { id, .. }) => Some(*id),
        _ => None,
    })
    .flatten();
    if id.is_some() {
        finish(id);
    }
}

/// Moves the keyboard highlight to the next choosable item.
fn step(down: bool) {
    with(|m| {
        let n = m.items.len();
        if n == 0 {
            return;
        }
        let mut i = m.hover.unwrap_or(if down { n - 1 } else { 0 });
        for _ in 0..n {
            i = if down { (i + 1) % n } else { (i + n - 1) % n };
            if m.items[i].selectable() {
                m.hover = Some(i);
                return;
            }
        }
    });
}

fn mouse(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let (x, y) = mouse(lp);
            let hit = item_at(hwnd, x, y);
            if with(|m| std::mem::replace(&mut m.hover, hit) != hit).unwrap_or(false) {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        // With the mouse captured, a press anywhere else closes the menu.
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let (x, y) = mouse(lp);
            if !inside(hwnd, x, y) {
                finish(None);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = mouse(lp);
            if let Some(i) = item_at(hwnd, x, y) {
                choose(i);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let k = wp.0 as u16;
            if k == VK_ESCAPE.0 {
                finish(None);
            } else if k == VK_DOWN.0 || k == VK_UP.0 {
                step(k == VK_DOWN.0);
                let _ = InvalidateRect(Some(hwnd), None, false);
            } else if k == VK_RETURN.0 {
                if let Some(i) = with(|m| m.hover).flatten() {
                    choose(i);
                }
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                finish(None);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if HWND(lp.0 as *mut _) != hwnd {
                finish(None);
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn text(dc: HDC, s: &str, mut r: RECT, font: HFONT, color: COLORREF, flags: DRAW_TEXT_FORMAT) {
    SelectObject(dc, font.into());
    SetTextColor(dc, color);
    let mut w: Vec<u16> = s.encode_utf16().collect();
    util::draw_text(dc, &mut w, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    MENU.with(|cell| {
        let Ok(m) = cell.try_borrow() else { return };
        let Some(m) = m.as_ref() else { return };
        let px = |v: f32| (v * m.scale).round() as i32;
        let (body, head, icon) = fonts(m.scale);
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, rc.right.max(1), rc.bottom.max(1));
        let old = SelectObject(mem, bmp.into());
        SetBkMode(mem, TRANSPARENT);
        let b = CreateSolidBrush(BG);
        FillRect(mem, &rc, b);
        let _ = DeleteObject(b.into());
        let shapes = crate::gfx::batch(mem);
        for (i, (it, r)) in m.items.iter().zip(rows(m, rc.right)).enumerate() {
            match it {
                Item::Action { label, shortcut, checked, .. } => {
                    let hot = m.hover == Some(i);
                    if hot {
                        crate::gfx::round_rect(mem, r, px(8.0), HOT);
                    }
                    if *checked {
                        text(mem, glyphs::CHECK, RECT { right: r.left + px(32.0), ..r }, icon, ACCENT, DT_CENTER);
                    }
                    let tr = RECT { left: r.left + px(32.0), right: r.right - px(12.0), ..r };
                    text(mem, label, tr, body, if hot { ACCENT } else { TEXT }, DT_LEFT);
                    if let Some(s) = shortcut {
                        text(mem, s, tr, body, DIM, DT_RIGHT);
                    }
                }
                Item::Header(t) => {
                    text(mem, t, RECT { left: r.left + px(12.0), ..r }, head, DIM, DT_LEFT);
                }
                Item::Separator => {
                    let y = (r.top + r.bottom) / 2;
                    let b = CreateSolidBrush(LINE);
                    FillRect(mem, &RECT { left: r.left + px(8.0), top: y, right: r.right - px(8.0), bottom: y + px(1.0).max(1) }, b);
                    let _ = DeleteObject(b.into());
                }
            }
        }
        drop(shapes);
        let _ = BitBlt(hdc, 0, 0, rc.right, rc.bottom, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        for f in [body, head, icon] {
            let _ = DeleteObject(f.into());
        }
    });
    let _ = EndPaint(hwnd, &ps);
}
