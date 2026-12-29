// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Glint's own Wi-Fi, sound, battery and calendar panels. They open above
//! the dock (over the tray or the clock), in Glint's colors, and close when
//! you click elsewhere.

use std::cell::RefCell;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::glyphs;
use crate::search::{ACCENT, BG, DIM, LINE, ROW_SEL, TEXT};
use crate::status::{self, Net};
use crate::{text, util, wifi};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Network,
    Sound,
    Battery,
    Calendar,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Mute,
    Slider,
    Network(usize),
    Disconnect,
    Footer,
    Prev,
    Next,
    Today,
    Back,
    Refresh,
}

/// The Wi-Fi worker finished (fresh network list).
const WM_FLY_WIFI: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 46;
const TIMER_TICK: usize = 1;
const TIMER_RESCAN: usize = 2;

// Sizes at 100%.
const W: f32 = 320.0;
const PAD: f32 = 16.0;
const NET_ROW: f32 = 40.0;
const MAX_NETS: usize = 6;
const CELL_H: f32 = 34.0;

const HOT: COLORREF = COLORREF(56 | (52 << 8) | (46 << 16));
const PANEL_BG: COLORREF = COLORREF(19 | (18 << 8) | (21 << 16));

struct Fonts {
    title: HFONT,
    body: HFONT,
    small: HFONT,
    big: HFONT,
    icon: HFONT,
}

struct Fly {
    hwnd: HWND,
    kind: Kind,
    anchor: (i32, i32),
    hover: Option<Hit>,
    tracking: bool,
    dragging: bool,
    month: (i32, u32),
    networks: Vec<wifi::Network>,
    current: Option<(String, u32)>,
    has_wifi: bool,
    device: Option<String>,
    message: Option<String>,
    ticks: u32,
    fonts: Option<(f32, Fonts)>,
    /// Opened from quick settings: anchored by its right edge, and its back
    /// button returns there.
    from_quick: bool,
}

thread_local! {
    static FLY: RefCell<Option<Fly>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Fly) -> R) -> Option<R> {
    FLY.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.as_mut().map(f)))
}

pub fn create(hinst: HINSTANCE) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintFlyout"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("GlintFlyout"),
            w!("Glint"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const u32).cast(), 4);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let border = LINE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&border as *const COLORREF).cast(), 4);
        FLY.with(|c| {
            *c.borrow_mut() = Some(Fly {
                hwnd,
                kind: Kind::Sound,
                anchor: (0, 0),
                hover: None,
                tracking: false,
                dragging: false,
                month: {
                    let (y, m, _) = status::today();
                    (y, m)
                },
                networks: Vec::new(),
                current: None,
                has_wifi: false,
                device: None,
                message: None,
                ticks: 0,
                fonts: None,
                from_quick: false,
            })
        });
    }
}

pub fn visible() -> bool {
    with(|f| unsafe { IsWindowVisible(f.hwnd).as_bool() }).unwrap_or(false)
}

pub fn visible_kind() -> Option<Kind> {
    with(|f| unsafe { IsWindowVisible(f.hwnd).as_bool() }.then_some(f.kind)).flatten()
}

/// Opens the panel with its bottom-center at `anchor` (screen), or closes
/// it if that panel is already open.
pub fn toggle(kind: Kind, anchor: (i32, i32)) {
    if visible_kind() == Some(kind) {
        hide();
        return;
    }
    open(kind, anchor, false);
}

/// Opens a panel as a page of quick settings: its bottom-right corner at
/// `anchor` (where quick settings was), with a back button to it.
pub fn open_page(kind: Kind, anchor: (i32, i32)) {
    open(kind, anchor, true);
}

/// Whether the open panel is a page of quick settings.
pub fn is_quick_page() -> bool {
    visible() && with(|f| f.from_quick).unwrap_or(false)
}

