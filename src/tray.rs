// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! The notification area ("system tray") for other apps' icons.
//!
//! Apps add their tray icons by finding the window named Shell_TrayWnd and
//! sending it the icon. While Glint's dock is on, Glint opens its own
//! Shell_TrayWnd above Explorer's, so the icons come to Glint; every message
//! is also passed on to Explorer, so nothing is lost when Glint quits.
//! Clicks on an icon are sent back to its app the way the taskbar would.

use std::cell::RefCell;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::flyouts::{self, Kind};
use crate::search::{ACCENT, BG, DIM, LINE, ROW_SEL, TEXT};
use crate::status::Net;
use crate::{util, wifi};

/// One app's tray icon.
#[derive(Clone)]
pub struct TrayIcon {
    pub owner: HWND,
    pub id: u32,
    pub guid: Option<[u8; 16]>,
    pub callback: u32,
    pub icon: HICON,
    pub tip: String,
    pub version: u32,
    pub hidden: bool,
}

struct Tray {
    host: HWND,
    popup: HWND,
    icons: Vec<TrayIcon>,
    hover: Option<PopupHit>,
    /// The Wi-Fi network and its signal (0–100), kept fresh while open.
    ssid: Option<String>,
    signal: u32,
    tracking: bool,
    /// Where the popup's bottom-center hangs from.
    anchor: (i32, i32),
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Tray) -> R) -> Option<R> {
    TRAY.with(|t| t.try_borrow_mut().ok().and_then(|mut t| t.as_mut().map(f)))
}

// The layout Windows uses to pass a tray icon between processes
// (handles cut to 32 bits, the same on 32- and 64-bit Windows).
#[repr(C)]
#[derive(Clone, Copy)]
struct NotifyData32 {
    cb_size: u32,
    hwnd: u32,
    id: u32,
    flags: u32,
    callback: u32,
    icon: u32,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    version: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: [u8; 16],
    balloon_icon: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TrayData {
    magic: i32,
    message: u32,
    nid: NotifyData32,
}

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x1;
const NIF_ICON: u32 = 0x2;
const NIF_TIP: u32 = 0x4;
const NIF_STATE: u32 = 0x8;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 0x1;
const NIN_SELECT: u32 = WM_USER;

/// Popup sizes at 100%.
const CELL: f32 = 34.0;
const ICON: f32 = 18.0;
const PAD: f32 = 8.0;
const COLS: usize = 7;
/// The Wi-Fi, sound and battery tiles at the top.
const TILE_H: f32 = 60.0;
const TILE_GAP: f32 = 6.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum PopupHit {
    Tile(Kind),
    Icon(usize),
}

/// The system tiles shown: Wi-Fi (network), sound, and battery if any.
fn tiles() -> Vec<Kind> {
    let mut t = vec![Kind::Network, Kind::Sound];
    if crate::status::battery_info().is_some() {
        t.push(Kind::Battery);
    }
    t
}

pub fn create(hinst: HINSTANCE) {
    unsafe {
        let host_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(host_proc),
            hInstance: hinst,
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        };
        RegisterClassExW(&host_class);
        let popup_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popup_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintTray"),
            ..Default::default()
        };
        RegisterClassExW(&popup_class);
        let popup = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("GlintTray"),
            w!("Glint tray"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(popup, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const u32).cast(), 4);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(popup, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let border = LINE;
        let _ = DwmSetWindowAttribute(popup, DWMWA_BORDER_COLOR, (&border as *const COLORREF).cast(), 4);
        TRAY.with(|t| {
            *t.borrow_mut() = Some(Tray {
                host: HWND::default(),
                popup,
                icons: Vec::new(),
                hover: None,
                ssid: None,
                signal: 0,
                tracking: false,
                anchor: (0, 0),
            })
        });
    }
}

