// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Glint's own right-click menus, in its colours, in place of Windows'
//! light ones. `show` works like TrackPopupMenu with TPM_RETURNCMD: it runs
//! until an item is chosen or the menu is dismissed, then returns the
//! choice. The menu is topmost and always opens above the dock.
//!
//! An item can open a submenu, and a submenu can hold more: they open after
//! a short hover, or with → / Enter; ← or Esc closes one level. Moving
//! diagonally toward an open submenu over other items doesn't close it
//! (there's a short grace before the hover switches). Submenus open beside
//! their item, flip to the other side at the screen's edge, and stay above
//! the dock.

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
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP};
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
    /// A row that opens more items beside it (which can open more again).
    Submenu { label: String, items: Vec<Item> },
}

impl Item {
    pub fn action(id: u32, label: impl Into<String>) -> Item {
        Item::Action { id, label: label.into(), shortcut: None, checked: false }
    }
    pub fn submenu(label: impl Into<String>, items: Vec<Item>) -> Item {
        Item::Submenu { label: label.into(), items }
    }
    fn height(&self) -> f32 {
        match self {
            Item::Action { .. } | Item::Submenu { .. } => ROW,
            Item::Header(_) => HEADER,
            Item::Separator => SEP,
        }
    }
    fn selectable(&self) -> bool {
        match self {
            Item::Action { .. } => true,
            Item::Submenu { items, .. } => items.iter().any(|i| i.selectable()),
            _ => false,
        }
    }
}

/// How long the pointer rests on a submenu row before it opens, and how
/// long a move off an open submenu's row waits before switching (time to
/// reach the submenu diagonally).
const OPEN_MS: u32 = 220;
const SWITCH_MS: u32 = 280;
const T_HOVER: usize = 1;

/// One open menu window: the root, or a submenu.
struct Level {
    hwnd: HWND,
    items: Vec<Item>,
    hover: Option<usize>,
    /// The item whose submenu is open (the next level).
    open: Option<usize>,
    /// Where it is on screen.
    rect: RECT,
}

struct Menu {
    levels: Vec<Level>,
    /// Some(choice) once it's over; the inner None is "dismissed".
    result: Option<Option<u32>>,
    scale: f32,
    /// What the hover timer will do: open (level, item)'s submenu, or close
    /// everything deeper than `level` (item None).
    pending: Option<(usize, Option<usize>)>,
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
        m.levels.iter().map(|l| l.hwnd).collect::<Vec<_>>()
    }) {
        for h in old {
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }
    register();
    let Some(root) = new_window(true) else { return None };
    let scale = (unsafe { GetDpiForWindow(root) } as f32 / 96.0).max(1.0);
    let (w, h) = measure(root, &items, scale);
    let m = crate::layout::primary_monitor_rect();
    let margin = (8.0 * scale) as i32;
    let left = if place.centered { place.x - w / 2 } else { place.x };
    let left = left.clamp(m.left + margin, m.right - w - margin);
    let top = (place.bottom - h).max(m.top + margin);
    let rect = RECT { left, top, right: left + w, bottom: top + h };
    MENU.with(|c| {
        *c.borrow_mut() = Some(Menu { levels: vec![Level { hwnd: root, items, hover: None, open: None, rect }], result: None, scale, pending: None })
    });
    unsafe {
        let _ = SetWindowPos(root, Some(HWND_TOPMOST), left, top, w, h, SWP_SHOWWINDOW);
        util::force_foreground(root);
        // The root holds the mouse: every level's clicks and moves come here.
        let _ = SetCapture(root);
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
        if GetCapture() == root {
            let _ = ReleaseCapture();
        }
    }
    let (result, windows) = MENU
        .with(|c| c.borrow_mut().take())
        .map(|m| (m.result.flatten(), m.levels.iter().map(|l| l.hwnd).collect::<Vec<_>>()))
        .unwrap_or((None, Vec::new()));
    for h in windows.into_iter().rev() {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
    result
}

/// A menu window: the root takes the keyboard; submenus never take focus.
fn new_window(root: bool) -> Option<HWND> {
    unsafe {
        let ex = if root { WS_EX_TOOLWINDOW | WS_EX_TOPMOST } else { WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE };
        let h = CreateWindowExW(
            ex,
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
        )
        .ok()?;
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const u32).cast(), 4);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let border = LINE;
        let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, (&border as *const COLORREF).cast(), 4);
        Some(h)
    }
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
                // Room for the arrow on the right.
                Item::Submenu { label, .. } => (format!("{label}      "), body),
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