fn open(kind: Kind, anchor: (i32, i32), from_quick: bool) {
    let Some(hwnd) = with(|f| {
        f.from_quick = from_quick;
        f.kind = kind;
        f.anchor = anchor;
        f.hover = None;
        f.message = None;
        if kind == Kind::Calendar {
            let (y, m, _) = status::today();
            f.month = (y, m);
        }
        f.hwnd
    }) else {
        return;
    };
    load(kind);
    if kind == Kind::Network {
        wifi::request(wifi::Job::Scan, (hwnd, WM_FLY_WIFI));
        unsafe {
            SetTimer(Some(hwnd), TIMER_RESCAN, 2500, None);
        }
    }
    unsafe {
        SetTimer(Some(hwnd), TIMER_TICK, 1000, None);
    }
    resize(hwnd);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        util::force_foreground(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    crate::dock::popups_changed();
}

pub fn hide() {
    let Some(hwnd) = with(|f| f.hwnd) else { return };
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_TICK);
        let _ = KillTimer(Some(hwnd), TIMER_RESCAN);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    crate::dock::popups_changed();
    util::trim_memory();
}

/// Reads what the panel shows.
fn load(kind: Kind) {
    match kind {
        Kind::Network => {
            // What the Wi-Fi worker last saw: reading never waits on Windows.
            let has_wifi = wifi::has_wifi_cached();
            let mut nets = if has_wifi { wifi::cached() } else { Vec::new() };
            let current = nets.iter().find(|n| n.connected).map(|n| (n.ssid.clone(), n.signal));
            nets.truncate(MAX_NETS);
            with(|f| {
                f.has_wifi = has_wifi;
                f.current = current;
                f.networks = nets;
            });
        }
        Kind::Sound => {
            let d = status::output_name();
            with(|f| f.device = d);
        }
        _ => {}
    }
}

fn scale_of(hwnd: HWND) -> f32 {
    (unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0).max(1.0)
}

/// Content height at 100% for the current panel.
fn height(f: &Fly) -> f32 {
    let footer = 12.0 + 32.0 + PAD;
    match f.kind {
        Kind::Sound => PAD + 24.0 + 20.0 + 14.0 + 40.0 + footer,
        Kind::Battery => PAD + 24.0 + 8.0 + 46.0 + 22.0 + 14.0 + 10.0 + footer,
        Kind::Network => {
            let rows = if f.has_wifi { f.networks.len().max(1) } else { 1 } as f32;
            PAD + 24.0 + 20.0 + 10.0 + rows * NET_ROW + footer
        }
        Kind::Calendar => PAD + 18.0 + 40.0 + 10.0 + 32.0 + 24.0 + 6.0 * CELL_H + footer,
    }
}

fn resize(hwnd: HWND) {
    let Some((anchor, h)) = with(|f| (f.anchor, height(f))) else { return };
    let s = scale_of(hwnd);
    let (w, h) = ((W * s).round() as i32, (h * s).round() as i32);
    let m = crate::layout::primary_monitor_rect();
    let margin = (8.0 * s) as i32;
    let right_aligned = with(|f| f.from_quick).unwrap_or(false);
    let x = if right_aligned { anchor.0 - w } else { anchor.0 - w / 2 };
    let x = x.clamp(m.left + margin, m.right - w - margin);
    let y = (anchor.1 - h).max(m.top + margin);
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
    }
}

// --- Layout ---------------------------------------------------------------

struct Geo {
    w: i32,
    h: i32,
    mute: RECT,
    track: RECT,
    nets: Vec<RECT>,
    disconnect: Option<RECT>,
    footer: RECT,
    prev: RECT,
    next: RECT,
    month_title: RECT,
    cells: Vec<RECT>,
    /// Back to the ^ popup (Wi-Fi, sound, battery panels).
    back: Option<RECT>,
    /// Look for networks again (Wi-Fi panel).
    refresh: Option<RECT>,
    /// Where the title starts (after the back button).
    title_left: i32,
}

