// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Quick settings: the panel that opens from the dock's Wi-Fi, sound and
//! battery pill. Modelled on Windows 11's: toggle tiles, brightness and
//! volume sliders, and a footer with the battery and a settings gear, in
//! Glint's colours. The Wi-Fi list and battery details open in place as
//! Glint's own panels (with a back button here); accessibility is a page
//! of this panel.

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
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::flyouts::{self, Kind};
use crate::glyphs;
use crate::radios::{self, Which};
use crate::search::{ACCENT, BG, DIM, LINE, ROW_SEL, TEXT};
use crate::status::{self, Net, Status};
use crate::{brightness, procs, util};

const WM_QUICK_RADIOS: u32 = WM_APP + 40;
const WM_QUICK_BRIGHTNESS: u32 = WM_APP + 41;
const WM_QUICK_BT: u32 = WM_APP + 42;
/// While the Wi-Fi page is open: re-read the networks.
const TIMER_WIFI: usize = 1;

// Sizes at 100%.
const W: f32 = 360.0;
const PAD: f32 = 16.0;
const GAP: f32 = 10.0;
const TILE_H: f32 = 50.0;
const LABEL_H: f32 = 26.0;
const ROW_GAP: f32 = 4.0;
const SLIDER_H: f32 = 44.0;
const FOOTER_H: f32 = 50.0;
const PAGE_ROW: f32 = 44.0;
const HEADER_H: f32 = 40.0;
/// Tiles per page (two rows of three); more get a page indicator.
const PER_PAGE: usize = 6;

const HOT: COLORREF = COLORREF(56 | (52 << 8) | (46 << 16));
const HOT_ON: COLORREF = COLORREF(255 | (190 << 8) | (92 << 16));
const ON_EDGE: COLORREF = COLORREF(200 | (138 << 8) | (44 << 16));
const PANEL_BG: COLORREF = COLORREF(19 | (18 << 8) | (21 << 16));

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tile {
    WiFi,
    Bluetooth,
    Airplane,
    Saver,
    Access,
    Captions,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Main,
    Access,
    WiFi,
    Bluetooth,
}

/// Most rows a list page shows.
const MAX_ROWS: usize = 6;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    /// A tile's toggle (the whole tile for single tiles).
    Tile(usize),
    /// A split tile's `>`, or a tile that opens a page.
    More(usize),
    Brightness,
    Mute,
    Volume,
    Mixer,
    Battery,
    Gear,
    Back,
    Row(usize),
    Dot(usize),
    /// A list page's on/off switch (Wi-Fi, Bluetooth).
    Switch,
    /// The connected network's Disconnect button.
    Disconnect,
    /// "More … settings" at the bottom of a list page.
    Link,
}

#[derive(Clone, Copy, PartialEq)]
enum Slider {
    Brightness,
    Volume,
}

struct Fonts {
    title: HFONT,
    body: HFONT,
    small: HFONT,
    icon: HFONT,
    caret: HFONT,
}

struct Quick {
    hwnd: HWND,
    /// Bottom-right corner on screen (the pill's right edge, above the dock).
    anchor: (i32, i32),
    page: Page,
    tile_page: usize,
    hover: Option<Hit>,
    tracking: bool,
    dragging: Option<Slider>,
    radios: radios::Radios,
    captions: bool,
    status: Status,
    fonts: Option<(f32, Fonts)>,
    networks: Vec<crate::wifi::Network>,
    /// A note on the Wi-Fi page ("Connecting to …").
    message: Option<String>,
}

thread_local! {
    static Q: RefCell<Option<Quick>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Quick) -> R) -> Option<R> {
    Q.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.as_mut().map(f)))
}

pub fn create(hinst: HINSTANCE) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintQuick"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("GlintQuick"),
            w!("Quick settings"),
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
        radios::notify_to(hwnd, WM_QUICK_RADIOS);
        Q.with(|c| {
            *c.borrow_mut() = Some(Quick {
                hwnd,
                anchor: (0, 0),
                page: Page::Main,
                tile_page: 0,
                hover: None,
                tracking: false,
                dragging: None,
                radios: radios::state(),
                captions: false,
                status: Status::empty(),
                fonts: None,
                networks: Vec::new(),
                message: None,
            })
        });
    }
}

pub fn visible() -> bool {
    with(|q| unsafe { IsWindowVisible(q.hwnd).as_bool() }).unwrap_or(false)
}

/// Opens the panel with its bottom-right corner at `anchor`, or closes it.
pub fn toggle(anchor: (i32, i32)) {
    if visible() {
        hide();
    } else {
        show(anchor);
    }
}

/// Opens it (on its main page), e.g. coming back from the Wi-Fi list.
pub fn show(anchor: (i32, i32)) {
    let Some(hwnd) = with(|q| {
        q.anchor = anchor;
        q.page = Page::Main;
        q.tile_page = 0;
        q.hover = None;
        q.radios = radios::state();
        q.status = crate::dock::status_snapshot();
        q.hwnd
    }) else {
        return;
    };
    // Quick to ask; the radios and brightness answer in the background.
    let captions = procs::running("LiveCaptions.exe").is_some();
    with(|q| q.captions = captions);
    radios::refresh();
    brightness::refresh(hwnd, WM_QUICK_BRIGHTNESS);
    resize(hwnd);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        util::force_foreground(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    crate::dock::popups_changed();
}

/// Nearby networks: the connected one first, then by signal.
fn sorted_networks() -> Vec<crate::wifi::Network> {
    let mut n = crate::wifi::networks();
    n.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)));
    n
}