/// Each item's rectangle in a level's client area.
fn rows(items: &[Item], scale: f32, width: i32) -> Vec<RECT> {
    let px = |v: f32| (v * scale).round() as i32;
    let mut y = px(PAD);
    items
        .iter()
        .map(|it| {
            let r = RECT { left: px(PAD), top: y, right: width - px(PAD), bottom: y + px(it.height()) };
            y = r.bottom;
            r
        })
        .collect()
}

/// The deepest level under a screen point, and the choosable item there.
fn at(pt: POINT) -> Option<(usize, Option<usize>)> {
    with(|m| {
        let inside = |r: &RECT| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
        let li = (0..m.levels.len()).rev().find(|&i| inside(&m.levels[i].rect))?;
        let l = &m.levels[li];
        let (x, y) = (pt.x - l.rect.left, pt.y - l.rect.top);
        let item = rows(&l.items, m.scale, l.rect.right - l.rect.left)
            .iter()
            .position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
            .filter(|&i| l.items[i].selectable());
        Some((li, item))
    })
    .flatten()
}

fn finish(choice: Option<u32>) {
    with(|m| {
        if m.result.is_none() {
            m.result = Some(choice);
        }
    });
}

fn repaint(levels: &[HWND]) {
    for h in levels {
        unsafe {
            let _ = InvalidateRect(Some(*h), None, false);
        }
    }
}

fn all_windows() -> Vec<HWND> {
    with(|m| m.levels.iter().map(|l| l.hwnd).collect()).unwrap_or_default()
}

/// Closes every level deeper than `level`.
fn close_below(level: usize) {
    let gone = with(|m| {
        let gone: Vec<HWND> = m.levels.drain(level + 1..).map(|l| l.hwnd).collect();
        if let Some(l) = m.levels.get_mut(level) {
            l.open = None;
        }
        gone
    })
    .unwrap_or_default();
    for h in gone {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
    repaint(&all_windows());
}

/// Opens item `item`'s submenu on `level` (closing anything deeper first).
fn open_sub(level: usize, item: usize, highlight_first: bool) {
    if with(|m| m.levels.get(level).and_then(|l| l.open)) == Some(Some(item)) {
        return;
    }
    close_below(level);
    let Some((items, parent, row, scale)) = with(|m| {
        let l = m.levels.get(level)?;
        let Some(Item::Submenu { items, .. }) = l.items.get(item) else { return None };
        let row = rows(&l.items, m.scale, l.rect.right - l.rect.left)[item];
        Some((items.clone(), l.rect, row, m.scale))
    })
    .flatten() else {
        return;
    };
    let Some(hwnd) = new_window(false) else { return };
    let (w, h) = measure(hwnd, &items, scale);
    let px = |v: f32| (v * scale).round() as i32;
    let mon = crate::layout::primary_monitor_rect();
    let margin = px(8.0);
    // Beside its row, overlapping the parent a little; flipped to the left
    // when there's no room on the right.
    let mut left = parent.right - px(4.0);
    if left + w > mon.right - margin {
        left = (parent.left + px(4.0) - w).max(mon.left + margin);
    }
    // Lined up with its row, but never under the dock or off the top.
    let limit = mon.bottom - crate::dock::reserve(&crate::cfg());
    let mut top = parent.top + row.top - px(PAD);
    if top + h > limit - margin {
        top = limit - margin - h;
    }
    top = top.max(mon.top + margin);
    let rect = RECT { left, top, right: left + w, bottom: top + h };
    let first = highlight_first.then(|| items.iter().position(|i| i.selectable())).flatten();
    with(|m| {
        if let Some(l) = m.levels.get_mut(level) {
            l.open = Some(item);
            l.hover = Some(item);
        }
        m.levels.push(Level { hwnd, items, hover: first, open: None, rect });
    });
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), left, top, w, h, SWP_SHOWWINDOW | SWP_NOACTIVATE);
    }
    repaint(&all_windows());
}