fn geo(hwnd: HWND, f: &Fly) -> Geo {
    let s = scale_of(hwnd);
    let px = |v: f32| (v * s).round() as i32;
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let (w, h) = (rc.right, rc.bottom);
    let pad = px(PAD);
    let footer_top = h - pad - px(32.0);
    let mut g = Geo {
        w,
        h,
        mute: RECT::default(),
        track: RECT::default(),
        nets: Vec::new(),
        disconnect: None,
        footer: RECT { left: pad, top: footer_top, right: w - pad, bottom: footer_top + px(32.0) },
        prev: RECT::default(),
        next: RECT::default(),
        month_title: RECT::default(),
        cells: Vec::new(),
        back: None,
        refresh: None,
        title_left: pad,
    };
    if f.kind != Kind::Calendar {
        g.back = Some(RECT { left: pad - px(6.0), top: pad - px(4.0), right: pad + px(24.0), bottom: pad + px(26.0) });
        g.title_left = pad + px(30.0);
    }
    if f.kind == Kind::Network && f.has_wifi {
        g.refresh = Some(RECT { left: w - pad - px(28.0), top: pad - px(4.0), right: w - pad + px(2.0), bottom: pad + px(26.0) });
    }
    match f.kind {
        Kind::Sound => {
            let top = pad + px(24.0 + 20.0 + 14.0);
            g.mute = RECT { left: pad, top: top + px(4.0), right: pad + px(32.0), bottom: top + px(36.0) };
            g.track = RECT { left: pad + px(48.0), top: top + px(8.0), right: w - pad - px(52.0), bottom: top + px(32.0) };
        }
        Kind::Network => {
            let top = pad + px(24.0 + 20.0 + 10.0);
            for i in 0..f.networks.len() {
                let t = top + i as i32 * px(NET_ROW);
                g.nets.push(RECT { left: pad - px(6.0), top: t, right: w - pad + px(6.0), bottom: t + px(NET_ROW - 2.0) });
            }
            if f.current.is_some() {
                let half = (w - 2 * pad - px(8.0)) / 2;
                g.disconnect = Some(RECT { right: pad + half, ..g.footer });
                g.footer.left = pad + half + px(8.0);
            }
        }
        Kind::Calendar => {
            let nav_top = pad + px(18.0 + 40.0 + 10.0);
            g.next = RECT { left: w - pad - px(32.0), top: nav_top, right: w - pad, bottom: nav_top + px(32.0) };
            g.prev = RECT { left: g.next.left - px(36.0), top: nav_top, right: g.next.left - px(4.0), bottom: nav_top + px(32.0) };
            g.month_title = RECT { left: pad, top: nav_top, right: g.prev.left - px(8.0), bottom: nav_top + px(32.0) };
            let grid_top = nav_top + px(32.0 + 24.0);
            let cw = (w - 2 * pad) / 7;
            for i in 0..42 {
                let (r, c) = ((i / 7) as i32, (i % 7) as i32);
                let left = pad + c * cw;
                let top = grid_top + r * px(CELL_H);
                g.cells.push(RECT { left, top, right: left + cw, bottom: top + px(CELL_H) });
            }
        }
        Kind::Battery => {}
    }
    g
}

/// The calendar's days: (day, in this month) for each of the 42 cells.
fn month_cells(year: i32, month: u32) -> Vec<(u32, bool)> {
    let first = status::first_weekday();
    let lead = (text::weekday(year, month, 1) + 7 - first) % 7;
    let (py, pm) = text::add_months(year, month, -1);
    let prev_days = text::days_in_month(py, pm);
    let days = text::days_in_month(year, month);
    (0..42u32)
        .map(|i| {
            if i < lead {
                (prev_days - lead + i + 1, false)
            } else if i - lead < days {
                (i - lead + 1, true)
            } else {
                (i - lead - days + 1, false)
            }
        })
        .collect()
}

