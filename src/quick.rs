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
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN};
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
/// From the password box: Enter (wparam 1) or Esc (0).
const WM_QUICK_JOIN: u32 = WM_APP + 43;
/// The sound outputs were read (or the default changed).
const WM_QUICK_SOUND: u32 = WM_APP + 44;
/// The Wi-Fi worker finished a job (list and note are ready).
const WM_QUICK_WIFI: u32 = WM_APP + 45;
/// While the Wi-Fi page is open: re-read the networks.
const TIMER_WIFI: usize = 1;
/// The output page's levels, ten times a second while it's open.
const TIMER_LEVELS: usize = 2;
/// Hides the level bubble a moment after the last change.
const TIMER_BUBBLE: usize = 3;
const BUBBLE_MS: u32 = 1100;
/// The audio worker read an output's page.
const WM_QUICK_DEVICE: u32 = WM_APP + 47;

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
/// A slider card under the pointer.
const CARD_HOT: COLORREF = COLORREF(30 | (29 << 8) | (34 << 16));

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
    Sound,
    /// One output's page (under Sound output): its volume and its apps.
    Device,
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
    /// "More … settings" at the bottom of a list page.
    Link,
    /// Look again: networks, or new Bluetooth devices.
    Refresh,
    /// Connect with the password typed.
    Join,
    /// An output row's `>`: open its page.
    Open(usize),
    /// The output page: its mute, its volume, "Make default".
    DevMute,
    DevVolume,
    MakeDefault,
    /// An app on the output page: its icon (mute), its slider, Play on.
    AppMute(usize),
    AppVolume(usize),
    PlayOn(usize),
}

/// One row of a list page (Wi-Fi, Bluetooth, Accessibility).
#[derive(Clone, Debug, PartialEq)]
enum Item {
    Access(usize),
    /// A network, by index into `networks`.
    Net(usize),
    /// The password box under the network being joined.
    Password,
    /// A paired Bluetooth device / a new one, by index.
    Paired(usize),
    New(usize),
    /// A speaker or headphones, by index into `mixer::OUTPUTS`.
    Output(usize),
    /// The output page: its own volume row, "Make default", an app (by
    /// index into `mixer::DEVICE`'s apps).
    DeviceVolume,
    MakeDefault,
    App(usize),
    Header(&'static str),
    Note(String),
}

impl Item {
    fn height(&self) -> f32 {
        match self {
            Item::Header(_) => 30.0,
            Item::Note(_) => 40.0,
            // Each slider sits in its own card, with a little room between.
            Item::App(_) => 70.0,
            Item::DeviceVolume => 58.0,
            _ => PAGE_ROW,
        }
    }
}

/// Most paired and new Bluetooth devices listed.
const MAX_PAIRED: usize = 5;
const MAX_NEW: usize = 4;

#[derive(Clone, Copy, PartialEq)]
enum Slider {
    Brightness,
    Volume,
    /// The output page's own volume, and an app's on it.
    Device,
    App(usize),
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
    /// The network whose password is being typed, and the password box.
    joining: Option<String>,
    password: Option<HWND>,
    edit_brush: HBRUSH,
    /// Where the panel was opened from: centred over this x, its bottom
    /// at this y.
    center: (i32, i32),
    /// A network Glint just saved a password for, and when: if it hasn't
    /// connected after a while, the password was likely wrong.
    joined: Option<(String, std::time::Instant)>,
    /// The output whose page is open (its id).
    device: Option<String>,
    /// Level reads since the output page opened (every 20th is a full one).
    level_reads: u32,
    /// A Glint menu (Play on) is open over the panel: losing focus to it
    /// doesn't close the panel.
    in_menu: bool,
    /// The level just set (slider, value, when), shown in a bubble over the
    /// slider's knob for a moment, as Windows does.
    bubble: Option<(Slider, f32)>,
    /// App icons on the output page, by app key.
    app_icons: std::collections::HashMap<String, Option<crate::icons::Icon>>,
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
        crate::bt::notify_to(hwnd, WM_QUICK_BT);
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
                joining: None,
                password: None,
                edit_brush: CreateSolidBrush(ROW_SEL),
                center: (0, 0),
                joined: None,
                device: None,
                level_reads: 0,
                in_menu: false,
                bubble: None,
                app_icons: std::collections::HashMap::new(),
            })
        });
    }
}

pub fn visible() -> bool {
    with(|q| unsafe { IsWindowVisible(q.hwnd).as_bool() }).unwrap_or(false)
}

/// Opens the panel centred over `anchor.0`, its bottom at `anchor.1`, or
/// closes it.
pub fn toggle(anchor: (i32, i32)) {
    if visible() {
        hide();
    } else {
        show(anchor);
    }
}

/// Opens it again where it was last (coming back from the battery page).
pub fn reopen() {
    if let Some(c) = with(|q| q.center) {
        show(c);
    }
}

/// Opens it (on its main page).
pub fn show(anchor: (i32, i32)) {
    let Some(hwnd) = with(|q| {
        q.center = anchor;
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
    let mut n = crate::wifi::cached();
    n.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)));
    n
}

pub fn hide() {
    let Some(hwnd) = with(|q| q.hwnd) else { return };
    close_password();
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = KillTimer(Some(hwnd), TIMER_WIFI);
        let _ = KillTimer(Some(hwnd), TIMER_LEVELS);
        let _ = KillTimer(Some(hwnd), TIMER_BUBBLE);
    }
    with(|q| q.bubble = None);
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