pub fn hide() {
    let Some(hwnd) = with(|q| q.hwnd) else { return };
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = KillTimer(Some(hwnd), TIMER_WIFI);
    }
    crate::dock::popups_changed();
    util::trim_memory();
}

/// The dock's readings changed (volume, network, battery).
pub fn status_changed() {
    if !visible() {
        return;
    }
    let st = crate::dock::status_snapshot();
    if let Some(h) = with(|q| {
        q.status = st;
        q.hwnd
    }) {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

fn scale_of(hwnd: HWND) -> f32 {
    (unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0).max(1.0)
}

fn tiles(q: &Quick) -> Vec<Tile> {
    let r = &q.radios;
    let mut t = Vec::new();
    // Until the radios are read, assume the usual two.
    if r.wifi.is_some() || !r.known {
        t.push(Tile::WiFi);
    }
    if r.bluetooth.is_some() || !r.known {
        t.push(Tile::Bluetooth);
    }
    t.extend([Tile::Airplane, Tile::Saver, Tile::Access, Tile::Captions]);
    t
}

fn tile_on(q: &Quick, t: Tile) -> bool {
    match t {
        Tile::WiFi => q.radios.wifi.unwrap_or(q.status.net == Net::WiFi),
        Tile::Bluetooth => q.radios.bluetooth.unwrap_or(false),
        Tile::Airplane => q.radios.airplane,
        Tile::Saver => q.status.saver,
        Tile::Access => false,
        Tile::Captions => q.captions,
    }
}

fn split(t: Tile) -> bool {
    matches!(t, Tile::WiFi | Tile::Bluetooth)
}

fn tile_glyph(q: &Quick, t: Tile) -> &'static str {
    let on = tile_on(q, t);
    match t {
        Tile::WiFi if !on => glyphs::WIFI_SLASH,
        Tile::WiFi => glyphs::WIFI_HIGH,
        Tile::Bluetooth if !on => glyphs::BLUETOOTH_SLASH,
        Tile::Bluetooth => glyphs::BLUETOOTH,
        Tile::Airplane => glyphs::AIRPLANE,
        Tile::Saver => glyphs::LEAF,
        Tile::Access => glyphs::PERSON_ARMS_SPREAD,
        Tile::Captions => glyphs::SUBTITLES,
    }
}

fn tile_label(q: &Quick, t: Tile) -> String {
    match t {
        Tile::WiFi => match (&q.status.ssid, tile_on(q, t)) {
            (Some(name), true) => name.clone(),
            _ => "Wi-Fi".into(),
        },
        Tile::Bluetooth => "Bluetooth".into(),
        Tile::Airplane => "Airplane mode".into(),
        Tile::Saver => "Energy saver".into(),
        Tile::Access => "Accessibility".into(),
        Tile::Captions => "Live captions".into(),
    }
}

/// The accessibility page's rows: (glyph, label).
const ACCESS_ROWS: [(&str, &str); 4] = [
    (glyphs::MAGNIFYING_GLASS, "Magnifier"),
    (glyphs::SPEAKER_HIGH, "Narrator"),
    (glyphs::SUN_DIM, "Colour filters"),
    (glyphs::PUSH_PIN, "Sticky keys"),
];

/// How many rows a list page has.
fn page_rows(q: &Quick) -> usize {
    match q.page {
        Page::Main => 0,
        Page::Access => ACCESS_ROWS.len(),
        Page::WiFi => q.networks.len().min(MAX_ROWS),
        Page::Bluetooth => crate::bt::devices().map(|d| d.len()).unwrap_or(0).min(MAX_ROWS),
    }
}

/// Content height at 100%.
fn height(q: &Quick) -> f32 {
    match q.page {
        Page::Main => {
            let n = tiles(q).len();
            let rows = n.min(PER_PAGE).div_ceil(3) as f32;
            let dots = if n > PER_PAGE { 16.0 } else { 0.0 };
            let sliders = if brightness::maybe_supported() { 2.0 } else { 1.0 };
            PAD + rows * (TILE_H + LABEL_H) + (rows - 1.0) * ROW_GAP + dots + 8.0 + 8.0 + sliders * SLIDER_H + 8.0 + PAD + FOOTER_H
        }
        _ => {
            let rows = page_rows(q).max(1) as f32;
            let link = if q.page == Page::Access { 0.0 } else { PAGE_ROW };
            PAD + HEADER_H + 8.0 + rows * PAGE_ROW + link + PAD + FOOTER_H
        }
    }
}

fn resize(hwnd: HWND) {
    let Some((anchor, h)) = with(|q| (q.anchor, height(q))) else { return };
    let s = scale_of(hwnd);
    let (w, h) = ((W * s).round() as i32, (h * s).round() as i32);
    let m = crate::layout::primary_monitor_rect();
    let margin = (8.0 * s) as i32;
    let x = (anchor.0 - w).clamp(m.left + margin, m.right - w - margin);
    let y = (anchor.1 - h).max(m.top + margin);
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
    }
}