fn hit_test(hwnd: HWND, x: i32, y: i32) -> Option<Hit> {
    with(|f| {
        let g = geo(hwnd, f);
        let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if inside(&g.footer) {
            return Some(Hit::Footer);
        }
        if g.back.as_ref().is_some_and(inside) {
            return Some(Hit::Back);
        }
        if g.refresh.as_ref().is_some_and(inside) {
            return Some(Hit::Refresh);
        }
        match f.kind {
            Kind::Sound => {
                let s = scale_of(hwnd);
                let mut t = g.track;
                t.left -= (8.0 * s) as i32;
                t.right += (8.0 * s) as i32;
                if inside(&g.mute) {
                    Some(Hit::Mute)
                } else if inside(&t) {
                    Some(Hit::Slider)
                } else {
                    None
                }
            }
            Kind::Network => {
                if g.disconnect.as_ref().is_some_and(inside) {
                    return Some(Hit::Disconnect);
                }
                g.nets.iter().position(inside).map(Hit::Network)
            }
            Kind::Calendar => {
                if inside(&g.prev) {
                    Some(Hit::Prev)
                } else if inside(&g.next) {
                    Some(Hit::Next)
                } else if inside(&g.month_title) {
                    Some(Hit::Today)
                } else {
                    None
                }
            }
            Kind::Battery => None,
        }
    })
    .flatten()
}