/// The rows of the open list page.
fn items(q: &Quick) -> Vec<Item> {
    let mut v = Vec::new();
    match q.page {
        Page::Main => {}
        Page::Access => v.extend((0..ACCESS_ROWS.len()).map(Item::Access)),
        Page::WiFi => {
            if !tile_on(q, Tile::WiFi) {
                v.push(Item::Note("Wi-Fi is off".into()));
            } else if q.networks.is_empty() {
                v.push(Item::Note("Looking for networks\u{2026}".into()));
            }
            for (i, n) in q.networks.iter().enumerate().take(MAX_ROWS) {
                v.push(Item::Net(i));
                if q.joining.as_deref() == Some(n.ssid.as_str()) {
                    v.push(Item::Password);
                }
            }
        }
        Page::Sound => {
            v.push(Item::Header("Play sound through"));
            match crate::mixer::OUTPUTS.lock().ok().and_then(|o| o.clone()) {
                None => v.push(Item::Note("Looking\u{2026}".into())),
                Some(o) if o.is_empty() => v.push(Item::Note("No speakers or headphones".into())),
                Some(o) => v.extend((0..o.len().min(MAX_ROWS)).map(Item::Output)),
            }
        }
        Page::Device => match crate::mixer::DEVICE.lock().ok().and_then(|d| d.clone()) {
            Some(d) if Some(&d.id) == q.device.as_ref() => {
                v.push(Item::DeviceVolume);
                if !d.default {
                    v.push(Item::MakeDefault);
                }
                v.push(Item::Header("Apps"));
                if d.apps.is_empty() {
                    v.push(Item::Note("Nothing is playing on this device".into()));
                } else {
                    v.extend((0..d.apps.len().min(MAX_ROWS)).map(Item::App));
                }
            }
            _ => v.push(Item::Note("Looking\u{2026}".into())),
        },
        Page::Bluetooth => {
            if !tile_on(q, Tile::Bluetooth) {
                v.push(Item::Note("Bluetooth is off".into()));
                return v;
            }
            let st = crate::bt::state();
            v.push(Item::Header("Paired"));
            match &st.paired {
                None => v.push(Item::Note("Looking\u{2026}".into())),
                Some(p) if p.is_empty() => v.push(Item::Note("No paired devices".into())),
                Some(p) => v.extend((0..p.len().min(MAX_PAIRED)).map(Item::Paired)),
            }
            v.push(Item::Header("New devices"));
            if st.new.is_empty() {
                v.push(Item::Note(if st.scanning { "Searching nearby\u{2026}".into() } else { "None found. Refresh to look again".into() }));
            } else {
                v.extend((0..st.new.len().min(MAX_NEW)).map(Item::New));
            }
        }
    }
    v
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
            let rows: f32 = items(q).iter().map(|i| i.height()).sum();
            let link = if q.page == Page::Access { 0.0 } else { PAGE_ROW };
            PAD + HEADER_H + 8.0 + rows + link + PAD + FOOTER_H
        }
    }
}

fn resize(hwnd: HWND) {
    let Some((anchor, h)) = with(|q| (q.center, height(q))) else { return };
    let s = scale_of(hwnd);
    let (w, h) = ((W * s).round() as i32, (h * s).round() as i32);
    let m = crate::layout::primary_monitor_rect();
    let margin = (8.0 * s) as i32;
    // Centred over the Wi-Fi, sound and battery group it came from.
    let x = (anchor.0 - w / 2).clamp(m.left + margin, m.right - w - margin);
    let y = (anchor.1 - h).max(m.top + margin);
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
    }
    place_password(hwnd);
}