// --- Layout -----------------------------------------------------------------

#[derive(Default)]
struct Geo {
    w: i32,
    h: i32,
    /// Per visible tile: (index into `tiles`, the tile, its label area).
    tiles: Vec<(usize, RECT, RECT)>,
    dots: Vec<RECT>,
    block: RECT,
    bright_icon: Option<RECT>,
    bright_track: Option<RECT>,
    mute: RECT,
    vol_track: RECT,
    mixer: RECT,
    footer: RECT,
    battery: Option<RECT>,
    gear: RECT,
    back: RECT,
    rows: Vec<RECT>,
    switch: Option<RECT>,
    link: Option<RECT>,
    disconnect: Option<RECT>,
}

fn geo(hwnd: HWND, q: &Quick) -> Geo {
    let s = scale_of(hwnd);
    let px = |v: f32| (v * s).round() as i32;
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let (w, h) = (rc.right, rc.bottom);
    let pad = px(PAD);
    let mut g = Geo { w, h, ..Default::default() };
    g.footer = RECT { left: 0, top: h - px(FOOTER_H), right: w, bottom: h };
    let fy = (g.footer.top + g.footer.bottom) / 2;
    g.gear = RECT { left: w - pad - px(34.0), top: fy - px(17.0), right: w - pad, bottom: fy + px(17.0) };
    if q.status.battery.is_some() {
        g.battery = Some(RECT { left: pad - px(6.0), top: fy - px(17.0), right: pad + px(86.0), bottom: fy + px(17.0) });
    }
    match q.page {
        Page::Main => {
            let all = tiles(q);
            let cw = (w - 2 * pad - 2 * px(GAP)) / 3;
            let first = (q.tile_page * PER_PAGE).min(all.len().saturating_sub(1));
            let mut y = pad;
            for (slot, i) in (first..all.len().min(first + PER_PAGE)).enumerate() {
                let (row, col) = ((slot / 3) as i32, (slot % 3) as i32);
                let left = pad + col * (cw + px(GAP));
                let top = pad + row * (px(TILE_H + LABEL_H + ROW_GAP));
                let tile = RECT { left, top, right: left + cw, bottom: top + px(TILE_H) };
                let label = RECT { left: left - px(4.0), top: tile.bottom, right: tile.right + px(4.0), bottom: tile.bottom + px(LABEL_H) };
                g.tiles.push((i, tile, label));
                y = label.bottom;
            }
            if all.len() > PER_PAGE {
                let pages = all.len().div_ceil(PER_PAGE) as i32;
                let d = px(8.0);
                let total = pages * d + (pages - 1) * px(6.0);
                let mut x = (w - total) / 2;
                for _ in 0..pages {
                    g.dots.push(RECT { left: x, top: y + px(4.0), right: x + d, bottom: y + px(4.0) + d });
                    x += d + px(6.0);
                }
                y += px(16.0);
            }
            let block_top = y + px(8.0);
            let mut ry = block_top + px(8.0);
            let row = |ry: i32| {
                let icon = RECT { left: pad + px(6.0), top: ry + px(6.0), right: pad + px(38.0), bottom: ry + px(38.0) };
                let track = RECT { left: icon.right + px(10.0), top: ry, right: w - pad - px(52.0), bottom: ry + px(SLIDER_H) };
                (icon, track)
            };
            if brightness::maybe_supported() {
                let (icon, track) = row(ry);
                g.bright_icon = Some(icon);
                g.bright_track = Some(track);
                ry += px(SLIDER_H);
            }
            let (icon, track) = row(ry);
            g.mute = icon;
            g.vol_track = track;
            g.mixer = RECT { left: w - pad - px(42.0), top: ry + px(6.0), right: w - pad - px(10.0), bottom: ry + px(38.0) };
            g.block = RECT { left: pad, top: block_top, right: w - pad, bottom: ry + px(SLIDER_H) + px(8.0) };
        }
        _ => {
            g.back = RECT { left: pad - px(6.0), top: pad + px(4.0), right: pad + px(28.0), bottom: pad + px(36.0) };
            if matches!(q.page, Page::WiFi | Page::Bluetooth) {
                let cy = (g.back.top + g.back.bottom) / 2;
                g.switch = Some(RECT { left: w - pad - px(44.0), top: cy - px(11.0), right: w - pad, bottom: cy + px(11.0) });
            }
            let top = pad + px(HEADER_H + 8.0);
            let n = page_rows(q) as i32;
            for i in 0..n {
                let t = top + i * px(PAGE_ROW);
                g.rows.push(RECT { left: pad - px(6.0), top: t, right: w - pad + px(6.0), bottom: t + px(PAGE_ROW - 4.0) });
            }
            if q.page == Page::WiFi {
                if let Some(i) = q.networks.iter().take(MAX_ROWS).position(|n| n.connected) {
                    let r = g.rows[i];
                    let cy = (r.top + r.bottom) / 2;
                    g.disconnect = Some(RECT { left: r.right - px(96.0), top: cy - px(14.0), right: r.right - px(8.0), bottom: cy + px(14.0) });
                }
            }
            if q.page != Page::Access {
                let t = top + n.max(1) * px(PAGE_ROW);
                g.link = Some(RECT { left: pad - px(6.0), top: t, right: w - pad + px(6.0), bottom: t + px(PAGE_ROW - 4.0) });
            }
        }
    }
    g
}