/// The pointer moved to `pt` (screen).
fn on_move(root: HWND, pt: POINT) {
    let Some((li, item)) = at(pt) else { return };
    // Reached a deeper level: the rows above lead to it, so they keep their
    // open submenus lit and nothing waits to close them.
    let cancelled = with(|m| {
        for l in m.levels.iter_mut().take(li) {
            if l.open.is_some() {
                l.hover = l.open;
            }
        }
        if m.pending.is_some_and(|(pl, _)| pl < li) {
            m.pending = None;
            return true;
        }
        false
    })
    .unwrap_or(false);
    if cancelled {
        unsafe {
            let _ = KillTimer(Some(root), T_HOVER);
        }
        repaint(&all_windows());
    }
    let (changed, open, depth) = with(|m| {
        let depth = m.levels.len();
        let l = &mut m.levels[li];
        let changed = l.hover != item && !(item.is_none() && l.open.is_some());
        if changed {
            l.hover = item.or(l.open);
        }
        (changed, l.open, depth)
    })
    .unwrap_or((false, None, 0));
    if !changed {
        // Back over the row whose submenu is open, or inside a deeper level:
        // nothing waits to switch any more.
        if with(|m| m.pending.is_some_and(|(pl, _)| pl < li || (pl == li && item == open))).unwrap_or(false) {
            with(|m| m.pending = None);
            unsafe {
                let _ = KillTimer(Some(root), T_HOVER);
            }
        }
        return;
    }
    repaint(&all_windows());
    let is_sub = |i: usize| with(|m| matches!(m.levels[li].items.get(i), Some(Item::Submenu { .. }))).unwrap_or(false);
    let next = match (item, open) {
        // Over the row whose submenu is open: keep it.
        (Some(i), Some(o)) if i == o => None,
        // A submenu row: open it after a moment (switching from another open
        // one waits a little longer, for a diagonal move toward it).
        (Some(i), Some(_)) if is_sub(i) => Some(((li, Some(i)), SWITCH_MS)),
        (Some(i), None) if is_sub(i) => Some(((li, Some(i)), OPEN_MS)),
        // Another row while a submenu is open: close it after the grace.
        (_, Some(_)) if depth > li + 1 => Some(((li, None), SWITCH_MS)),
        _ => None,
    };
    with(|m| m.pending = next.map(|(p, _)| p));
    unsafe {
        match next {
            Some((_, ms)) => {
                SetTimer(Some(root), T_HOVER, ms, None);
            }
            None => {
                let _ = KillTimer(Some(root), T_HOVER);
            }
        }
    }
}

/// The hover timer: do what's pending, if the pointer is still there.
fn on_hover_timer(root: HWND) {
    unsafe {
        let _ = KillTimer(Some(root), T_HOVER);
    }
    let Some((level, item)) = with(|m| m.pending.take()).flatten() else { return };
    let still = with(|m| m.levels.get(level).map(|l| l.hover)).flatten();
    match item {
        Some(i) if still == Some(Some(i)) || still.is_none() => open_sub(level, i, false),
        Some(_) => {}
        None => {
            // Still away from the open submenu's row: close it.
            let away = with(|m| m.levels.get(level).is_some_and(|l| l.hover != l.open)).unwrap_or(false);
            if away {
                close_below(level);
            }
        }
    }
}