/// Keeps the password box on its row when the list above it changes.
fn place_password(hwnd: HWND) {
    let Some((Some(edit), row, join)) = with(|q| {
        let g = geo(hwnd, q);
        (q.password, g.rows.iter().find(|(_, it)| *it == Item::Password).map(|r| r.0), g.join)
    }) else {
        return;
    };
    let (Some(row), Some(join)) = (row, join) else { return };
    let s = scale_of(hwnd);
    let px = |v: f32| (v * s).round() as i32;
    let line = px(20.0);
    let left = row.left + px(52.0);
    unsafe {
        let _ = SetWindowPos(edit, None, left, (row.top + row.bottom) / 2 - line / 2, join.left - px(16.0) - left, line, SWP_NOZORDER | SWP_NOACTIVATE);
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
    rows: Vec<(RECT, Item)>,
    switch: Option<RECT>,
    refresh: Option<RECT>,
    link: Option<RECT>,
    /// The Join button on the password row.
    join: Option<RECT>,
    /// Buttons inside rows (an output's `>`, mute, Play on) and sliders.
    buttons: Vec<(Hit, RECT)>,
    tracks: Vec<(Slider, RECT)>,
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
                let sw = RECT { left: w - pad - px(44.0), top: cy - px(11.0), right: w - pad, bottom: cy + px(11.0) };
                g.refresh = Some(RECT { left: sw.left - px(44.0), top: cy - px(16.0), right: sw.left - px(12.0), bottom: cy + px(16.0) });
                g.switch = Some(sw);
            }
            let mut t = pad + px(HEADER_H + 8.0);
            for it in items(q) {
                let h = px(it.height());
                let r = RECT { left: pad - px(6.0), top: t, right: w - pad + px(6.0), bottom: t + h - px(4.0) };
                if it == Item::Password {
                    let cy = (r.top + r.bottom) / 2;
                    g.join = Some(RECT { left: r.right - px(84.0), top: cy - px(15.0), right: r.right - px(8.0), bottom: cy + px(15.0) });
                }
                let row_index = g.rows.len();
                match it {
                    Item::Output(_) => g.buttons.push((Hit::Open(row_index), RECT { left: r.right - px(40.0), ..r })),
                    Item::MakeDefault => g.buttons.push((Hit::MakeDefault, r)),
                    Item::DeviceVolume => {
                        let c = card(r, s);
                        g.buttons.push((Hit::DevMute, RECT { left: c.left + px(6.0), right: c.left + px(42.0), ..c }));
                        g.tracks.push((Slider::Device, RECT { left: c.left + px(52.0), right: c.right - px(18.0), ..c }));
                    }
                    Item::App(n) => {
                        let c = card(r, s);
                        let mid = c.top + px(30.0);
                        g.buttons.push((Hit::AppMute(n), RECT { left: c.left + px(6.0), top: c.top + px(8.0), right: c.left + px(42.0), bottom: c.bottom - px(8.0) }));
                        g.buttons.push((Hit::PlayOn(n), RECT { left: c.right - px(118.0), top: c.top + px(4.0), right: c.right - px(6.0), bottom: mid }));
                        g.tracks.push((Slider::App(n), RECT { left: c.left + px(52.0), top: mid, right: c.right - px(18.0), bottom: c.bottom - px(2.0) }));
                    }
                    _ => {}
                }
                g.rows.push((r, it));
                t += h;
            }
            if q.page != Page::Access {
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
                if g.refresh.as_ref().is_some_and(inside) {
                    return Some(Hit::Refresh);
                }
                if g.join.as_ref().is_some_and(inside) {
                    return Some(Hit::Join);
                }
                if g.link.as_ref().is_some_and(inside) {
                    return Some(Hit::Link);
                }
                if let Some((h, _)) = g.buttons.iter().find(|(_, r)| inside(r)) {
                    return Some(*h);
                }
                if let Some((sl, _)) = g.tracks.iter().find(|(_, r)| inside(r)) {
                    return Some(match sl {
                        Slider::App(n) => Hit::AppVolume(*n),
                        _ => Hit::DevVolume,
                    });
                }
                if q.page == Page::Device {
                    return None;
                }
                // Headers and notes don't do anything.
                g.rows
                    .iter()
                    .position(|(r, it)| inside(r) && !matches!(it, Item::Header(_) | Item::Note(_) | Item::Password))
                    .map(Hit::Row)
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
            other => g.tracks.iter().find(|(s, _)| *s == other).map(|(_, r)| *r),
        }
    })
    .flatten() else {
        return;
    };
    let t = ((x - track.left) as f32 / (track.right - track.left).max(1) as f32).clamp(0.0, 1.0);
    show_bubble(hwnd, which, t);
    match which {
        Slider::Brightness => brightness::set((t * 100.0).round() as u8),
        Slider::Volume => {
            status::set_volume(t);
            crate::dock::status_changed();
        }
        // The panel shows the new level at once; the audio worker applies
        // it (and only the latest, if the drag outruns it).
        Slider::Device => {
            if let Some(id) = edit_device(|d| {
                d.volume = Some(t);
                d.muted = false;
            }) {
                crate::mixer::set_device_volume(id, t);
                crate::dock::status_changed();
            }
        }
        Slider::App(n) => {
            let mut key = None;
            if let Some(id) = edit_device(|d| {
                if let Some(a) = d.apps.get_mut(n) {
                    a.volume = t;
                    a.muted = false;
                    key = Some(a.key.clone());
                }
            }) {
                if let Some(k) = key {
                    crate::mixer::set_app_volume(id, k, t);
                }
            }
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// A row's card: the row with a little space above and below.
fn card(r: RECT, s: f32) -> RECT {
    let g = (3.0 * s).round() as i32;
    RECT { top: r.top + g, bottom: r.bottom - g, ..r }
}

/// The card (slider) the pointer is over on an output's page: the output
/// itself (None inside) or app n; nothing when it's between cards.
fn card_at(hwnd: HWND, x: i32, y: i32) -> Option<Option<usize>> {
    let s = scale_of(hwnd);
    with(|q| {
        let g = geo(hwnd, q);
        g.rows.iter().find_map(|(r, it)| {
            let c = card(*r, s);
            let inside = x >= c.left && x < c.right && y >= c.top && y < c.bottom;
            match it {
                Item::DeviceVolume if inside => Some(None),
                Item::App(n) if inside => Some(Some(*n)),
                _ => None,
            }
        })
    })
    .flatten()
}

/// Shows `value` in a bubble over `slider`'s knob for a moment.
fn show_bubble(hwnd: HWND, slider: Slider, value: f32) {
    with(|q| q.bubble = Some((slider, value.clamp(0.0, 1.0))));
    unsafe {
        SetTimer(Some(hwnd), TIMER_BUBBLE, BUBBLE_MS, None);
    }
}

/// Changes the output page's data in place (what the panel shows until the
/// next read); returns the output's id.
fn edit_device(f: impl FnOnce(&mut crate::mixer::DeviceView)) -> Option<String> {
    let mut d = crate::mixer::DEVICE.lock().ok()?;
    let v = d.as_mut()?;
    f(v);
    Some(v.id.clone())
}

/// Opens output `id`'s page.
fn open_device(hwnd: HWND, id: String) {
    with(|q| {
        q.page = Page::Device;
        q.device = Some(id.clone());
        q.level_reads = 0;
        q.hover = None;
        q.message = None;
    });
    if let Ok(mut d) = crate::mixer::DEVICE.lock() {
        // Not someone else's page from before.
        if d.as_ref().is_some_and(|d| d.id != id) {
            *d = None;
        }
    }
    crate::mixer::read_device(id, true, (hwnd, WM_QUICK_DEVICE));
    unsafe {
        SetTimer(Some(hwnd), TIMER_LEVELS, 100, None);
    }
    resize(hwnd);
}

/// Play on: a menu of outputs for app `n`; the choice goes to the worker.
fn play_on_menu(hwnd: HWND, n: usize) {
    let Some(d) = crate::mixer::DEVICE.lock().ok().and_then(|d| d.clone()) else { return };
    let Some(app) = d.apps.get(n).cloned() else { return };
    if app.pids.is_empty() {
        return;
    }
    let outs = crate::mixer::OUTPUTS.lock().ok().and_then(|o| o.clone()).unwrap_or_default();
    let mut items = vec![crate::menu::Item::Header(format!("Play {} on", app.name))];
    items.push(crate::menu::Item::Action { id: 1, label: "Default output".into(), shortcut: None, checked: app.routed_to.is_none() });
    for (i, o) in outs.iter().enumerate() {
        items.push(crate::menu::Item::Action { id: 10 + i as u32, label: o.name.clone(), shortcut: None, checked: app.routed_to.as_deref() == Some(o.id.as_str()) });
    }
    // Where the Play on button is, on screen.
    let place = with(|q| {
        let g = geo(hwnd, q);
        g.buttons.iter().find(|(h, _)| *h == Hit::PlayOn(n)).map(|(_, r)| *r)
    })
    .flatten()
    .map(|r| {
        let mut pt = windows::Win32::Foundation::POINT { x: r.right, y: r.top };
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
        }
        crate::menu::Place { x: pt.x - (160.0 * scale_of(hwnd)) as i32, bottom: pt.y, centered: false }
    });
    let Some(place) = place else { return };
    with(|q| q.in_menu = true);
    let choice = crate::menu::show(items, place);
    with(|q| q.in_menu = false);
    util::force_foreground(hwnd);
    let target = match choice {
        Some(1) => None,
        Some(i) if i >= 10 => match outs.get((i - 10) as usize) {
            Some(o) => Some(o.id.clone()),
            None => return,
        },
        _ => return,
    };
    let label = target.as_ref().and_then(|t| outs.iter().find(|o| &o.id == t)).map(|o| o.name.clone()).unwrap_or_else(|| "the default output".into());
    with(|q| q.message = Some(format!("{} now plays on {label}", app.name)));
    crate::mixer::play_on(app.pids.clone(), target, (hwnd, WM_QUICK_DEVICE));
    if let Some(id) = with(|q| q.device.clone()).flatten() {
        crate::mixer::read_device(id, true, (hwnd, WM_QUICK_DEVICE));
    }
}

/// The password box: a dark edit control in the password row.
fn open_password(hwnd: HWND) {
    close_password();
    let Some((rect, font)) = with(|q| {
        let g = geo(hwnd, q);
        let r = g.rows.iter().find(|(_, it)| *it == Item::Password).map(|r| r.0);
        let join = g.join;
        (r.zip(join), q.fonts.as_ref().map(|f| f.1.body))
    }) else {
        return;
    };
    let Some((row, join)) = rect else { return };
    let s = scale_of(hwnd);
    let px = |v: f32| (v * s).round() as i32;
    let line = px(20.0);
    let left = row.left + px(52.0);
    unsafe {
        let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok().map(Into::into);
        let Ok(edit) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE((ES_PASSWORD | ES_AUTOHSCROLL) as u32),
            left,
            (row.top + row.bottom) / 2 - line / 2,
            join.left - px(16.0) - left,
            line,
            Some(hwnd),
            None,
            hinst,
            None,
        ) else {
            return;
        };
        if let Some(f) = font {
            SendMessageW(edit, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
        }
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(edit, Some(password_proc), 1, 0);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(edit));
        with(|q| q.password = Some(edit));
    }
}