fn hit_test(hwnd: HWND, x: i32, y: i32) -> Option<Hit> {
    with(|q| {
        let g = geo(hwnd, q);
        let s = scale_of(hwnd);
        let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if inside(&g.gear) {
            return Some(Hit::Gear);
        }
        if g.battery.as_ref().is_some_and(inside) {
            return Some(Hit::Battery);
        }
        match q.page {
            Page::Main => {
                let all = tiles(q);
                for (i, tile, label) in &g.tiles {
                    if inside(tile) || inside(label) {
                        let t = all[*i];
                        if t == Tile::Access {
                            return Some(Hit::More(*i));
                        }
                        if split(t) && x >= split_x(tile) {
                            return Some(Hit::More(*i));
                        }
                        return Some(Hit::Tile(*i));
                    }
                }
                if let Some(i) = g.dots.iter().position(inside) {
                    return Some(Hit::Dot(i));
                }
                let widen = |r: RECT| RECT { left: r.left - (8.0 * s) as i32, right: r.right + (8.0 * s) as i32, ..r };
                if g.bright_track.map(widen).as_ref().is_some_and(inside) {
                    return Some(Hit::Brightness);
                }
                if inside(&g.mute) {
                    return Some(Hit::Mute);
                }
                if inside(&widen(g.vol_track)) {
                    return Some(Hit::Volume);
                }
                if inside(&g.mixer) {
                    return Some(Hit::Mixer);
                }
                None
            }
            _ => {
                if inside(&g.back) {
                    return Some(Hit::Back);
                }
                if g.switch.as_ref().is_some_and(inside) {
                    return Some(Hit::Switch);
                }
                if g.disconnect.as_ref().is_some_and(inside) {
                    return Some(Hit::Disconnect);
                }
                if g.link.as_ref().is_some_and(inside) {
                    return Some(Hit::Link);
                }
                g.rows.iter().position(inside).map(Hit::Row)
            }
        }
    })
    .flatten()
}

/// Where a split tile's toggle ends and its `>` starts.
fn split_x(r: &RECT) -> i32 {
    r.right - (r.right - r.left) * 2 / 5
}

/// The bottom-right anchor for a sub-page, so it lands where this panel is.
fn page_anchor(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
    }
    (r.right, r.bottom)
}