/// A press released over (level, item).
fn activate(level: usize, item: usize) {
    let what = with(|m| m.levels.get(level).and_then(|l| l.items.get(item).cloned())).flatten();
    match what {
        Some(Item::Action { id, .. }) => finish(Some(id)),
        Some(Item::Submenu { .. }) => open_sub(level, item, false),
        _ => {}
    }
}

/// Moves the keyboard highlight in the deepest level.
fn step(down: bool) {
    with(|m| {
        let Some(l) = m.levels.last_mut() else { return };
        let n = l.items.len();
        if n == 0 {
            return;
        }
        let mut i = l.hover.unwrap_or(if down { n - 1 } else { 0 });
        for _ in 0..n {
            i = if down { (i + 1) % n } else { (i + n - 1) % n };
            if l.items[i].selectable() {
                l.hover = Some(i);
                return;
            }
        }
    });
    repaint(&all_windows());
}

fn mouse(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

/// A mouse message's point on screen (the root has capture, so its client
/// coordinates are relative to the root).
fn screen_point(hwnd: HWND, lp: LPARAM) -> POINT {
    let (x, y) = mouse(lp);
    let mut pt = POINT { x, y };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    pt
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            on_move(hwnd, screen_point(hwnd, lp));
            LRESULT(0)
        }
        // With the mouse captured, a press outside every level closes it.
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            if at(screen_point(hwnd, lp)).is_none() {
                finish(None);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            if let Some((li, Some(i))) = at(screen_point(hwnd, lp)) {
                activate(li, i);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_HOVER => {
            on_hover_timer(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let k = wp.0 as u16;
            let depth = with(|m| m.levels.len()).unwrap_or(1);
            if k == VK_ESCAPE.0 || (k == VK_LEFT.0 && depth > 1) {
                // Up one level, or out.
                if depth > 1 {
                    close_below(depth - 2);
                } else {
                    finish(None);
                }
            } else if k == VK_DOWN.0 || k == VK_UP.0 {
                step(k == VK_DOWN.0);
            } else if k == VK_RETURN.0 || k == VK_RIGHT.0 {
                let hover = with(|m| m.levels.last().and_then(|l| l.hover.map(|h| (m.levels.len() - 1, h, matches!(l.items[h], Item::Submenu { .. }))))).flatten();
                match hover {
                    Some((li, i, true)) => open_sub(li, i, true),
                    Some((li, i, false)) if k == VK_RETURN.0 => activate(li, i),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && with(|m| m.levels.first().map(|l| l.hwnd)) == Some(Some(hwnd)) {
                finish(None);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let root = with(|m| m.levels.first().map(|l| l.hwnd)).flatten();
            if root == Some(hwnd) && HWND(lp.0 as *mut _) != hwnd {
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
        let Some(l) = m.levels.iter().find(|l| l.hwnd == hwnd) else { return };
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
        for (i, (it, r)) in l.items.iter().zip(rows(&l.items, m.scale, rc.right)).enumerate() {
            match it {
                Item::Action { label, shortcut, checked, .. } => {
                    let hot = l.hover == Some(i);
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
                Item::Submenu { label, .. } => {
                    // Lit while hovered or while its submenu is open.
                    let hot = l.hover == Some(i) || l.open == Some(i);
                    if hot {
                        crate::gfx::round_rect(mem, r, px(8.0), HOT);
                    }
                    let tr = RECT { left: r.left + px(32.0), right: r.right - px(30.0), ..r };
                    text(mem, label, tr, body, if hot { ACCENT } else { TEXT }, DT_LEFT);
                    text(mem, glyphs::CARET_RIGHT, RECT { left: r.right - px(30.0), right: r.right - px(6.0), ..r }, icon, if hot { ACCENT } else { DIM }, DT_CENTER);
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