fn close_password() {
    let edit = with(|q| {
        q.joining = None;
        q.password.take()
    })
    .flatten();
    if let Some(e) = edit {
        unsafe {
            let _ = DestroyWindow(e);
        }
    }
}

/// Enter joins, Esc cancels.
unsafe extern "system" fn password_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_KEYDOWN && (wp.0 as u16 == VK_RETURN.0 || wp.0 as u16 == VK_ESCAPE.0) {
        if let Ok(parent) = GetParent(hwnd) {
            let _ = PostMessageW(Some(parent), WM_QUICK_JOIN, WPARAM((wp.0 as u16 == VK_RETURN.0) as usize), LPARAM(0));
        }
        return LRESULT(0);
    }
    if msg == WM_CHAR && (wp.0 == 13 || wp.0 == 27) {
        return LRESULT(0);
    }
    windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wp, lp)
}

/// Joins the network being typed for with the password typed.
fn join(hwnd: HWND) {
    let Some((ssid, edit, nets)) = with(|q| (q.joining.clone(), q.password, q.networks.clone())) else { return };
    let (Some(ssid), Some(edit)) = (ssid, edit) else { return };
    let mut buf = [0u16; 128];
    let n = unsafe { GetWindowTextW(edit, &mut buf) } as usize;
    let pw = String::from_utf16_lossy(&buf[..n]);
    let Some(net) = nets.into_iter().find(|n| n.ssid == ssid) else { return };
    // Joining runs on the Wi-Fi worker: a busy adapter can take seconds.
    crate::wifi::request(crate::wifi::Job::Join { net: net.clone(), password: Some(pw) }, (hwnd, WM_QUICK_WIFI));
    close_password();
    with(|q| {
        q.message = Some(format!("Connecting to {}\u{2026}", net.ssid));
        q.joined = Some((net.ssid.clone(), std::time::Instant::now()));
    });
    resize(hwnd);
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
                // Shows what's known now; the scan's results arrive by message.
                crate::wifi::request(crate::wifi::Job::Scan, (hwnd, WM_QUICK_WIFI));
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
                // Paired devices show at once; new ones as the scan finds them.
                crate::bt::refresh();
                crate::bt::scan();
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
            close_password();
            with(|q| {
                q.page = Page::Sound;
                q.hover = None;
                q.message = None;
            });
            crate::mixer::read_outputs((hwnd, WM_QUICK_SOUND));
            resize(hwnd);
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
        Hit::Back if with(|q| q.page) == Some(Page::Device) => {
            // Up one level: back to the list of outputs.
            with(|q| {
                q.page = Page::Sound;
                q.device = None;
                q.hover = None;
                q.message = None;
            });
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_LEVELS);
            }
            crate::mixer::read_outputs((hwnd, WM_QUICK_SOUND));
            resize(hwnd);
        }
        Hit::Open(i) => {
            let id = with(|q| match geo(hwnd, q).rows.get(i).map(|r| r.1.clone()) {
                Some(Item::Output(n)) => crate::mixer::OUTPUTS.lock().ok().and_then(|o| o.as_ref().and_then(|o| o.get(n).map(|o| o.id.clone()))),
                _ => None,
            })
            .flatten();
            if let Some(id) = id {
                open_device(hwnd, id);
            }
        }
        Hit::DevMute => {
            let mut now = false;
            if let Some(id) = edit_device(|d| {
                d.muted = !d.muted;
                now = d.muted;
            }) {
                crate::mixer::set_device_mute(id, now);
                crate::dock::status_changed();
            }
        }
        Hit::DevVolume => {
            with(|q| q.dragging = Some(Slider::Device));
            unsafe {
                let _ = SetCapture(hwnd);
            }
            set_slider_at(hwnd, Slider::Device, x);
        }
        Hit::AppVolume(n) => {
            with(|q| q.dragging = Some(Slider::App(n)));
            unsafe {
                let _ = SetCapture(hwnd);
            }
            set_slider_at(hwnd, Slider::App(n), x);
        }
        Hit::AppMute(n) => {
            let mut change = None;
            if let Some(id) = edit_device(|d| {
                if let Some(a) = d.apps.get_mut(n) {
                    a.muted = !a.muted;
                    change = Some((a.key.clone(), a.muted));
                }
            }) {
                if let Some((key, mute)) = change {
                    crate::mixer::set_app_mute(id, key, mute);
                }
            }
        }
        Hit::PlayOn(n) => play_on_menu(hwnd, n),
        Hit::MakeDefault => {
            if let Some(d) = crate::mixer::DEVICE.lock().ok().and_then(|d| d.clone()) {
                with(|q| q.message = Some(format!("Switching to {}\u{2026}", d.name)));
                crate::mixer::set_default(d.id.clone(), (hwnd, WM_QUICK_SOUND));
                crate::mixer::read_device(d.id, true, (hwnd, WM_QUICK_DEVICE));
            }
        }
        Hit::Back => {
            close_password();
            with(|q| {
                q.page = Page::Main;
                q.hover = None;
                q.message = None;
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
            resize(hwnd);
        }
        Hit::Refresh => {
            if with(|q| q.page) == Some(Page::WiFi) {
                crate::wifi::request(crate::wifi::Job::Scan, (hwnd, WM_QUICK_WIFI));
                with(|q| q.message = Some("Scanning\u{2026}".into()));
            } else {
                crate::bt::scan();
            }
        }
        Hit::Link => {
            let page = with(|q| q.page).unwrap_or(Page::Main);
            hide();
            util::shell_open(match page {
                Page::WiFi => "ms-settings:network-wifi",
                Page::Sound => "ms-settings:apps-volume",
                Page::Device => "ms-settings:sound",
                _ => "ms-settings:bluetooth",
            });
            return;
        }
        Hit::Row(i) if with(|q| q.page) == Some(Page::Sound) => {
            let Some(item) = with(|q| geo(hwnd, q).rows.get(i).map(|r| r.1.clone())).flatten() else { return };
            if let Item::Output(n) = item {
                let out = crate::mixer::OUTPUTS.lock().ok().and_then(|o| o.as_ref().and_then(|o| o.get(n).cloned()));
                if let Some(o) = out.filter(|o| !o.default) {
                    with(|q| q.message = Some(format!("Switching to {}\u{2026}", o.name)));
                    crate::mixer::set_default(o.id, (hwnd, WM_QUICK_SOUND));
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
        }
        Hit::Join => join(hwnd),
        Hit::Row(i) if matches!(with(|q| q.page), Some(Page::WiFi) | Some(Page::Bluetooth)) => {
            let Some((rect_item, nets)) = with(|q| (geo(hwnd, q).rows.get(i).map(|r| r.1.clone()), q.networks.clone())) else { return };
            match rect_item {
                // Wi-Fi: click to connect, click the connected one to disconnect.
                Some(Item::Net(n)) => {
                    let Some(net) = nets.get(n).cloned() else { return };
                    close_password();
                    // All of these run on the Wi-Fi worker; the panel says
                    // what's happening and updates when it's done.
                    if net.connected {
                        crate::wifi::request(crate::wifi::Job::Disconnect { ssid: net.ssid.clone() }, (hwnd, WM_QUICK_WIFI));
                        with(|q| q.message = Some(format!("Disconnecting from {}\u{2026}", net.ssid)));
                    } else if let Some(p) = &net.profile {
                        crate::wifi::request(crate::wifi::Job::Connect { ssid: net.ssid.clone(), profile: p.clone() }, (hwnd, WM_QUICK_WIFI));
                        with(|q| q.message = Some(format!("Connecting to {}\u{2026}", net.ssid)));
                    } else if !net.secured {
                        crate::wifi::request(crate::wifi::Job::Join { net: net.clone(), password: None }, (hwnd, WM_QUICK_WIFI));
                        with(|q| q.message = Some(format!("Connecting to {}\u{2026}", net.ssid)));
                    } else if net.joinable() {
                        // Asks for the password right under it.
                        with(|q| {
                            q.joining = Some(net.ssid.clone());
                            q.message = None;
                        });
                        resize(hwnd);
                        open_password(hwnd);
                    } else {
                        // Work networks (802.1X) need Windows' own sign-in.
                        hide();
                        util::shell_open("ms-settings:network-wifi");
                        return;
                    }
                    resize(hwnd);
                }
                // Bluetooth: click a paired headset or speaker to connect or
                // disconnect it; a new device to pair it.
                Some(Item::Paired(n)) => {
                    let st = crate::bt::state();
                    let Some(d) = st.paired.and_then(|p| p.get(n).cloned()) else { return };
                    if d.audio {
                        crate::bt::toggle(d);
                    } else {
                        // Mice, keyboards and the like connect by themselves.
                        hide();
                        util::shell_open("ms-settings:bluetooth");
                        return;
                    }
                }
                Some(Item::New(n)) => {
                    if let Some(d) = crate::bt::state().new.get(n).cloned() {
                        crate::bt::pair(d);
                    }
                }
                _ => {}
            }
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
            // The Play on menu takes focus for a moment: that's not leaving.
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && !with(|q| q.in_menu).unwrap_or(false) {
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
            // The wheel turns only the slider whose card it's over; between
            // cards it does nothing.
            let page = with(|q| q.page).unwrap_or(Page::Main);
            if page == Page::Device {
                let step = notches * 0.04;
                match card_at(hwnd, pt.x, pt.y) {
                    Some(Some(n)) => {
                        let mut change = None;
                        if let Some(id) = edit_device(|d| {
                            if let Some(a) = d.apps.get_mut(n) {
                                a.volume = (a.volume + step).clamp(0.0, 1.0);
                                a.muted = false;
                                change = Some((a.key.clone(), a.volume));
                            }
                        }) {
                            if let Some((key, v)) = change {
                                show_bubble(hwnd, Slider::App(n), v);
                                crate::mixer::set_app_volume(id, key, v);
                            }
                        }
                    }
                    Some(None) => {
                        let mut level = None;
                        if let Some(id) = edit_device(|d| {
                            let v = (d.volume.unwrap_or(0.0) + step).clamp(0.0, 1.0);
                            d.volume = Some(v);
                            d.muted = false;
                            level = Some(v);
                        }) {
                            if let Some(v) = level {
                                show_bubble(hwnd, Slider::Device, v);
                                crate::mixer::set_device_volume(id, v);
                                crate::dock::status_changed();
                            }
                        }
                    }
                    None => {}
                }
            } else if page == Page::Main {
                // Main page: the brightness row or the volume row.
                let (bright_row, vol_row) = with(|q| {
                    let g = geo(hwnd, q);
                    let row = |t: RECT| RECT { left: g.block.left, right: g.block.right, ..t };
                    (g.bright_track.map(row), row(g.vol_track))
                })
                .unwrap_or_default();
                let inside = |r: &RECT| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
                if bright_row.as_ref().is_some_and(inside) {
                    if let Some(l) = brightness::level() {
                        let v = (l as f32 + notches * 5.0).clamp(0.0, 100.0);
                        brightness::set(v as u8);
                        show_bubble(hwnd, Slider::Brightness, v / 100.0);
                    }
                } else if inside(&vol_row) {
                    status::change_volume(notches * 0.02);
                    let v = with(|q| q.status.volume.unwrap_or(0.0)).unwrap_or(0.0);
                    show_bubble(hwnd, Slider::Volume, (v + notches * 0.02).clamp(0.0, 1.0));
                    crate::dock::status_changed();
                }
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
        WM_QUICK_JOIN => {
            if wp.0 == 1 {
                join(hwnd);
            } else {
                close_password();
                resize(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wp.0 as *mut _);
            SetTextColor(dc, TEXT);
            SetBkColor(dc, ROW_SEL);
            LRESULT(with(|q| q.edit_brush).unwrap_or_default().0 as isize)
        }
        WM_QUICK_SOUND => {
            with(|q| q.message = None);
            resize(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
            crate::dock::status_changed();
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_BUBBLE => {
            let _ = KillTimer(Some(hwnd), TIMER_BUBBLE);
            // Still dragging: keep it until the drag ends.
            if with(|q| q.dragging.is_none()).unwrap_or(true) {
                with(|q| q.bubble = None);
                let _ = InvalidateRect(Some(hwnd), None, false);
            } else {
                SetTimer(Some(hwnd), TIMER_BUBBLE, BUBBLE_MS, None);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_LEVELS => {
            let next = with(|q| {
                if q.page != Page::Device {
                    return None;
                }
                q.level_reads = q.level_reads.wrapping_add(1);
                q.device.clone().map(|id| (id, q.level_reads % 20 == 0))
            })
            .flatten();
            match next {
                // Levels ten times a second; names and Play on every 2 s.
                Some((id, full)) if visible() => crate::mixer::read_device(id, full, (hwnd, WM_QUICK_DEVICE)),
                _ => {
                    let _ = KillTimer(Some(hwnd), TIMER_LEVELS);
                }
            }
            LRESULT(0)
        }
        WM_QUICK_DEVICE => {
            if with(|q| q.page) == Some(Page::Device) {
                // Icons for apps seen for the first time.
                let apps = crate::mixer::DEVICE.lock().ok().and_then(|d| d.as_ref().map(|d| d.apps.clone())).unwrap_or_default();
                let size = (24.0 * scale_of(hwnd)).round() as i32;
                with(|q| {
                    for a in &apps {
                        if !q.app_icons.contains_key(&a.key) {
                            let icon = a.icon.as_deref().and_then(|p| crate::icons::load(p, size));
                            q.app_icons.insert(a.key.clone(), icon);
                        }
                    }
                });
                // Grow or shrink to fit (apps come and go).
                let want = with(|q| (height(q) * scale_of(hwnd)).round() as i32).unwrap_or(0);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                if want != rc.bottom {
                    resize(hwnd);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_QUICK_BT => {
            resize(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_TIMER => {
            if with(|q| q.page) == Some(Page::WiFi) && visible() {
                // Re-read what the last scan found, on the Wi-Fi worker.
                crate::wifi::request(crate::wifi::Job::List, (hwnd, WM_QUICK_WIFI));
            } else {
                let _ = KillTimer(Some(hwnd), TIMER_WIFI);
            }
            LRESULT(0)
        }
        WM_QUICK_WIFI => {
            if with(|q| q.page) == Some(Page::WiFi) && visible() {
                let nets = sorted_networks();
                let note = crate::wifi::take_note();
                let n = with(|q| {
                    let before = items(q).len();
                    // A note that's done its job goes.
                    let done = match q.message.as_deref() {
                        Some(m) if m.starts_with("Scanning") => true,
                        Some(m) if m.starts_with("Connecting to ") => nets.iter().any(|n| n.connected && m.contains(n.ssid.as_str())),
                        _ => false,
                    };
                    if done {
                        q.message = None;
                    }
                    // A failure (or "Disconnected") from the worker wins.
                    if let Some(n) = note {
                        if n.starts_with("Couldn't") || n.starts_with("Enter") || n.starts_with("This network") || n.starts_with("No Wi-Fi") {
                            q.joined = None;
                        }
                        q.message = Some(n);
                    }
                    // Just joined: connected means the password was right;
                    // still not after 12 s means it likely wasn't.
                    if let Some((ssid, at)) = q.joined.clone() {
                        if nets.iter().any(|n| n.connected && n.ssid == ssid) {
                            q.joined = None;
                        } else if at.elapsed().as_secs() >= 12 {
                            crate::wifi::request(crate::wifi::Job::Forget { ssid: ssid.clone() }, (hwnd, WM_QUICK_WIFI));
                            q.joined = None;
                            q.message = Some(format!("Couldn't join {ssid}. Check the password"));
                        }
                    }
                    q.networks = nets;
                    before
                });
                if n != with(|q| items(q).len()) {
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
                text_at(mem, glyphs::CARET_RIGHT, g.mixer, f.icon, TEXT, DT_CENTER);
            }
            _ => {
                if hot(Hit::Back) {
                    round_fill(mem, g.back, px(8.0), HOT);
                }
                text_at(mem, glyphs::ARROW_LEFT, g.back, f.icon, TEXT, DT_CENTER);
                let device = crate::mixer::DEVICE.lock().ok().and_then(|d| d.clone()).filter(|d| Some(&d.id) == q.device.as_ref());
                let title = match q.page {
                    Page::WiFi => "Wi-Fi".to_string(),
                    Page::Bluetooth => "Bluetooth".to_string(),
                    Page::Sound => "Sound output".to_string(),
                    Page::Device => device.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| "Sound output".into()),
                    _ => "Accessibility".to_string(),
                };
                // Leave room for the Refresh and on/off controls where they are.
                let title_end = match g.refresh {
                    Some(rf) => rf.left - px(8.0),
                    None => g.w - pad - px(12.0),
                };
                let title_r = RECT { left: g.back.right + px(8.0), top: g.back.top, right: title_end, bottom: g.back.bottom };
                text_at(mem, &title, title_r, f.title, TEXT, DT_LEFT | DT_END_ELLIPSIS);
                if let Some(sw) = g.switch {
                    let on = tile_on(q, if q.page == Page::WiFi { Tile::WiFi } else { Tile::Bluetooth });
                    switch(mem, sw, on, hot(Hit::Switch), s);
                }
                if let Some(rf) = g.refresh {
                    if hot(Hit::Refresh) {
                        round_fill(mem, rf, px(8.0), HOT);
                    }
                    let busy = q.page == Page::Bluetooth && crate::bt::state().scanning;
                    text_at(mem, glyphs::ARROWS_CLOCKWISE, rf, f.icon, if busy { ACCENT } else { TEXT }, DT_CENTER);
                }
                let two_lines = |r: RECT, top: &str, sub: &str, color: COLORREF, right: i32| {
                    let mid = (r.top + r.bottom) / 2;
                    let tr = RECT { left: r.left + px(48.0), right: r.right - px(right as f32), ..r };
                    text_at(mem, top, RECT { top: mid - px(17.0), bottom: mid + px(1.0), ..tr }, f.body, color, DT_LEFT);
                    text_at(mem, sub, RECT { top: mid, bottom: mid + px(16.0), ..tr }, f.small, DIM, DT_LEFT);
                };
                // What a click would do, on the right of the row under the pointer.
                let action = |r: RECT, label: &str| {
                    text_at(mem, label, RECT { left: r.right - px(110.0), right: r.right - px(12.0), ..r }, f.small, ACCENT, DT_RIGHT);
                };
                let icon_at = |r: &RECT| (r.left as f32 + 26.0 * s, (r.top + r.bottom) as f32 / 2.0);
                let bt = crate::bt::state();
                for (i, (r, it)) in g.rows.iter().enumerate() {
                    let r = *r;
                    let hover = hot(Hit::Row(i));
                    match it {
                        Item::Header(t) => {
                            text_at(mem, t, RECT { left: r.left + px(12.0), top: r.top + px(6.0), ..r }, f.small, DIM, DT_LEFT);
                        }
                        Item::Note(t) => {
                            text_at(mem, t, RECT { left: r.left + px(12.0), ..r }, f.body, DIM, DT_LEFT);
                        }
                        Item::Net(n) => {
                            let Some(net) = q.networks.get(*n) else { continue };
                            let joining = q.joining.as_deref() == Some(net.ssid.as_str());
                            if hover || joining {
                                round_fill(mem, r, px(8.0), HOT);
                            }
                            let (cx, cy) = icon_at(&r);
                            let level = crate::icons::wifi_level(net.signal);
                            crate::sysicons::wifi(mem, cx, cy, 20.0 * s, Some(level), if net.connected { ACCENT } else { TEXT }, LINE);
                            let sub = match (net.connected, net.secured) {
                                (true, _) => "Connected".to_string(),
                                (false, true) if net.profile.is_some() => "Secured \u{00B7} saved".into(),
                                (false, true) => "Secured".into(),
                                (false, false) => "Open".into(),
                            };
                            two_lines(r, &net.ssid, &sub, if net.connected { ACCENT } else { TEXT }, if hover { 110 } else { 12 });
                            if hover {
                                action(r, if net.connected { "Disconnect" } else { "Connect" });
                            }
                        }
                        Item::Password => {
                            let field = RECT { left: r.left + px(40.0), top: r.top + px(6.0), right: g.join.map(|j| j.left).unwrap_or(r.right) - px(6.0), bottom: r.bottom - px(6.0) };
                            round_fill(mem, field, px(8.0), ROW_SEL);
                            crate::gfx::round_outline(mem, field, px(8.0), ACCENT, (1.0 * s).max(1.0));
                            if let Some(j) = g.join {
                                round_fill(mem, j, px(8.0), if hot(Hit::Join) { HOT_ON } else { ACCENT });
                                text_at(mem, "Join", j, f.body, BG, DT_CENTER);
                            }
                            text_at(mem, glyphs::LOCK, RECT { left: r.left + px(6.0), right: r.left + px(40.0), ..r }, f.caret, DIM, DT_CENTER);
                        }
                        Item::Paired(n) | Item::New(n) => {
                            let paired = matches!(it, Item::Paired(_));
                            let list = if paired { bt.paired.clone().unwrap_or_default() } else { bt.new.clone() };
                            let Some(d) = list.get(*n) else { continue };
                            if hover {
                                round_fill(mem, r, px(8.0), HOT);
                            }
                            let icon_r = RECT { left: r.left + px(10.0), right: r.left + px(42.0), ..r };
                            text_at(mem, glyphs::BLUETOOTH, icon_r, f.icon, if d.connected { ACCENT } else { TEXT }, DT_CENTER);
                            let sub = match (paired, d.connected) {
                                (false, _) => "Not paired",
                                (true, true) => "Connected",
                                (true, false) => "Paired",
                            };
                            two_lines(r, &d.name, sub, if d.connected { ACCENT } else { TEXT }, if hover { 110 } else { 12 });
                            if hover {
                                let label = match (paired, d.audio, d.connected) {
                                    (false, _, _) => "Pair",
                                    (true, true, true) => "Disconnect",
                                    (true, true, false) => "Connect",
                                    _ => "Settings",
                                };
                                action(r, label);
                            }
                        }
                        Item::Output(n) => {
                            let outs = crate::mixer::OUTPUTS.lock().ok().and_then(|o| o.clone()).unwrap_or_default();
                            let Some(o) = outs.get(*n) else { continue };
                            if hover {
                                round_fill(mem, r, px(8.0), HOT);
                            }
                            let (cx, cy) = icon_at(&r);
                            let color = if o.default { ACCENT } else { TEXT };
                            crate::sysicons::speaker(mem, cx, cy, 20.0 * s, Some(if o.default { 1.0 } else { 0.0 }), false, color, LINE);
                            two_lines(r, &o.name, if o.default { "Playing here" } else { "" }, color, if hover && !o.default { 150 } else { 76 });
                            // `>` opens the output's page (its apps); the rest
                            // of the row makes it the default.
                            let open = RECT { left: r.right - px(40.0), ..r };
                            if hot(Hit::Open(i)) {
                                round_fill(mem, RECT { left: open.left + px(2.0), top: open.top + px(4.0), right: open.right - px(2.0), bottom: open.bottom - px(4.0) }, px(8.0), HOT);
                            }
                            text_at(mem, glyphs::CARET_RIGHT, open, f.caret, TEXT, DT_CENTER);
                            let rest = RECT { right: open.left, ..r };
                            if o.default {
                                text_at(mem, glyphs::CHECK, RECT { left: rest.right - px(36.0), right: rest.right - px(4.0), ..rest }, f.caret, ACCENT, DT_CENTER);
                            } else if hover {
                                action(rest, "Use this");
                            }
                        }
                        Item::DeviceVolume => {
                            let Some(d) = device.as_ref() else { continue };
                            let r = &card(r, s);
                            let card_hot = hot(Hit::DevMute) || hot(Hit::DevVolume);
                            round_fill(mem, *r, px(10.0), if card_hot { CARD_HOT } else { PANEL_BG });
                            let mute = RECT { left: r.left + px(6.0), right: r.left + px(42.0), ..*r };
                            if hot(Hit::DevMute) {
                                round_fill(mem, RECT { top: r.top + px(4.0), bottom: r.bottom - px(4.0), ..mute }, px(8.0), HOT);
                            }
                            let (cx, cy) = ((mute.left + mute.right) as f32 / 2.0, (mute.top + mute.bottom) as f32 / 2.0);
                            crate::sysicons::speaker(mem, cx, cy, 20.0 * s, d.volume, d.muted, if d.muted { DIM } else { TEXT }, LINE);
                            let track = RECT { left: r.left + px(52.0), right: r.right - px(18.0), ..*r };
                            match d.volume {
                                Some(v) => slider(mem, track, v, s, if d.muted { DIM } else { ACCENT }),
                                None => text_at(mem, "No volume control", track, f.small, DIM, DT_LEFT),
                            }
                        }
                        Item::MakeDefault => {
                            if hot(Hit::MakeDefault) {
                                round_fill(mem, r, px(8.0), HOT);
                            }
                            text_at(mem, glyphs::CHECK, RECT { left: r.left + px(6.0), right: r.left + px(42.0), ..r }, f.caret, ACCENT, DT_CENTER);
                            text_at(mem, "Make this the default output", RECT { left: r.left + px(52.0), right: r.right - px(12.0), ..r }, f.body, ACCENT, DT_LEFT);
                        }
                        Item::App(n) => {
                            let Some(a) = device.as_ref().and_then(|d| d.apps.get(*n)) else { continue };
                            let r = &card(r, s);
                            let row_hot = [Hit::AppMute(*n), Hit::AppVolume(*n), Hit::PlayOn(*n)].iter().any(|h| hot(*h));
                            round_fill(mem, *r, px(10.0), if row_hot { CARD_HOT } else { PANEL_BG });
                            // Icon (click to mute), dimmed when silent or muted.
                            let icon_box = RECT { left: r.left + px(6.0), top: r.top + px(8.0), right: r.left + px(42.0), bottom: r.bottom - px(8.0) };
                            if hot(Hit::AppMute(*n)) {
                                round_fill(mem, icon_box, px(8.0), ROW_SEL);
                            }
                            let isz = px(24.0);
                            let (ix, iy) = ((icon_box.left + icon_box.right) / 2 - isz / 2, (icon_box.top + icon_box.bottom) / 2 - isz / 2);
                            match q.app_icons.get(&a.key).and_then(|i| i.as_ref()) {
                                Some(icon) => crate::icons::draw(mem, icon.bmp, icon.size, ix, iy, isz),
                                None => text_at(mem, if a.key == "system" { glyphs::SPEAKER_HIGH } else { glyphs::MUSIC_NOTE }, icon_box, f.icon, TEXT, DT_CENTER),
                            }
                            if a.muted {
                                // A small muted speaker on the icon's corner.
                                let b = RECT { left: icon_box.right - px(16.0), top: icon_box.bottom - px(16.0), right: icon_box.right + px(2.0), bottom: icon_box.bottom + px(2.0) };
                                round_fill(mem, b, px(9.0), BG);
                                text_at(mem, glyphs::SPEAKER_SLASH, b, f.small, ACCENT, DT_CENTER);
                            }
                            let mid = r.top + px(30.0);
                            let name_color = if a.active { TEXT } else { DIM };
                            let name_r = RECT { left: r.left + px(52.0), top: r.top + px(4.0), right: r.right - px(124.0), bottom: mid };
                            text_at(mem, &a.name, name_r, f.body, name_color, DT_LEFT | DT_END_ELLIPSIS);
                            // Play on: where it plays when it's been sent somewhere.
                            let po = RECT { left: r.right - px(118.0), top: r.top + px(4.0), right: r.right - px(6.0), bottom: mid };
                            if a.key != "system" {
                                if hot(Hit::PlayOn(*n)) {
                                    round_fill(mem, po, px(8.0), ROW_SEL);
                                }
                                let outs = crate::mixer::OUTPUTS.lock().ok().and_then(|o| o.clone()).unwrap_or_default();
                                let routed = a.routed_to.as_ref().and_then(|t| outs.iter().find(|o| &o.id == t)).map(|o| o.name.clone());
                                let text_r = RECT { right: po.right - px(22.0), ..po };
                                text_at(mem, routed.as_deref().unwrap_or("Play on"), text_r, f.small, if routed.is_some() { ACCENT } else { DIM }, DT_RIGHT | DT_END_ELLIPSIS);
                                text_at(mem, glyphs::CARET_DOWN, RECT { left: po.right - px(22.0), ..po }, f.caret, if routed.is_some() { ACCENT } else { DIM }, DT_CENTER);
                            }
                            let track = RECT { left: r.left + px(52.0), top: mid, right: r.right - px(18.0), bottom: r.bottom - px(4.0) };
                            slider(mem, track, a.volume, s, if a.muted { DIM } else { ACCENT });
                            // The live level, a thin bar under the slider.
                            let ty = (track.top + track.bottom) / 2 + px(10.0);
                            let level = if a.muted { 0.0 } else { (a.peak * a.volume).clamp(0.0, 1.0) };
                            let lw = ((track.right - track.left) as f32 * level) as i32;
                            if lw > 0 {
                                round_fill(mem, RECT { left: track.left, top: ty, right: track.left + lw, bottom: ty + px(2.0).max(1) }, px(2.0), if a.active { TEXT } else { DIM });
                            }
                        }
                        Item::Access(n) => {
                            if hover {
                                round_fill(mem, r, px(8.0), HOT);
                            }
                            let (glyph, label) = ACCESS_ROWS[*n];
                            text_at(mem, glyph, RECT { left: r.left + px(6.0), right: r.left + px(40.0), ..r }, f.icon, ACCENT, DT_CENTER);
                            text_at(mem, label, RECT { left: r.left + px(48.0), right: r.right - px(36.0), ..r }, f.body, TEXT, DT_LEFT);
                            text_at(mem, glyphs::CARET_RIGHT, RECT { left: r.right - px(32.0), ..r }, f.caret, DIM, DT_CENTER);
                        }
                    }
                }
                if let Some(l) = g.link {
                    if hot(Hit::Link) {
                        round_fill(mem, l, px(8.0), HOT);
                    }
                    // A note on what's happening replaces the link meanwhile.
                    let note = if matches!(q.page, Page::WiFi | Page::Sound | Page::Device) { q.message.clone() } else { bt.note.clone() };
                    let label = match (note, q.page) {
                        (Some(m), _) => m,
                        (None, Page::WiFi) => "More Wi-Fi settings".into(),
                        (None, Page::Sound) => "Volume mixer".into(),
                        (None, Page::Device) => "More sound settings".into(),
                        (None, _) => "More Bluetooth settings".into(),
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
            crate::sysicons::battery(mem, bx, by, 20.0 * s, pct, plugged, q.status.saver, TEXT);
            text_at(mem, &format!("{pct}%"), RECT { left: icon.right + px(4.0), ..r }, f.body, TEXT, DT_LEFT);
        }
        if hot(Hit::Gear) {
            round_fill(mem, g.gear, px(8.0), HOT);
        }
        text_at(mem, glyphs::GEAR_SIX, g.gear, f.icon, TEXT, DT_CENTER);

        // The level just set, in a bubble over the knob (like Windows').
        if let Some((which, value)) = q.bubble {
            let track = match which {
                Slider::Brightness => g.bright_track,
                Slider::Volume => (q.page == Page::Main).then_some(g.vol_track),
                other => g.tracks.iter().find(|(t, _)| *t == other).map(|(_, r)| *r),
            };
            if let Some(track) = track {
                let kx = track.left + ((track.right - track.left) as f32 * value) as i32;
                let ty = (track.top + track.bottom) / 2;
                let (bw, bh) = (px(44.0), px(26.0));
                let left = (kx - bw / 2).clamp(px(4.0), g.w - bw - px(4.0));
                let bottom = ty - px(12.0);
                let b = RECT { left, top: bottom - bh, right: left + bw, bottom };
                round_fill(mem, RECT { left: b.left - 1, top: b.top - 1, right: b.right + 1, bottom: b.bottom + 1 }, px(8.0) + 1, LINE);
                round_fill(mem, b, px(8.0), BG);
                text_at(mem, &format!("{}", (value * 100.0).round() as i32), b, f.body, TEXT, DT_CENTER);
            }
        }

        drop(shapes);
        let _ = BitBlt(hdc, 0, 0, g.w, g.h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
    });
    let _ = EndPaint(hwnd, &ps);
}