fn set_volume_at(hwnd: HWND, x: i32) {
    let Some(track) = with(|f| geo(hwnd, f).track) else { return };
    let t = ((x - track.left) as f32 / (track.right - track.left).max(1) as f32).clamp(0.0, 1.0);
    status::set_volume(t);
    crate::dock::status_changed();
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn click(hwnd: HWND, hit: Hit, x: i32) {
    let kind = with(|f| f.kind).unwrap_or(Kind::Sound);
    match hit {
        Hit::Footer => {
            let page = match kind {
                Kind::Sound => "ms-settings:sound",
                Kind::Network => "ms-settings:network",
                Kind::Battery => "ms-settings:batterysaver",
                Kind::Calendar => "ms-settings:dateandtime",
            };
            hide();
            util::shell_open(page);
        }
        Hit::Mute => {
            status::toggle_mute();
            crate::dock::status_changed();
        }
        Hit::Slider => {
            with(|f| f.dragging = true);
            unsafe {
                let _ = SetCapture(hwnd);
            }
            set_volume_at(hwnd, x);
        }
        Hit::Network(i) => {
            let Some(net) = with(|f| f.networks.get(i).cloned()).flatten() else { return };
            if net.connected {
                return;
            }
            match &net.profile {
                Some(p) => {
                    wifi::request(wifi::Job::Connect { ssid: net.ssid.clone(), profile: p.clone() }, (hwnd, WM_FLY_WIFI));
                    with(|f| f.message = Some(format!("Connecting to {}\u{2026}", net.ssid)));
                    unsafe {
                        SetTimer(Some(hwnd), TIMER_RESCAN, 3000, None);
                    }
                }
                // New networks need a password: Windows' own page asks.
                None => {
                    hide();
                    util::shell_open("ms-settings:network-wifi");
                }
            }
        }
        Hit::Disconnect => {
            let ssid = with(|f| f.current.as_ref().map(|c| c.0.clone())).flatten().unwrap_or_default();
            wifi::request(wifi::Job::Disconnect { ssid }, (hwnd, WM_FLY_WIFI));
            with(|f| f.message = Some("Disconnecting\u{2026}".into()));
            unsafe {
                SetTimer(Some(hwnd), TIMER_RESCAN, 1500, None);
            }
        }
        Hit::Prev | Hit::Next => {
            let d = if hit == Hit::Prev { -1 } else { 1 };
            with(|f| f.month = text::add_months(f.month.0, f.month.1, d));
        }
        Hit::Today => {
            let (y, m, _) = status::today();
            with(|f| f.month = (y, m));
        }
        Hit::Back => {
            // Back where it was opened from, in the same spot.
            let (anchor, from_quick) = with(|f| (f.anchor, f.from_quick)).unwrap_or_default();
            if from_quick {
                let _ = anchor;
                crate::quick::reopen();
            } else {
                crate::tray::toggle_popup(anchor, 1.0);
            }
            hide();
            return;
        }
        Hit::Refresh => {
            wifi::request(wifi::Job::Scan, (hwnd, WM_FLY_WIFI));
            with(|f| f.message = Some("Looking for networks\u{2026}".into()));
            unsafe {
                SetTimer(Some(hwnd), TIMER_RESCAN, 2500, None);
            }
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

// --- Window procedure --------------------------------------------------------

fn mouse(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                hide();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse(lp);
            if with(|f| f.dragging).unwrap_or(false) {
                set_volume_at(hwnd, x);
                return LRESULT(0);
            }
            let hit = hit_test(hwnd, x, y);
            let changed = with(|f| {
                if !f.tracking {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut t);
                    f.tracking = true;
                }
                let c = f.hover != hit;
                f.hover = hit;
                c
            })
            .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|f| {
                f.tracking = false;
                f.hover = None;
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse(lp);
            if let Some(hit) = hit_test(hwnd, x, y) {
                click(hwnd, hit, x);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if with(|f| std::mem::take(&mut f.dragging)).unwrap_or(false) {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let notches = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            match with(|f| f.kind) {
                Some(Kind::Sound) => {
                    status::change_volume(notches * 0.02);
                    crate::dock::status_changed();
                }
                Some(Kind::Calendar) => {
                    with(|f| f.month = text::add_months(f.month.0, f.month.1, if notches > 0.0 { -1 } else { 1 }));
                }
                _ => {}
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_FLY_WIFI => {
            // The Wi-Fi worker has a fresh list (and maybe a note).
            if with(|f| f.kind == Kind::Network).unwrap_or(false) {
                let before = with(|f| f.networks.len()).unwrap_or(0);
                load(Kind::Network);
                if let Some(n) = wifi::take_note() {
                    with(|f| f.message = Some(n));
                }
                if with(|f| f.networks.len()).unwrap_or(0) != before {
                    resize(hwnd);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wp.0 as u16 == windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE.0 {
                hide();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == TIMER_RESCAN {
                let _ = KillTimer(Some(hwnd), TIMER_RESCAN);
                wifi::request(wifi::Job::List, (hwnd, WM_FLY_WIFI));
                with(|f| f.message = None);
            } else if with(|f| f.kind == Kind::Network).unwrap_or(false) {
                // Keep the signal live: the current network every second,
                // the whole list every few.
                let ticks = with(|f| {
                    f.ticks = f.ticks.wrapping_add(1);
                    f.ticks
                })
                .unwrap_or(0);
                // The worker re-reads the list (signal included) every second.
                let _ = ticks;
                wifi::request(wifi::Job::List, (hwnd, WM_FLY_WIFI));
            }
            // The clock, volume and battery change on their own.
            let _ = InvalidateRect(Some(hwnd), None, false);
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

// --- Painting ----------------------------------------------------------------

fn make_fonts(s: f32) -> Fonts {
    let font = |px: f32, weight: i32, face: PCWSTR| unsafe {
        CreateFontW(
            -((px * s).round() as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            crate::gfx::pick_face(face, -((px * s).round() as i32)))
    };
    Fonts {
        title: font(15.0, 600, w!("Segoe UI")),
        body: font(13.0, 400, w!("Segoe UI")),
        small: font(12.0, 400, w!("Segoe UI")),
        big: font(34.0, 300, w!("Segoe UI")),
        icon: crate::gfx::icon_font(-((17.6 * s).round() as i32), crate::gfx::Weight::Regular),
    }
}

unsafe fn fill(dc: HDC, r: RECT, color: COLORREF) {
    let b = CreateSolidBrush(color);
    FillRect(dc, &r, b);
    let _ = DeleteObject(b.into());
}

unsafe fn round_fill(dc: HDC, r: RECT, radius: i32, color: COLORREF) {
    crate::gfx::round_rect(dc, r, radius, color);
}

unsafe fn text_at(dc: HDC, s: &str, mut r: RECT, font: HFONT, color: COLORREF, flags: DRAW_TEXT_FORMAT) {
    SelectObject(dc, font.into());
    SetTextColor(dc, color);
    let mut w: Vec<u16> = s.encode_utf16().collect();
    crate::util::draw_text(dc, &mut w, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

fn duration_text(secs: u32) -> String {
    let (h, m) = (secs / 3600, (secs % 3600) / 60);
    match (h, m) {
        (0, m) => format!("{m} min left"),
        (h, 0) => format!("{h} h left"),
        (h, m) => format!("{h} h {m} min left"),
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let s = scale_of(hwnd);
    let px = |v: f32| (v * s).round() as i32;
    let need = with(|f| f.fonts.as_ref().is_none_or(|(fs, _)| *fs != s)).unwrap_or(false);
    if need {
        let new = make_fonts(s);
        if let Some(Some((_, old))) = with(|f| f.fonts.replace((s, new))) {
            for h in [old.title, old.body, old.small, old.big, old.icon] {
                let _ = DeleteObject(h.into());
            }
        }
    }

    FLY.with(|cell| {
        let Ok(f) = cell.try_borrow() else { return };
        let Some(f) = f.as_ref() else { return };
        let Some((_, fonts)) = f.fonts.as_ref() else { return };
        let g = geo(hwnd, f);
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, g.w.max(1), g.h.max(1));
        let old = SelectObject(mem, bmp.into());
        SetBkMode(mem, TRANSPARENT);
        fill(mem, RECT { left: 0, top: 0, right: g.w, bottom: g.h }, BG);
        let pad = px(PAD);
        let title_r = RECT { left: g.title_left, top: pad, right: g.w - pad - px(32.0), bottom: pad + px(24.0) };
        let sub_r = RECT { left: pad, top: pad + px(24.0), right: g.w - pad, bottom: pad + px(44.0) };
        let icon_button = |r: Option<RECT>, glyph: &str, h: Hit| {
            if let Some(r) = r {
                let on = f.hover == Some(h);
                if on {
                    round_fill(mem, r, px(10.0), HOT);
                }
                text_at(mem, glyph, r, fonts.icon, if on { ACCENT } else { TEXT }, DT_CENTER);
            }
        };
        let hot = |h: Hit| f.hover == Some(h);
        let button = |r: RECT, label: &str, h: Hit| {
            round_fill(mem, r, px(16.0), if hot(h) { HOT } else { ROW_SEL });
            text_at(mem, label, r, fonts.body, TEXT, DT_CENTER);
        };

        icon_button(g.back, glyphs::ARROW_LEFT, Hit::Back);
        icon_button(g.refresh, glyphs::ARROW_CLOCKWISE, Hit::Refresh);
        match f.kind {
            Kind::Sound => {
                let st = status::read(false, None);
                text_at(mem, "Sound", title_r, fonts.title, TEXT, DT_LEFT);
                text_at(mem, f.device.as_deref().unwrap_or("No sound output"), sub_r, fonts.small, DIM, DT_LEFT);
                let muted = st.muted || st.volume == Some(0.0);
                round_fill(mem, g.mute, px(16.0), if hot(Hit::Mute) { HOT } else if muted { ROW_SEL } else { PANEL_BG });
                text_at(mem, if muted { glyphs::SPEAKER_SLASH } else { glyphs::SPEAKER_HIGH }, g.mute, fonts.icon, if muted { DIM } else { ACCENT }, DT_CENTER);
                let v = st.volume.unwrap_or(0.0);
                let ty = (g.track.top + g.track.bottom) / 2;
                round_fill(mem, RECT { left: g.track.left, top: ty - px(2.0), right: g.track.right, bottom: ty + px(2.0) }, px(4.0), LINE);
                let kx = g.track.left + ((g.track.right - g.track.left) as f32 * v) as i32;
                round_fill(mem, RECT { left: g.track.left, top: ty - px(2.0), right: kx, bottom: ty + px(2.0) }, px(4.0), if muted { DIM } else { ACCENT });
                let k = px(16.0);
                round_fill(mem, RECT { left: kx - k / 2, top: ty - k / 2, right: kx + k / 2, bottom: ty + k / 2 }, k, TEXT);
                text_at(
                    mem,
                    &format!("{}%", (v * 100.0).round() as i32),
                    RECT { left: g.track.right + px(8.0), top: g.track.top, right: g.w - pad, bottom: g.track.bottom },
                    fonts.body,
                    TEXT,
                    DT_RIGHT,
                );
                button(g.footer, "Sound settings", Hit::Footer);
            }
            Kind::Battery => {
                text_at(mem, "Battery", title_r, fonts.title, TEXT, DT_LEFT);
                match status::battery_info() {
                    Some(b) => {
                        let big_r = RECT { left: pad, top: pad + px(32.0), right: g.w - pad, bottom: pad + px(78.0) };
                        text_at(mem, &format!("{}%", b.percent), big_r, fonts.big, TEXT, DT_LEFT);
                        let line = if b.plugged {
                            if b.percent >= 100 { "Plugged in, fully charged".to_string() } else { "Plugged in, charging".to_string() }
                        } else {
                            match b.seconds_left {
                                Some(secs) => duration_text(secs),
                                None => "On battery".into(),
                            }
                        };
                        let line = if b.saver { format!("{line} \u{00B7} Energy saver on") } else { line };
                        let line_r = RECT { left: pad, top: big_r.bottom, right: g.w - pad, bottom: big_r.bottom + px(22.0) };
                        text_at(mem, &line, line_r, fonts.small, DIM, DT_LEFT);
                        let bar = RECT { left: pad, top: line_r.bottom + px(14.0), right: g.w - pad, bottom: line_r.bottom + px(24.0) };
                        round_fill(mem, bar, px(10.0), LINE);
                        let filled = bar.left + ((bar.right - bar.left) as f32 * b.percent as f32 / 100.0) as i32;
                        let color = if b.plugged {
                            ACCENT
                        } else if b.percent <= 15 {
                            COLORREF(80 | (90 << 8) | (230 << 16))
                        } else {
                            TEXT
                        };
                        round_fill(mem, RECT { right: filled.max(bar.left + px(10.0)), ..bar }, px(10.0), color);
                    }
                    None => text_at(mem, "No battery in this PC", sub_r, fonts.small, DIM, DT_LEFT),
                }
                button(g.footer, "Power & battery settings", Hit::Footer);
            }
            Kind::Network => {
                let wired = status::read(true, None).net == Net::Wired;
                text_at(mem, if f.has_wifi { "Wi-Fi" } else { "Network" }, title_r, fonts.title, TEXT, DT_LEFT);
                let status_line = match (&f.message, &f.current) {
                    (Some(m), _) => m.clone(),
                    (None, Some((ssid, _))) => format!("Connected to {ssid}"),
                    (None, None) if wired => "Connected by cable".into(),
                    (None, None) => "Not connected".into(),
                };
                text_at(mem, &status_line, sub_r, fonts.small, if f.message.is_some() { ACCENT } else { DIM }, DT_LEFT);
                if !f.has_wifi {
                    let r = RECT { left: pad, top: sub_r.bottom + px(10.0), right: g.w - pad, bottom: sub_r.bottom + px(10.0 + NET_ROW) };
                    text_at(mem, "No Wi-Fi on this PC", r, fonts.body, DIM, DT_LEFT);
                } else if f.networks.is_empty() {
                    let r = RECT { left: pad, top: sub_r.bottom + px(10.0), right: g.w - pad, bottom: sub_r.bottom + px(10.0 + NET_ROW) };
                    text_at(mem, "Looking for networks\u{2026}", r, fonts.body, DIM, DT_LEFT);
                }
                for (i, (n, r)) in f.networks.iter().zip(&g.nets).enumerate() {
                    if n.connected {
                        round_fill(mem, *r, px(10.0), ROW_SEL);
                    } else if hot(Hit::Network(i)) {
                        round_fill(mem, *r, px(10.0), HOT);
                    }
                    let level = crate::icons::wifi_level(n.signal);
                    let icon_r = RECT { left: r.left + px(6.0), right: r.left + px(34.0), ..*r };
                    text_at(mem, glyphs::WIFI_HIGH, icon_r, fonts.icon, LINE, DT_CENTER);
                    text_at(mem, crate::status::wifi_glyph(level), icon_r, fonts.icon, if n.connected { ACCENT } else { TEXT }, DT_CENTER);
                    let name_r = RECT { left: r.left + px(40.0), top: r.top, right: r.right - px(90.0), bottom: r.bottom };
                    text_at(mem, &n.ssid, name_r, fonts.body, TEXT, DT_LEFT);
                    let tag_r = RECT { left: r.right - px(90.0), top: r.top, right: r.right - px(10.0), bottom: r.bottom };
                    if n.connected {
                        text_at(mem, "Connected", tag_r, fonts.small, ACCENT, DT_RIGHT);
                    } else if n.secured {
                        text_at(mem, glyphs::LOCK, tag_r, fonts.icon, DIM, DT_RIGHT);
                    }
                }
                if let Some(d) = g.disconnect {
                    button(d, "Disconnect", Hit::Disconnect);
                }
                button(g.footer, "Network settings", Hit::Footer);
            }
            Kind::Calendar => {
                let date_r = RECT { left: pad, top: pad, right: g.w - pad, bottom: pad + px(18.0) };
                text_at(mem, &status::long_date(), date_r, fonts.small, DIM, DT_LEFT);
                let time_r = RECT { left: pad, top: date_r.bottom, right: g.w - pad, bottom: date_r.bottom + px(40.0) };
                text_at(mem, &status::time_with_seconds(), time_r, fonts.big, TEXT, DT_LEFT);
                fill(mem, RECT { left: pad, top: time_r.bottom + px(4.0), right: g.w - pad, bottom: time_r.bottom + px(5.0) }, LINE);
                let (y, m) = f.month;
                let (ty, tm, td) = status::today();
                text_at(mem, &status::month_title(y, m), g.month_title, fonts.title, if hot(Hit::Today) { ACCENT } else { TEXT }, DT_LEFT);
                for (r, h, glyph) in [(g.prev, Hit::Prev, glyphs::CARET_LEFT), (g.next, Hit::Next, glyphs::CARET_RIGHT)] {
                    if hot(h) {
                        round_fill(mem, r, px(10.0), HOT);
                    }
                    text_at(mem, glyph, r, fonts.icon, TEXT, DT_CENTER);
                }
                let names = status::weekday_names();
                let first = status::first_weekday() as usize;
                let head_top = g.month_title.bottom;
                for c in 0..7 {
                    let cell = g.cells[c];
                    let r = RECT { top: head_top, bottom: head_top + px(24.0), ..cell };
                    text_at(mem, names.get((first + c) % 7).map(String::as_str).unwrap_or(""), r, fonts.small, DIM, DT_CENTER);
                }
                for ((day, this_month), r) in month_cells(y, m).into_iter().zip(&g.cells) {
                    let is_today = this_month && y == ty && m == tm && day == td;
                    if is_today {
                        let d = px(28.0);
                        let cx = (r.left + r.right) / 2;
                        let cy = (r.top + r.bottom) / 2;
                        round_fill(mem, RECT { left: cx - d / 2, top: cy - d / 2, right: cx + d / 2, bottom: cy + d / 2 }, d, ACCENT);
                    }
                    let color = if is_today {
                        BG
                    } else if this_month {
                        TEXT
                    } else {
                        LINE
                    };
                    text_at(mem, &day.to_string(), *r, fonts.body, color, DT_CENTER);
                }
                button(g.footer, "Date & time settings", Hit::Footer);
            }
        }

        let _ = BitBlt(hdc, 0, 0, g.w, g.h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
    });
    let _ = EndPaint(hwnd, &ps);
}