fn set_slider_at(hwnd: HWND, which: Slider, x: i32) {
    let Some(track) = with(|q| {
        let g = geo(hwnd, q);
        match which {
            Slider::Brightness => g.bright_track,
            Slider::Volume => Some(g.vol_track),
        }
    })
    .flatten() else {
        return;
    };
    let t = ((x - track.left) as f32 / (track.right - track.left).max(1) as f32).clamp(0.0, 1.0);
    match which {
        Slider::Brightness => brightness::set((t * 100.0).round() as u8),
        Slider::Volume => {
            status::set_volume(t);
            crate::dock::status_changed();
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn system_app(exe: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(util::expand(&format!("%SystemRoot%\\System32\\{exe}")))
}

fn click(hwnd: HWND, hit: Hit, x: i32) {
    let Some((all, page)) = with(|q| (tiles(q), q.page)) else { return };
    let _ = page;
    match hit {
        Hit::Tile(i) => {
            let Some(&t) = all.get(i) else { return };
            let on = with(|q| tile_on(q, t)).unwrap_or(false);
            match t {
                Tile::WiFi => {
                    with(|q| q.radios.wifi = Some(!on));
                    radios::set(Which::WiFi, !on);
                }
                Tile::Bluetooth => {
                    with(|q| q.radios.bluetooth = Some(!on));
                    radios::set(Which::Bluetooth, !on);
                }
                Tile::Airplane => {
                    with(|q| q.radios.airplane = !on);
                    radios::set_airplane(!on);
                }
                // No public switch for energy saver: Windows' page has it.
                Tile::Saver => {
                    hide();
                    util::shell_open("ms-settings:batterysaver");
                    return;
                }
                Tile::Access => {}
                Tile::Captions => {
                    if on {
                        procs::end("LiveCaptions.exe");
                    } else {
                        util::run(&system_app("LiveCaptions.exe"), None);
                    }
                    with(|q| q.captions = !on);
                }
            }
        }
        Hit::More(i) => match all.get(i) {
            Some(Tile::WiFi) => {
                crate::wifi::scan();
                let nets = sorted_networks();
                with(|q| {
                    q.networks = nets;
                    q.message = None;
                    q.page = Page::WiFi;
                    q.hover = None;
                });
                unsafe {
                    SetTimer(Some(hwnd), TIMER_WIFI, 2500, None);
                }
                resize(hwnd);
            }
            Some(Tile::Bluetooth) => {
                crate::bt::refresh(hwnd, WM_QUICK_BT);
                with(|q| {
                    q.page = Page::Bluetooth;
                    q.hover = None;
                });
                resize(hwnd);
            }
            Some(Tile::Access) => {
                with(|q| {
                    q.page = Page::Access;
                    q.hover = None;
                });
                resize(hwnd);
            }
            _ => {}
        },
        Hit::Dot(i) => {
            with(|q| q.tile_page = i);
        }
        Hit::Brightness => {
            with(|q| q.dragging = Some(Slider::Brightness));
            unsafe {
                let _ = SetCapture(hwnd);
            }
            set_slider_at(hwnd, Slider::Brightness, x);
        }
        Hit::Volume => {
            with(|q| q.dragging = Some(Slider::Volume));
            unsafe {
                let _ = SetCapture(hwnd);
            }
            set_slider_at(hwnd, Slider::Volume, x);
        }
        Hit::Mute => {
            status::toggle_mute();
            crate::dock::status_changed();
        }
        Hit::Mixer => {
            hide();
            util::shell_open("ms-settings:apps-volume");
            return;
        }
        Hit::Battery => {
            let anchor = page_anchor(hwnd);
            flyouts::open_page(Kind::Battery, anchor);
            hide();
            return;
        }
        Hit::Gear => {
            hide();
            util::shell_open("ms-settings:");
            return;
        }
        Hit::Back => {
            with(|q| {
                q.page = Page::Main;
                q.hover = None;
            });
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_WIFI);
            }
            resize(hwnd);
        }
        Hit::Switch => {
            let page = with(|q| q.page).unwrap_or(Page::Main);
            let on = with(|q| tile_on(q, if page == Page::WiFi { Tile::WiFi } else { Tile::Bluetooth })).unwrap_or(false);
            if page == Page::WiFi {
                with(|q| q.radios.wifi = Some(!on));
                radios::set(Which::WiFi, !on);
            } else {
                with(|q| q.radios.bluetooth = Some(!on));
                radios::set(Which::Bluetooth, !on);
            }
        }
        Hit::Disconnect => {
            crate::wifi::disconnect();
            with(|q| q.message = Some("Disconnected".into()));
        }
        Hit::Link => {
            let page = with(|q| q.page).unwrap_or(Page::Main);
            hide();
            util::shell_open(if page == Page::WiFi { "ms-settings:network-wifi" } else { "ms-settings:bluetooth" });
            return;
        }
        Hit::Row(i) if with(|q| q.page) == Some(Page::WiFi) => {
            let Some(net) = with(|q| q.networks.get(i).cloned()).flatten() else { return };
            if net.connected {
                return;
            }
            match &net.profile {
                Some(p) => {
                    let msg = if crate::wifi::connect(p) {
                        format!("Connecting to {}\u{2026}", net.ssid)
                    } else {
                        format!("Couldn't connect to {}", net.ssid)
                    };
                    with(|q| q.message = Some(msg));
                }
                // A new network needs its password: Windows' page asks.
                None => {
                    hide();
                    util::shell_open("ms-settings:network-wifi");
                    return;
                }
            }
        }
        Hit::Row(_) if with(|q| q.page) == Some(Page::Bluetooth) => {
            hide();
            util::shell_open("ms-settings:bluetooth");
            return;
        }
        Hit::Row(i) => {
            hide();
            match i {
                0 => {
                    util::run(&system_app("magnify.exe"), None);
                }
                1 => {
                    util::run(&system_app("narrator.exe"), None);
                }
                2 => {
                    util::shell_open("ms-settings:easeofaccess-colorfilter");
                }
                _ => {
                    util::shell_open("ms-settings:easeofaccess-keyboard");
                }
            }
            return;
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

// --- Window procedure ---------------------------------------------------------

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
            if let Some(which) = with(|q| q.dragging).flatten() {
                set_slider_at(hwnd, which, x);
                return LRESULT(0);
            }
            let hit = hit_test(hwnd, x, y);
            let changed = with(|q| {
                if !q.tracking {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut t);
                    q.tracking = true;
                }
                let c = q.hover != hit;
                q.hover = hit;
                c
            })
            .unwrap_or(false);
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|q| {
                q.tracking = false;
                q.hover = None;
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
            if with(|q| q.dragging.take().is_some()).unwrap_or(false) {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let notches = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            let mut pt = windows::Win32::Foundation::POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut pt);
            let on_brightness = matches!(hit_test(hwnd, pt.x, pt.y), Some(Hit::Brightness));
            if on_brightness {
                if let Some(l) = brightness::level() {
                    brightness::set((l as f32 + notches * 5.0).clamp(0.0, 100.0) as u8);
                }
            } else {
                status::change_volume(notches * 0.02);
                crate::dock::status_changed();
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wp.0 as u16 == VK_ESCAPE.0 {
                if with(|q| q.page).unwrap_or(Page::Main) != Page::Main {
                    click(hwnd, Hit::Back, 0);
                } else {
                    hide();
                }
            }
            LRESULT(0)
        }
        WM_QUICK_RADIOS => {
            let r = radios::state();
            let before = with(|q| {
                let n = tiles(q).len();
                q.radios = r;
                n
            });
            if before != with(|q| tiles(q).len()) {
                resize(hwnd);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_QUICK_BT => {
            resize(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_TIMER => {
            if with(|q| q.page) == Some(Page::WiFi) && visible() {
                crate::wifi::scan();
                let nets = sorted_networks();
                let n = with(|q| {
                    let before = q.networks.len().min(MAX_ROWS);
                    q.networks = nets;
                    before
                });
                if n != with(|q| q.networks.len().min(MAX_ROWS)) {
                    resize(hwnd);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            } else {
                let _ = KillTimer(Some(hwnd), TIMER_WIFI);
            }
            LRESULT(0)
        }
        WM_QUICK_BRIGHTNESS => {
            // The slider may have appeared or gone.
            resize(hwnd);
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

// --- Painting -------------------------------------------------------------------

fn make_fonts(s: f32) -> Fonts {
    let font = |px: f32, weight: i32, face: PCWSTR| unsafe {
        let h = -((px * s).round() as i32);
        CreateFontW(
            h,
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
            crate::gfx::pick_face(face, h),
        )
    };
    Fonts {
        title: font(14.0, 600, w!("Segoe UI")),
        body: font(12.5, 400, w!("Segoe UI")),
        small: font(11.5, 400, w!("Segoe UI")),
        icon: crate::gfx::icon_font(-((18.0 * s).round() as i32), crate::gfx::Weight::Regular),
        caret: crate::gfx::icon_font(-((12.0 * s).round() as i32), crate::gfx::Weight::Regular),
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
    util::draw_text(dc, &mut w, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

/// An on/off switch, Windows 11 style.
unsafe fn switch(dc: HDC, r: RECT, on: bool, hot: bool, s: f32) {
    let px = |v: f32| (v * s).round() as i32;
    if on {
        round_fill(dc, r, r.bottom - r.top, if hot { HOT_ON } else { ACCENT });
    } else {
        round_fill(dc, r, r.bottom - r.top, if hot { HOT } else { ROW_SEL });
        crate::gfx::round_outline(dc, r, r.bottom - r.top, DIM, (1.0 * s).max(1.0));
    }
    let k = r.bottom - r.top - px(10.0);
    let cy = (r.top + r.bottom) / 2;
    let cx = if on { r.right - px(5.0) - k / 2 } else { r.left + px(5.0) + k / 2 };
    round_fill(dc, RECT { left: cx - k / 2, top: cy - k / 2, right: cx + k / 2, bottom: cy + k / 2 }, k, if on { BG } else { TEXT });
}

/// A slider: the track, the filled part and the knob.
unsafe fn slider(dc: HDC, track: RECT, value: f32, s: f32, on: COLORREF) {
    let px = |v: f32| (v * s).round() as i32;
    let ty = (track.top + track.bottom) / 2;
    round_fill(dc, RECT { left: track.left, top: ty - px(2.0), right: track.right, bottom: ty + px(2.0) }, px(4.0), LINE);
    let kx = track.left + ((track.right - track.left) as f32 * value.clamp(0.0, 1.0)) as i32;
    round_fill(dc, RECT { left: track.left, top: ty - px(2.0), right: kx, bottom: ty + px(2.0) }, px(4.0), on);
    let k = px(18.0);
    round_fill(dc, RECT { left: kx - k / 2, top: ty - k / 2, right: kx + k / 2, bottom: ty + k / 2 }, k, TEXT);
    let dot = px(8.0);
    round_fill(dc, RECT { left: kx - dot / 2, top: ty - dot / 2, right: kx + dot / 2, bottom: ty + dot / 2 }, dot, on);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let s = scale_of(hwnd);
    let px = |v: f32| (v * s).round() as i32;
    let need = with(|q| q.fonts.as_ref().is_none_or(|(fs, _)| *fs != s)).unwrap_or(false);
    if need {
        let new = make_fonts(s);
        if let Some(Some((_, old))) = with(|q| q.fonts.replace((s, new))) {
            for h in [old.title, old.body, old.small, old.icon, old.caret] {
                let _ = DeleteObject(h.into());
            }
        }
    }
    Q.with(|cell| {
        let Ok(q) = cell.try_borrow() else { return };
        let Some(q) = q.as_ref() else { return };
        let Some((_, f)) = q.fonts.as_ref() else { return };
        let g = geo(hwnd, q);
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, g.w.max(1), g.h.max(1));
        let old = SelectObject(mem, bmp.into());
        SetBkMode(mem, TRANSPARENT);
        fill(mem, RECT { left: 0, top: 0, right: g.w, bottom: g.h }, BG);
        let shapes = crate::gfx::batch(mem);
        let hot = |h: Hit| q.hover == Some(h);
        let pad = px(PAD);

        match q.page {
            Page::Main => {
                let all = tiles(q);
                for (i, r, label_r) in &g.tiles {
                    let t = all[*i];
                    let on = tile_on(q, t);
                    let (bg, fg) = if on { (ACCENT, BG) } else { (ROW_SEL, TEXT) };
                    round_fill(mem, *r, px(8.0), bg);
                    let hover_main = hot(Hit::Tile(*i));
                    let hover_more = hot(Hit::More(*i));
                    let hot_bg = if on { HOT_ON } else { HOT };
                    if split(t) {
                        let sx = split_x(r);
                        if hover_main {
                            round_fill(mem, RECT { right: sx, ..*r }, px(8.0), hot_bg);
                            fill(mem, RECT { left: sx - px(8.0), right: sx, ..*r }, hot_bg);
                        }
                        if hover_more {
                            round_fill(mem, RECT { left: sx, ..*r }, px(8.0), hot_bg);
                            fill(mem, RECT { left: sx, right: sx + px(8.0), ..*r }, hot_bg);
                        }
                        fill(mem, RECT { left: sx, top: r.top + px(10.0), right: sx + px(1.0).max(1), bottom: r.bottom - px(10.0) }, if on { ON_EDGE } else { LINE });
                        let left = RECT { right: sx, ..*r };
                        if t == Tile::WiFi && on && q.status.signal.is_some() {
                            // The live signal strength.
                            let level = crate::icons::wifi_level(q.status.signal.unwrap_or(0));
                            let (cx, cy) = ((left.left + left.right) as f32 / 2.0, (left.top + left.bottom) as f32 / 2.0);
                            crate::sysicons::wifi(mem, cx, cy, 20.0 * s, Some(level), fg, ON_EDGE);
                        } else {
                            text_at(mem, tile_glyph(q, t), left, f.icon, fg, DT_CENTER);
                        }
                        text_at(mem, glyphs::CARET_RIGHT, RECT { left: sx, ..*r }, f.caret, fg, DT_CENTER);
                    } else {
                        if hover_main || hover_more {
                            round_fill(mem, *r, px(8.0), hot_bg);
                        }
                        text_at(mem, tile_glyph(q, t), *r, f.icon, fg, DT_CENTER);
                        if t == Tile::Access {
                            let c = RECT { left: r.right - px(26.0), ..*r };
                            text_at(mem, glyphs::CARET_RIGHT, c, f.caret, fg, DT_CENTER);
                        }
                    }
                    text_at(mem, &tile_label(q, t), *label_r, f.small, TEXT, DT_CENTER);
                }
                for (i, d) in g.dots.iter().enumerate() {
                    round_fill(mem, *d, px(8.0), if i == q.tile_page { ACCENT } else { LINE });
                }

                // Brightness and volume.
                round_fill(mem, g.block, px(10.0), PANEL_BG);
                if let (Some(icon), Some(track)) = (g.bright_icon, g.bright_track) {
                    text_at(mem, glyphs::SUN, icon, f.icon, TEXT, DT_CENTER);
                    match brightness::level() {
                        Some(l) => slider(mem, track, l as f32 / 100.0, s, ACCENT),
                        None => text_at(mem, "Checking the screen\u{2026}", track, f.small, DIM, DT_LEFT),
                    }
                }
                let muted = q.status.muted || q.status.volume == Some(0.0);
                if hot(Hit::Mute) {
                    round_fill(mem, g.mute, px(8.0), HOT);
                }
                let (mx, my) = ((g.mute.left + g.mute.right) as f32 / 2.0, (g.mute.top + g.mute.bottom) as f32 / 2.0);
                crate::sysicons::speaker(mem, mx, my, 20.0 * s, q.status.volume, q.status.muted, if muted { DIM } else { TEXT }, LINE);
                match q.status.volume {
                    Some(v) => slider(mem, g.vol_track, v, s, if muted { DIM } else { ACCENT }),
                    None => text_at(mem, "No sound output", g.vol_track, f.small, DIM, DT_LEFT),
                }
                if hot(Hit::Mixer) {
                    round_fill(mem, g.mixer, px(8.0), HOT);
                }
                text_at(mem, glyphs::SLIDERS_HORIZONTAL, g.mixer, f.icon, TEXT, DT_CENTER);
            }
            _ => {
                if hot(Hit::Back) {
                    round_fill(mem, g.back, px(8.0), HOT);
                }
                text_at(mem, glyphs::ARROW_LEFT, g.back, f.icon, TEXT, DT_CENTER);
                let title = match q.page {
                    Page::WiFi => "Wi-Fi",
                    Page::Bluetooth => "Bluetooth",
                    _ => "Accessibility",
                };
                let title_r = RECT { left: g.back.right + px(8.0), top: g.back.top, right: g.w - pad - px(52.0), bottom: g.back.bottom };
                text_at(mem, title, title_r, f.title, TEXT, DT_LEFT);
                if let Some(sw) = g.switch {
                    let on = tile_on(q, if q.page == Page::WiFi { Tile::WiFi } else { Tile::Bluetooth });
                    switch(mem, sw, on, hot(Hit::Switch), s);
                }
                let two_lines = |r: RECT, top: &str, sub: &str, color: COLORREF| {
                    let mid = (r.top + r.bottom) / 2;
                    let tr = RECT { left: r.left + px(48.0), right: r.right - px(100.0), ..r };
                    text_at(mem, top, RECT { top: mid - px(17.0), bottom: mid + px(1.0), ..tr }, f.body, color, DT_LEFT);
                    text_at(mem, sub, RECT { top: mid, bottom: mid + px(16.0), ..tr }, f.small, DIM, DT_LEFT);
                };
                let icon_box = |r: &RECT| (r.left as f32 + 26.0 * s, (r.top + r.bottom) as f32 / 2.0);
                match q.page {
                    Page::WiFi => {
                        if g.rows.is_empty() {
                            let r = RECT { top: pad + px(HEADER_H + 8.0), bottom: pad + px(HEADER_H + 8.0 + PAGE_ROW), ..g.back };
                            let msg = if tile_on(q, Tile::WiFi) { "Looking for networks\u{2026}" } else { "Wi-Fi is off" };
                            text_at(mem, msg, RECT { left: pad, right: g.w - pad, ..r }, f.body, DIM, DT_LEFT);
                        }
                        for (i, (r, n)) in g.rows.iter().zip(&q.networks).enumerate() {
                            if hot(Hit::Row(i)) && !n.connected {
                                round_fill(mem, *r, px(8.0), HOT);
                            }
                            let (cx, cy) = icon_box(r);
                            let level = crate::icons::wifi_level(n.signal);
                            crate::sysicons::wifi(mem, cx, cy, 20.0 * s, Some(level), if n.connected { ACCENT } else { TEXT }, LINE);
                            let sub = match (n.connected, n.secured) {
                                (true, _) => q.message.clone().filter(|m| m == "Disconnected").unwrap_or_else(|| "Connected".into()),
                                (false, true) if n.profile.is_some() => "Secured \u{00B7} saved".into(),
                                (false, true) => "Secured".into(),
                                (false, false) => "Open".into(),
                            };
                            two_lines(*r, &n.ssid, &sub, if n.connected { ACCENT } else { TEXT });
                        }
                        if let Some(d) = g.disconnect {
                            round_fill(mem, d, px(8.0), if hot(Hit::Disconnect) { HOT } else { ROW_SEL });
                            text_at(mem, "Disconnect", d, f.small, TEXT, DT_CENTER);
                        }
                    }
                    Page::Bluetooth => {
                        let devices = crate::bt::devices();
                        if g.rows.is_empty() {
                            let r = RECT { top: pad + px(HEADER_H + 8.0), bottom: pad + px(HEADER_H + 8.0 + PAGE_ROW), ..g.back };
                            let msg = match (&devices, tile_on(q, Tile::Bluetooth)) {
                                (_, false) => "Bluetooth is off",
                                (None, _) => "Looking for devices\u{2026}",
                                (Some(_), _) => "No paired devices",
                            };
                            text_at(mem, msg, RECT { left: pad, right: g.w - pad, ..r }, f.body, DIM, DT_LEFT);
                        }
                        for (i, (r, d)) in g.rows.iter().zip(devices.unwrap_or_default()).enumerate() {
                            if hot(Hit::Row(i)) {
                                round_fill(mem, *r, px(8.0), HOT);
                            }
                            let icon_r = RECT { left: r.left + px(10.0), right: r.left + px(42.0), ..*r };
                            text_at(mem, glyphs::BLUETOOTH, icon_r, f.icon, if d.connected { ACCENT } else { TEXT }, DT_CENTER);
                            two_lines(*r, &d.name, if d.connected { "Connected" } else { "Paired" }, if d.connected { ACCENT } else { TEXT });
                        }
                    }
                    _ => {
                        for (i, r) in g.rows.iter().enumerate() {
                            if hot(Hit::Row(i)) {
                                round_fill(mem, *r, px(8.0), HOT);
                            }
                            let (glyph, label) = ACCESS_ROWS[i];
                            text_at(mem, glyph, RECT { left: r.left + px(6.0), right: r.left + px(40.0), ..*r }, f.icon, ACCENT, DT_CENTER);
                            text_at(mem, label, RECT { left: r.left + px(48.0), right: r.right - px(36.0), ..*r }, f.body, TEXT, DT_LEFT);
                            text_at(mem, glyphs::CARET_RIGHT, RECT { left: r.right - px(32.0), ..*r }, f.caret, DIM, DT_CENTER);
                        }
                    }
                }
                if let Some(l) = g.link {
                    if hot(Hit::Link) {
                        round_fill(mem, l, px(8.0), HOT);
                    }
                    let label = match (&q.message, q.page) {
                        (Some(m), Page::WiFi) if m != "Disconnected" => m.clone(),
                        (_, Page::WiFi) => "More Wi-Fi settings".into(),
                        _ => "More Bluetooth settings".into(),
                    };
                    text_at(mem, &label, RECT { left: l.left + px(12.0), right: l.right - px(36.0), ..l }, f.body, ACCENT, DT_LEFT);
                    text_at(mem, glyphs::CARET_RIGHT, RECT { left: l.right - px(32.0), ..l }, f.caret, ACCENT, DT_CENTER);
                }
            }
        }

        // Footer: battery on the left, Windows Settings on the right.
        fill(mem, g.footer, PANEL_BG);
        fill(mem, RECT { bottom: g.footer.top + px(1.0).max(1), ..g.footer }, LINE);
        if let (Some(r), Some((pct, plugged))) = (g.battery, q.status.battery) {
            if hot(Hit::Battery) {
                round_fill(mem, r, px(8.0), HOT);
            }
            let icon = RECT { left: r.left + px(4.0), right: r.left + px(34.0), ..r };
            let (bx, by) = ((icon.left + icon.right) as f32 / 2.0, (icon.top + icon.bottom) as f32 / 2.0);
            crate::sysicons::battery(mem, bx, by, 20.0 * s, pct, plugged, TEXT, DIM);
            text_at(mem, &format!("{pct}%"), RECT { left: icon.right + px(4.0), ..r }, f.body, TEXT, DT_LEFT);
        }
        if hot(Hit::Gear) {
            round_fill(mem, g.gear, px(8.0), HOT);
        }
        text_at(mem, glyphs::GEAR_SIX, g.gear, f.icon, TEXT, DT_CENTER);

        drop(shapes);
        let _ = BitBlt(hdc, 0, 0, g.w, g.h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
    });
    let _ = EndPaint(hwnd, &ps);
}