/// Starts or stops receiving apps' tray icons.
pub fn set_hosting(on: bool) {
    let Some(host) = with(|t| t.host) else { return };
    unsafe {
        if on && host.is_invalid() {
            let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
                .map(Into::into)
                .unwrap_or_default();
            // Explorer's own taskbar window, to pass everything on to.
            let Ok(h) = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("Shell_TrayWnd"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst),
                None,
            ) else {
                util::log("couldn't open Glint's tray");
                return;
            };
            with(|t| t.host = h);
            keep_on_top();
            // Ask every app to add its icons again, now to Glint.
            crate::announce_taskbar_created();
            util::log("tray: hosting app icons");
        } else if !on && !host.is_invalid() {
            let _ = DestroyWindow(host);
            let icons = with(|t| {
                t.host = HWND::default();
                std::mem::take(&mut t.icons)
            })
            .unwrap_or_default();
            for i in icons {
                let _ = DestroyIcon(i.icon);
            }
            hide_popup();
            // Explorer had every icon passed on to it already.
            util::log("tray: stopped hosting");
        }
    }
}

/// Keeps Glint's tray window first in line, so apps find it before
/// Explorer's.
pub fn keep_on_top() {
    if let Some(host) = with(|t| t.host) {
        if !host.is_invalid() {
            unsafe {
                let _ = SetWindowPos(host, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
}

/// Explorer's taskbar window (not Glint's).
fn explorer_tray() -> Option<HWND> {
    let ours = with(|t| t.host).unwrap_or_default();
    let mut after: Option<HWND> = None;
    unsafe {
        loop {
            let h = FindWindowExW(None, after, w!("Shell_TrayWnd"), None).ok()?;
            if h != ours {
                return Some(h);
            }
            after = Some(h);
        }
    }
}

/// The icons to show, in the order apps added them.
pub fn icons() -> Vec<TrayIcon> {
    with(|t| t.icons.iter().filter(|i| !i.hidden).cloned().collect()).unwrap_or_default()
}


unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA {
        // Anything can send this; take nothing on trust.
        if lp.0 == 0 {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let cds = &*(lp.0 as *const COPYDATASTRUCT);
        // Pass everything on to Explorer first, and answer what it answers.
        let mut result = 0usize;
        if let Some(explorer) = explorer_tray() {
            let _ = SendMessageTimeoutW(explorer, WM_COPYDATA, wp, lp, SMTO_ABORTIFHUNG, 2000, Some(&mut result));
        }
        if cds.dwData == 1 && !cds.lpData.is_null() && cds.cbData as usize >= std::mem::size_of::<i32>() * 2 + 24 {
            let mut data: TrayData = std::mem::zeroed();
            let n = (cds.cbData as usize).min(std::mem::size_of::<TrayData>());
            std::ptr::copy_nonoverlapping(cds.lpData as *const u8, (&mut data as *mut TrayData).cast::<u8>(), n);
            if data.magic == 0x34753423 {
                let ok = handle(data.message, &data.nid);
                if result == 0 && ok {
                    result = 1;
                }
                crate::dock::refresh_tray();
                repaint_popup(false);
            }
        }
        return LRESULT(result as isize);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Applies one add/modify/delete. Returns whether it made sense.
fn handle(message: u32, nid: &NotifyData32) -> bool {
    let owner = HWND(nid.hwnd as usize as *mut _);
    let guid = (nid.flags & NIF_GUID != 0).then_some(nid.guid);
    let same = |i: &TrayIcon| match (guid, i.guid) {
        (Some(a), Some(b)) => a == b,
        _ => i.owner == owner && i.id == nid.id,
    };
    let mut gone: Option<HICON> = None;
    let ok = with(|t| match message {
        NIM_ADD | NIM_MODIFY => {
            // Apps re-add their icons when Glint's tray opens; an add of an
            // icon already here just updates it.
            let pos = t.icons.iter().position(same);
            if message == NIM_MODIFY && pos.is_none() {
                return false;
            }
            let idx = match pos {
                Some(i) => i,
                None => {
                    t.icons.push(TrayIcon {
                        owner,
                        id: nid.id,
                        guid,
                        callback: 0,
                        icon: HICON::default(),
                        tip: String::new(),
                        version: 0,
                        hidden: false,
                    });
                    t.icons.len() - 1
                }
            };
            let icon = &mut t.icons[idx];
            if nid.flags & NIF_MESSAGE != 0 {
                icon.callback = nid.callback;
            }
            if nid.flags & NIF_ICON != 0 {
                let src = HICON(nid.icon as usize as *mut _);
                let copy = unsafe { CopyIcon(src).unwrap_or_default() };
                if !icon.icon.is_invalid() {
                    gone = Some(icon.icon);
                }
                icon.icon = copy;
            }
            if nid.flags & NIF_TIP != 0 {
                icon.tip = util::from_wide(&nid.tip);
            }
            if nid.flags & NIF_STATE != 0 && nid.state_mask & NIS_HIDDEN != 0 {
                icon.hidden = nid.state & NIS_HIDDEN != 0;
            }
            true
        }
        NIM_DELETE => match t.icons.iter().position(same) {
            Some(i) => {
                gone = Some(t.icons.remove(i).icon);
                true
            }
            None => false,
        },
        NIM_SETVERSION => match t.icons.iter_mut().find(|i| same(i)) {
            Some(i) => {
                i.version = nid.version;
                true
            }
            None => false,
        },
        _ => true,
    })
    .unwrap_or(false);
    if let Some(h) = gone {
        unsafe {
            let _ = DestroyIcon(h);
        }
    }
    ok
}

/// Tells an icon's app it was clicked, as the taskbar does.
pub fn click(icon: &TrayIcon, right: bool, at: POINT) {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(icon.owner, Some(&mut pid));
        // Let the app bring its menu or window to the front.
        let _ = AllowSetForegroundWindow(pid);
        let send = |mouse: u32| {
            let (wp, lp) = if icon.version >= 4 {
                (
                    WPARAM(((at.x as u16 as u32) | ((at.y as u16 as u32) << 16)) as usize),
                    LPARAM((mouse | (icon.id << 16)) as isize),
                )
            } else {
                (WPARAM(icon.id as usize), LPARAM(mouse as isize))
            };
            let _ = SendNotifyMessageW(icon.owner, icon.callback, wp, lp);
        };
        if right {
            send(WM_RBUTTONDOWN);
            send(WM_RBUTTONUP);
            if icon.version >= 4 {
                send(WM_CONTEXTMENU);
            }
        } else {
            send(WM_LBUTTONDOWN);
            send(WM_LBUTTONUP);
            if icon.version >= 4 {
                send(NIN_SELECT);
            }
        }
    }
}

// --- The popup with the icons (the dock's ^ button) ----------------------

/// Redraws the popup if it's open (an icon or a reading changed), with a
/// fresh look at the Wi-Fi when `status` says the readings moved.
pub fn repaint_popup(status: bool) {
    if !popup_visible() {
        return;
    }
    if status {
        refresh_wifi();
    }
    if let Some(p) = with(|t| t.popup) {
        unsafe {
            let _ = InvalidateRect(Some(p), None, false);
        }
    }
}

pub fn popup_visible() -> bool {
    with(|t| unsafe { IsWindowVisible(t.popup).as_bool() }).unwrap_or(false)
}

/// Opens the popup with its bottom-center at `anchor`, or closes it.
pub fn toggle_popup(anchor: (i32, i32), _dock_scale: f32) {
    if popup_visible() {
        hide_popup();
        return;
    }
    // Sized for the screen's scale (the dock's own size setting aside).
    let scale = crate::layout::primary_scale();
    refresh_wifi();
    let Some(popup) = with(|t| {
        t.anchor = anchor;
        t.hover = None;
        t.popup
    }) else {
        return;
    };
    let n = icons().len();
    let rows = n.div_ceil(COLS);
    let w = ((2.0 * PAD + COLS as f32 * CELL) * scale).round() as i32;
    let icons_h = if n > 0 { TILE_GAP + 1.0 + TILE_GAP + rows as f32 * CELL } else { 0.0 };
    let h = ((2.0 * PAD + TILE_H + icons_h) * scale).round() as i32;
    unsafe {
        let _ = SetWindowPos(popup, Some(HWND_TOPMOST), anchor.0 - w / 2, anchor.1 - h, w, h, SWP_SHOWWINDOW);
        util::force_foreground(popup);
        let _ = InvalidateRect(Some(popup), None, false);
    }
    crate::dock::popups_changed();
}

/// Reads the Wi-Fi network and signal again.
fn refresh_wifi() {
    let now = wifi::current();
    with(|t| {
        t.ssid = now.as_ref().map(|(s, _)| s.clone());
        t.signal = now.map(|(_, q)| q).unwrap_or(0);
    });
}

/// Where each tile and icon sits in the popup.
fn popup_rects(scale: f32, width: i32) -> (Vec<(Kind, RECT)>, Vec<RECT>) {
    let px = |v: f32| (v * scale).round() as i32;
    let pad = px(PAD);
    let kinds = tiles();
    let gap = px(TILE_GAP);
    let tile_w = (width - 2 * pad - gap * (kinds.len() as i32 - 1)) / kinds.len() as i32;
    let tiles = kinds
        .iter()
        .enumerate()
        .map(|(i, k)| {
            let left = pad + i as i32 * (tile_w + gap);
            (*k, RECT { left, top: pad, right: left + tile_w, bottom: pad + px(TILE_H) })
        })
        .collect();
    let top = pad + px(TILE_H) + gap + 1 + gap;
    let cell = px(CELL);
    let icons = (0..icons().len())
        .map(|i| {
            let left = pad + (i % COLS) as i32 * cell;
            let t = top + (i / COLS) as i32 * cell;
            RECT { left, top: t, right: left + cell, bottom: t + cell }
        })
        .collect();
    (tiles, icons)
}

fn popup_hit(hwnd: HWND, x: i32, y: i32) -> Option<PopupHit> {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let (tiles, icons) = popup_rects(popup_scale(hwnd), rc.right);
    let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    if let Some((k, _)) = tiles.iter().find(|(_, r)| inside(r)) {
        return Some(PopupHit::Tile(*k));
    }
    icons.iter().position(inside).map(PopupHit::Icon)
}

// --- Keeping the popup open while an app's tray menu is up ----------------

/// An app was right-clicked in the popup: its menu is coming (or up).
struct MenuWatch {
    pid: u32,
    started: std::time::Instant,
    /// The app's menu, once it showed, and where it was.
    seen: Option<RECT>,
}

thread_local! {
    static MENU: RefCell<Option<MenuWatch>> = const { RefCell::new(None) };
}

const TIMER_MENU: usize = 2;

/// The app's own menu window (a classic popup menu or a small popup window
/// it made itself) on screen, if any.
fn app_menu(pid: u32) -> Option<RECT> {
    unsafe {
        // Classic menus (TrackPopupMenu): class #32768.
        let mut prev: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, prev, w!("#32768"), None) {
            prev = Some(h);
            let mut owner = 0u32;
            GetWindowThreadProcessId(h, Some(&mut owner));
            if owner == pid && IsWindowVisible(h).as_bool() {
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                return Some(r);
            }
        }
        // Menus apps draw themselves (Electron, WPF, Steam…): a captionless
        // popup window of that app in front.
        let fg = GetForegroundWindow();
        let mut owner = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut owner));
        if owner == pid && IsWindowVisible(fg).as_bool() {
            let style = GetWindowLongW(fg, GWL_STYLE) as u32;
            if style & WS_POPUP.0 != 0 && style & WS_CAPTION.0 != WS_CAPTION.0 {
                let mut r = RECT::default();
                let _ = GetWindowRect(fg, &mut r);
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                if w > 0 && h > 0 && w < 900 && h < 1200 {
                    return Some(r);
                }
            }
        }
        None
    }
}

/// Polls the app's menu: keeps the popup up while it's open, and decides
/// what happens when it closes.
fn menu_tick(popup: HWND) {
    let Some((pid, started, seen)) = MENU.with(|m| m.borrow().as_ref().map(|w| (w.pid, w.started, w.seen))) else {
        unsafe {
            let _ = KillTimer(Some(popup), TIMER_MENU);
        }
        return;
    };
    if let Some(r) = app_menu(pid) {
        MENU.with(|m| {
            if let Some(w) = m.borrow_mut().as_mut() {
                w.seen = Some(r);
            }
        });
        return;
    }
    match seen {
        // No menu yet: give the app a moment, then assume it opened a
        // window instead and get out of its way.
        None => {
            if started.elapsed() > std::time::Duration::from_millis(1500) {
                end_menu_watch(popup);
                hide_popup();
            }
        }
        // The menu closed. Picked an item (the pointer is on where the menu
        // was): close too, like the taskbar. Clicked back in the popup or
        // pressed Esc over it: stay.
        Some(menu) => {
            end_menu_watch(popup);
            let mut at = POINT::default();
            let mut pr = RECT::default();
            unsafe {
                let _ = GetCursorPos(&mut at);
                let _ = GetWindowRect(popup, &mut pr);
            }
            let inside = |r: &RECT| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
            if inside(&pr) && !inside(&menu) {
                util::force_foreground(popup);
            } else {
                hide_popup();
            }
        }
    }
}

fn end_menu_watch(popup: HWND) {
    MENU.with(|m| *m.borrow_mut() = None);
    unsafe {
        let _ = KillTimer(Some(popup), TIMER_MENU);
    }
}

fn menu_watching() -> bool {
    MENU.with(|m| m.borrow().is_some())
}

pub fn hide_popup() {
    if let Some(p) = with(|t| t.popup) {
        end_menu_watch(p);
        unsafe {
            let _ = KillTimer(Some(p), 1);
            let _ = ShowWindow(p, SW_HIDE);
        }
        crate::util::trim_memory();
    }
    crate::dock::popups_changed();
}

fn popup_scale(hwnd: HWND) -> f32 {
    unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as f32 / 96.0 }.max(1.0)
}

const HOT_BG: COLORREF = COLORREF(56 | (52 << 8) | (46 << 16));

unsafe fn solid(dc: HDC, r: RECT, color: COLORREF) {
    let b = CreateSolidBrush(color);
    FillRect(dc, &r, b);
    let _ = DeleteObject(b.into());
}

unsafe fn rounded(dc: HDC, r: RECT, radius: i32, color: COLORREF) {
    crate::gfx::round_rect(dc, r, radius, color);
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pos = || ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
    match msg {
        WM_ACTIVATE => {
            // Losing focus to the app whose menu is opening doesn't count.
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && !menu_watching() {
                hide_popup();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = pos();
            let scale = popup_scale(hwnd);
            let list = icons();
            let hit = popup_hit(hwnd, x, y);
            let changed = with(|t| {
                if !t.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    t.tracking = true;
                }
                let changed = t.hover != hit;
                t.hover = hit;
                changed
            })
            .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
                let icon_index = match hit {
                    Some(PopupHit::Icon(i)) => Some(i),
                    _ => None,
                };
                match icon_index.and_then(|i| list.get(i).map(|icon| (i, icon))) {
                    Some((i, icon)) if !icon.tip.is_empty() => {
                        let mut wr = RECT::default();
                        let _ = GetWindowRect(hwnd, &mut wr);
                        let mut rc = RECT::default();
                        let _ = GetClientRect(hwnd, &mut rc);
                        let (_, rects) = popup_rects(scale, rc.right);
                        let r = rects.get(i).copied().unwrap_or_default();
                        crate::dock::show_label_text(&icon.tip.replace(['\r', '\n'], " "), wr.left + (r.left + r.right) / 2, wr.top);
                    }
                    _ => crate::dock::hide_label_pub(),
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|t| {
                t.tracking = false;
                t.hover = None;
            });
            crate::dock::hide_label_pub();
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = pos();
            let list = icons();
            match popup_hit(hwnd, x, y) {
                Some(PopupHit::Icon(i)) => {
                    if let Some(icon) = list.get(i) {
                        let mut at = POINT::default();
                        let _ = GetCursorPos(&mut at);
                        crate::dock::hide_label_pub();
                        if msg == WM_RBUTTONUP {
                            // Its menu opens over the popup; the popup stays.
                            let mut pid = 0u32;
                            GetWindowThreadProcessId(icon.owner, Some(&mut pid));
                            MENU.with(|m| *m.borrow_mut() = Some(MenuWatch { pid, started: std::time::Instant::now(), seen: None }));
                            SetTimer(Some(hwnd), TIMER_MENU, 60, None);
                            with(|t| t.hover = None);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        } else {
                            hide_popup();
                        }
                        click(icon, msg == WM_RBUTTONUP, at);
                    }
                }
                // Wi-Fi, sound, battery: Glint's own panel, in the same spot.
                Some(PopupHit::Tile(kind)) if msg == WM_LBUTTONUP => {
                    let anchor = with(|t| t.anchor).unwrap_or_default();
                    crate::dock::hide_label_pub();
                    flyouts::toggle(kind, anchor);
                    hide_popup();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_MENU => {
            menu_tick(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            // Left from before 0.5.10's change notices.
            let _ = KillTimer(Some(hwnd), wp.0);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            // Scroll on the sound tile changes the volume.
            let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            if popup_hit(hwnd, pt.x, pt.y) == Some(PopupHit::Tile(Kind::Sound)) {
                let notches = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
                crate::status::change_volume(notches * 0.02);
                crate::dock::status_changed();
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let mem = CreateCompatibleDC(Some(hdc));
            let bmp = CreateCompatibleBitmap(hdc, rc.right.max(1), rc.bottom.max(1));
            let old = SelectObject(mem, bmp.into());
            let bg = CreateSolidBrush(BG);
            FillRect(mem, &rc, bg);
            let _ = DeleteObject(bg.into());
            let scale = popup_scale(hwnd);
            let px = |v: f32| (v * scale).round() as i32;
            let size = (ICON * scale) as i32;
            let (hover, ssid, signal) = with(|t| (t.hover, t.ssid.clone(), t.signal)).unwrap_or((None, None, 0));
            let (tiles, rects) = popup_rects(scale, rc.right);
            let st = crate::dock::status_snapshot();
            let font = |h: f32, weight: i32, face: PCWSTR| {
                CreateFontW(-px(h), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, crate::gfx::pick_face(face, -px(h)))
            };
            let glyph_font = font(17.0, 400, w!("Segoe MDL2 Assets"));
            let label_font = font(12.0, 400, w!("Segoe UI"));
            SetBkMode(mem, TRANSPARENT);
            let draw = |s: &str, mut r: RECT, f: HFONT, color: COLORREF| {
                SelectObject(mem, f.into());
                SetTextColor(mem, color);
                let mut w: Vec<u16> = s.encode_utf16().collect();
                crate::util::draw_text(mem, &mut w, &mut r, DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
            };
            for (kind, r) in &tiles {
                let hot = hover == Some(PopupHit::Tile(*kind));
                rounded(mem, *r, px(10.0), if hot { HOT_BG } else { ROW_SEL });
                let glyph_r = RECT { top: r.top + px(8.0), bottom: r.top + px(34.0), ..*r };
                let label_r = RECT { top: r.top + px(34.0), bottom: r.bottom - px(6.0), left: r.left + px(4.0), right: r.right - px(4.0) };
                match kind {
                    Kind::Network => {
                        let label = match (st.net, &ssid) {
                            (Net::Wired, _) => {
                                draw("\u{E839}", glyph_r, glyph_font, ACCENT);
                                "Wired".to_string()
                            }
                            (_, Some(name)) => {
                                // The live signal, as Windows would show it.
                                let level = crate::icons::wifi_level(signal);
                                let cx = (glyph_r.left + glyph_r.right) / 2;
                                crate::icons::draw_wifi(mem, cx, glyph_r.bottom - px(5.0), scale, level, ACCENT, LINE);
                                name.clone()
                            }
                            _ => {
                                let cx = (glyph_r.left + glyph_r.right) / 2;
                                crate::icons::draw_wifi(mem, cx, glyph_r.bottom - px(5.0), scale, 0, ACCENT, DIM);
                                "Not connected".into()
                            }
                        };
                        draw(&label, label_r, label_font, TEXT);
                    }
                    Kind::Sound => {
                        let muted = st.muted || st.volume == Some(0.0);
                        draw(if muted { "\u{E74F}" } else { "\u{E767}" }, glyph_r, glyph_font, if muted { DIM } else { ACCENT });
                        let label = match st.volume {
                            Some(_) if muted => "Muted".to_string(),
                            Some(v) => format!("{}%", (v * 100.0).round() as i32),
                            None => "No output".into(),
                        };
                        draw(&label, label_r, label_font, TEXT);
                    }
                    Kind::Battery => {
                        if let Some((pct, plugged)) = st.battery {
                            // A small battery drawing.
                            let bw = px(20.0);
                            let bh = px(10.0);
                            let cx = (r.left + r.right) / 2;
                            let cy = (glyph_r.top + glyph_r.bottom) / 2;
                            let (bx, by) = (cx - bw / 2 - px(1.0), cy - bh / 2);
                            let color = if plugged { ACCENT } else { TEXT };
                            let line = px(1.0).max(1);
                            solid(mem, RECT { left: bx, top: by, right: bx + bw, bottom: by + bh }, color);
                            solid(mem, RECT { left: bx + line, top: by + line, right: bx + bw - line, bottom: by + bh - line }, ROW_SEL);
                            solid(mem, RECT { left: bx + bw, top: by + bh / 4, right: bx + bw + px(2.0), bottom: by + bh - bh / 4 }, color);
                            let inner = bw - 4 * line;
                            let filled = (inner as f32 * pct as f32 / 100.0).round() as i32;
                            solid(mem, RECT { left: bx + 2 * line, top: by + 2 * line, right: bx + 2 * line + filled, bottom: by + bh - 2 * line }, color);
                            draw(&format!("{pct}%"), label_r, label_font, if plugged { ACCENT } else { TEXT });
                        }
                    }
                    Kind::Calendar => {}
                }
            }
            let list = icons();
            if !list.is_empty() {
                let y = tiles.first().map(|(_, r)| r.bottom).unwrap_or(0) + px(TILE_GAP);
                solid(mem, RECT { left: px(PAD), top: y, right: rc.right - px(PAD), bottom: y + 1 }, LINE);
            }
            for (i, (icon, r)) in list.iter().zip(&rects).enumerate() {
                if hover == Some(PopupHit::Icon(i)) {
                    let inset = px(2.0);
                    rounded(mem, RECT { left: r.left + inset, top: r.top + inset, right: r.right - inset, bottom: r.bottom - inset }, px(8.0), ROW_SEL);
                }
                let off = (r.right - r.left - size) / 2;
                let _ = DrawIconEx(mem, r.left + off, r.top + off, icon.icon, size, size, 0, None, DI_NORMAL);
            }
            let _ = DeleteObject(glyph_font.into());
            let _ = DeleteObject(label_font.into());
            let _ = BitBlt(hdc, 0, 0, rc.right, rc.bottom, Some(mem), 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
