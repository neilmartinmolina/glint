// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Desktop widgets: clock & calendar, weather, system stats and now
//! playing. Each is a small card on the wallpaper, kept behind every
//! window, that you can drag anywhere (Glint remembers where).

use std::cell::RefCell;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::glyphs;
use crate::config::Config;
use crate::icons::{self, Icon};
use crate::media::{self, Command, Now};
use crate::search::{ACCENT, BG, DIM, LINE, ROW_SEL, TEXT};
use crate::sysinfo::{self, Sampler, Stats};
use crate::text::{self, Sky};
use crate::weather::{self, State};
use crate::status;

const WM_WEATHER: u32 = WM_APP + 20;
const TIMER_TICK: usize = 1;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Clock,
    Weather,
    System,
    Media,
}

const KINDS: [Kind; 4] = [Kind::Clock, Kind::Weather, Kind::System, Kind::Media];

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Clock => "clock",
            Kind::Weather => "weather",
            Kind::System => "system",
            Kind::Media => "media",
        }
    }
    /// Size at 100%.
    fn size(self) -> (f32, f32) {
        match self {
            Kind::Clock => (300.0, 156.0),
            Kind::Weather => (300.0, 168.0),
            Kind::System => (300.0, 184.0),
            Kind::Media => (300.0, 112.0),
        }
    }
    fn enabled(self, c: &Config) -> bool {
        c.widgets
            && match self {
                Kind::Clock => c.widget_clock,
                Kind::Weather => c.widget_weather,
                Kind::System => c.widget_system,
                Kind::Media => c.widget_media,
            }
    }
}

struct Fonts {
    huge: HFONT,
    big: HFONT,
    title: HFONT,
    body: HFONT,
    small: HFONT,
    icon: HFONT,
    icon_fill: HFONT,
}

struct Widgets {
    windows: Vec<(Kind, HWND)>,
    sampler: Sampler,
    stats: Stats,
    now: Option<Now>,
    cover: Option<Icon>,
    cover_bytes: Option<Vec<u8>>,
    fonts: Option<(f32, Fonts)>,
    config: Option<Config>,
    /// The minute the clock widget last showed.
    minute: u16,
    /// A maximized or full-screen window hides the desktop: no work.
    covered: bool,
}

thread_local! {
    static W: RefCell<Option<Widgets>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Widgets) -> R) -> Option<R> {
    W.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.as_mut().map(f)))
}

pub fn create(hinst: HINSTANCE) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintWidget"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let mut windows = Vec::new();
        for (i, kind) in KINDS.iter().enumerate() {
            let Ok(h) = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("GlintWidget"),
                w!("Glint widget"),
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
                continue;
            };
            SetWindowLongPtrW(h, GWLP_USERDATA, i as isize);
            let dark: u32 = 1;
            let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const u32).cast(), 4);
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
            let border = LINE;
            let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, (&border as *const COLORREF).cast(), 4);
            windows.push((*kind, h));
        }
        W.with(|c| {
            *c.borrow_mut() = Some(Widgets {
                windows,
                sampler: Sampler::default(),
                stats: Stats::default(),
                now: None,
                cover: None,
                cover_bytes: None,
                fonts: None,
                config: None,
                minute: u16::MAX,
                covered: false,
            })
        });
    }
}

/// Shows, hides and places the widgets for these settings.
pub fn set_config(c: &Config) {
    let Some(windows) = with(|w| {
        w.config = Some(c.clone());
        w.windows.clone()
    }) else {
        return;
    };
    if let Some((_, first)) = windows.first() {
        weather::configure(&c.weather_city, c.weather_fahrenheit, *first, WM_WEATHER);
    }
    let scale = crate::layout::primary_scale();
    let px = |v: f32| (v * scale).round() as i32;
    let m = crate::layout::primary_monitor_rect();
    // Unplaced widgets stack down the right side, in order.
    let mut y = m.top + px(24.0);
    for (kind, h) in windows {
        let (w, hgt) = kind.size();
        let (w, hgt) = (px(w), px(hgt));
        unsafe {
            if !kind.enabled(c) {
                let _ = ShowWindow(h, SW_HIDE);
                continue;
            }
            let pos = c.widget_pos.iter().find(|(n, _)| n == kind.name()).map(|(_, p)| *p);
            let (x, top) = match pos {
                Some(p) => p,
                None => {
                    let p = (m.right - w - px(24.0), y);
                    y += hgt + px(14.0);
                    p
                }
            };
            let _ = SetWindowPos(h, Some(HWND_BOTTOM), x, top, w, hgt, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
    media_changed();
    schedule();
}

/// Sets the next tick: every 2.5 s while the stats widget is up (its
/// readings move), otherwise just when the clock's minute turns. No timer
/// at all with every widget off.
fn schedule() {
    let Some((first, cfg)) = with(|w| (w.windows.first().map(|(_, h)| *h), w.config.clone())) else { return };
    let (Some(first), Some(c)) = (first, cfg) else { return };
    let any = KINDS.iter().any(|k| k.enabled(&c));
    unsafe {
        if !any {
            let _ = KillTimer(Some(first), TIMER_TICK);
            return;
        }
        let ms = if Kind::System.enabled(&c) {
            2500
        } else {
            let t = windows::Win32::System::SystemInformation::GetLocalTime();
            (60 - t.wSecond as u32) * 1000 - (t.wMilliseconds as u32).min(999) + 20
        };
        SetTimer(Some(first), TIMER_TICK, ms, None);
    }
}

fn hwnd_of(kind: Kind) -> Option<HWND> {
    with(|w| w.windows.iter().find(|(k, _)| *k == kind).map(|(_, h)| *h)).flatten()
}

fn repaint(kind: Kind) {
    if let Some(h) = hwnd_of(kind) {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
    }
}

/// Whether a maximized or full-screen window on the main screen hides the
/// desktop (and so the widgets).
fn desktop_covered() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) == primary
            && (IsZoomed(fg).as_bool() || crate::layout::is_fullscreen(fg))
    }
}

/// What's playing changed (the dock passes the media thread's notice on).
pub fn media_changed() {
    let now = media::now();
    let scale = crate::layout::primary_scale();
    let on = with(|w| {
        let bytes = now.as_ref().and_then(|n| n.art.clone());
        if bytes != w.cover_bytes {
            w.cover = bytes.as_ref().and_then(|b| media::decode_cover(b, (80.0 * scale) as i32));
            w.cover_bytes = bytes;
        }
        w.now = now;
        w.config.as_ref().is_some_and(|c| Kind::Media.enabled(c))
    });
    if on == Some(true) {
        repaint(Kind::Media);
    }
}

fn kind_of(hwnd: HWND) -> Kind {
    let i = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as usize;
    KINDS.get(i).copied().unwrap_or(Kind::Clock)
}

fn repaint_all() {
    for (_, h) in with(|w| w.windows.clone()).unwrap_or_default() {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
    }
}

/// The stats widget's pace, or the clock's minute. Nothing while covered.
fn tick() {
    schedule();
    let covered = desktop_covered();
    let Some((was_covered, cfg)) = with(|w| (std::mem::replace(&mut w.covered, covered), w.config.clone())) else { return };
    let Some(c) = cfg else { return };
    if covered {
        return;
    }
    if Kind::System.enabled(&c) {
        let stats = with(|w| w.sampler.sample());
        with(|w| {
            if let Some(s) = stats {
                w.stats = s;
            }
        });
        repaint(Kind::System);
    }
    let minute = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wMinute;
    if with(|w| std::mem::replace(&mut w.minute, minute)) != Some(minute) {
        repaint(Kind::Clock);
    }
    if was_covered {
        repaint_all();
    }
}

/// The media widget's control buttons (prev, play, next), in client pixels.
fn media_buttons(s: f32) -> [RECT; 3] {
    let px = |v: f32| (v * s).round() as i32;
    let top = px(112.0 - 16.0 - 30.0);
    let left = px(16.0 + 80.0 + 12.0);
    [0, 1, 2].map(|i| RECT { left: left + i * px(36.0), top, right: left + i * px(36.0) + px(32.0), bottom: top + px(30.0) })
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // Stay on the wallpaper, behind every window.
        WM_WINDOWPOSCHANGING => {
            let pos = &mut *(lp.0 as *mut WINDOWPOS);
            pos.hwndInsertAfter = HWND_BOTTOM;
            pos.flags &= !SWP_NOZORDER;
            LRESULT(0)
        }
        // Drag anywhere to move, except on the music buttons.
        WM_NCHITTEST => {
            let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut pt);
            if kind_of(hwnd) == Kind::Media {
                let s = GetDpiForWindow(hwnd) as f32 / 96.0;
                let inside = |r: &RECT| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
                if media_buttons(s).iter().any(inside) {
                    return LRESULT(HTCLIENT as isize);
                }
            }
            LRESULT(HTCAPTION as isize)
        }
        WM_LBUTTONUP => {
            let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
            let s = GetDpiForWindow(hwnd) as f32 / 96.0;
            let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
            let b = media_buttons(s);
            if inside(&b[0]) {
                media::send(Command::Previous);
            } else if inside(&b[1]) {
                media::send(Command::PlayPause);
            } else if inside(&b[2]) {
                media::send(Command::Next);
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            // Remember where it was dropped.
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            crate::save_setting(&format!("widget_pos_{}", kind_of(hwnd).name()), &format!("{},{}", r.left, r.top));
            LRESULT(0)
        }
        WM_TIMER => {
            tick();
            LRESULT(0)
        }
        WM_WEATHER => {
            repaint_all();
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

// --- Painting ------------------------------------------------------------------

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
        huge: font(56.0, 300, w!("Segoe UI")),
        big: font(42.0, 300, w!("Segoe UI")),
        title: font(14.0, 600, w!("Segoe UI")),
        body: font(13.0, 400, w!("Segoe UI")),
        small: font(12.0, 400, w!("Segoe UI")),
        icon: crate::gfx::icon_font(-((16.5 * s).round() as i32), crate::gfx::Weight::Regular),
        icon_fill: crate::gfx::icon_font(-((16.5 * s).round() as i32), crate::gfx::Weight::Fill),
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

unsafe fn ellipse(dc: HDC, cx: i32, cy: i32, rx: i32, ry: i32, color: COLORREF) {
    crate::gfx::ellipse(dc, RECT { left: cx - rx, top: cy - ry, right: cx + rx, bottom: cy + ry }, color);
}

unsafe fn line(dc: HDC, pts: &[POINT], width: i32, color: COLORREF) {
    crate::gfx::lines(dc, pts, width.max(1) as f32, color);
}

unsafe fn text(dc: HDC, s: &str, mut r: RECT, font: HFONT, color: COLORREF, flags: DRAW_TEXT_FORMAT) {
    SelectObject(dc, font.into());
    SetTextColor(dc, color);
    let mut w: Vec<u16> = s.encode_utf16().collect();
    crate::util::draw_text(dc, &mut w, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

const CLOUD: COLORREF = COLORREF(205 | (202 << 8) | (198 << 16));
const RAIN: COLORREF = COLORREF(230 | (175 << 8) | (120 << 16));

/// A small weather picture in a `size`-pixel square at (x, y).
unsafe fn sky(dc: HDC, x: i32, y: i32, size: i32, kind: Sky) {
    let u = size as f32 / 48.0;
    let p = |a: f32, b: f32| POINT { x: x + (a * u) as i32, y: y + (b * u) as i32 };
    let sun = |cx: f32, cy: f32, r: f32| {
        for i in 0..8 {
            let a = std::f32::consts::FRAC_PI_4 * i as f32;
            let (c, s) = (a.cos(), a.sin());
            line(dc, &[p(cx + c * (r + 4.0), cy + s * (r + 4.0)), p(cx + c * (r + 8.0), cy + s * (r + 8.0))], (2.5 * u) as i32, ACCENT);
        }
        ellipse(dc, x + (cx * u) as i32, y + (cy * u) as i32, (r * u) as i32, (r * u) as i32, ACCENT);
    };
    let cloud = |dx: f32, dy: f32, color: COLORREF| {
        ellipse(dc, x + ((20.0 + dx) * u) as i32, y + ((26.0 + dy) * u) as i32, (10.0 * u) as i32, (9.0 * u) as i32, color);
        ellipse(dc, x + ((29.0 + dx) * u) as i32, y + ((21.0 + dy) * u) as i32, (11.0 * u) as i32, (11.0 * u) as i32, color);
        ellipse(dc, x + ((36.0 + dx) * u) as i32, y + ((28.0 + dy) * u) as i32, (8.0 * u) as i32, (7.0 * u) as i32, color);
        round_fill(dc, RECT { left: x + ((12.0 + dx) * u) as i32, top: y + ((26.0 + dy) * u) as i32, right: x + ((42.0 + dx) * u) as i32, bottom: y + ((35.0 + dy) * u) as i32 }, (9.0 * u) as i32, color);
    };
    match kind {
        Sky::Clear => sun(24.0, 24.0, 9.0),
        Sky::PartlyCloudy => {
            sun(17.0, 17.0, 7.0);
            cloud(3.0, 4.0, CLOUD);
        }
        Sky::Cloudy => cloud(0.0, 0.0, CLOUD),
        Sky::Fog => {
            for (i, w) in [(0.0, 30.0), (1.0, 24.0), (2.0, 30.0)] {
                line(dc, &[p(24.0 - w / 2.0, 16.0 + i * 8.0), p(24.0 + w / 2.0, 16.0 + i * 8.0)], (3.0 * u) as i32, CLOUD);
            }
        }
        Sky::Rain => {
            cloud(0.0, -4.0, CLOUD);
            for dx in [16.0, 24.0, 32.0] {
                line(dc, &[p(dx, 36.0), p(dx - 3.0, 44.0)], (2.5 * u) as i32, RAIN);
            }
        }
        Sky::Snow => {
            cloud(0.0, -4.0, CLOUD);
            for (dx, dy) in [(16.0, 39.0), (24.0, 43.0), (32.0, 39.0)] {
                ellipse(dc, x + (dx * u) as i32, y + (dy * u) as i32, (2.2 * u) as i32, (2.2 * u) as i32, TEXT);
            }
        }
        Sky::Storm => {
            cloud(0.0, -4.0, CLOUD);
            line(dc, &[p(26.0, 33.0), p(21.0, 40.0), p(27.0, 40.0), p(22.0, 47.0)], (2.5 * u) as i32, ACCENT);
        }
    }
}

fn degrees(v: f64) -> String {
    format!("{}\u{00B0}", v.round() as i64)
}

/// Short weekday name for a date.
fn weekday_short(year: i32, month: u32, day: u32) -> String {
    let names = status::weekday_names();
    names.get(text::weekday(year, month, day) as usize).cloned().unwrap_or_default()
}

/// The date `n` days after (y, m, d).
fn add_days(mut y: i32, mut m: u32, mut d: u32, n: u32) -> (i32, u32, u32) {
    for _ in 0..n {
        d += 1;
        if d > text::days_in_month(y, m) {
            d = 1;
            (y, m) = text::add_months(y, m, 1);
        }
    }
    (y, m, d)
}

unsafe fn bar(dc: HDC, r: RECT, frac: f32, s: f32) {
    let radius = (6.0 * s) as i32;
    round_fill(dc, r, radius, LINE);
    let right = r.left + ((r.right - r.left) as f32 * frac.clamp(0.0, 1.0)) as i32;
    if right > r.left + radius / 2 {
        round_fill(dc, RECT { right, ..r }, radius, if frac > 0.9 { COLORREF(80 | (90 << 8) | (230 << 16)) } else { ACCENT });
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let s = GetDpiForWindow(hwnd) as f32 / 96.0;
    let px = |v: f32| (v * s).round() as i32;
    let kind = kind_of(hwnd);
    let need = with(|w| w.fonts.as_ref().is_none_or(|(fs, _)| *fs != s)).unwrap_or(false);
    if need {
        let f = make_fonts(s);
        if let Some(Some((_, old))) = with(|w| w.fonts.replace((s, f))) {
            for h in [old.huge, old.big, old.title, old.body, old.small, old.icon, old.icon_fill] {
                let _ = DeleteObject(h.into());
            }
        }
    }
    W.with(|cell| {
        let Ok(w) = cell.try_borrow() else { return };
        let Some(w) = w.as_ref() else { return };
        let Some((_, f)) = w.fonts.as_ref() else { return };
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, rc.right.max(1), rc.bottom.max(1));
        let old = SelectObject(mem, bmp.into());
        SetBkMode(mem, TRANSPARENT);
        fill(mem, rc, BG);
        let shapes = crate::gfx::batch(mem);
        let pad = px(16.0);
        let inner = RECT { left: pad, top: pad, right: rc.right - pad, bottom: rc.bottom - pad };

        match kind {
            Kind::Clock => {
                let time = status::clock_time();
                text(mem, &time, RECT { bottom: inner.top + px(64.0), ..inner }, f.huge, TEXT, DT_LEFT);
                text(mem, &status::long_date(), RECT { top: inner.top + px(64.0), bottom: inner.top + px(84.0), ..inner }, f.body, DIM, DT_LEFT);
                // This week ahead: today and the next six days.
                let (y, m, d) = status::today();
                let cw = (inner.right - inner.left) / 7;
                let row_top = inner.bottom - px(40.0);
                for i in 0..7 {
                    let (yy, mm, dd) = add_days(y, m, d, i);
                    let left = inner.left + i as i32 * cw;
                    let cell = RECT { left, top: row_top, right: left + cw, bottom: inner.bottom };
                    text(mem, &weekday_short(yy, mm, dd), RECT { bottom: row_top + px(16.0), ..cell }, f.small, DIM, DT_CENTER);
                    let num = RECT { top: row_top + px(16.0), ..cell };
                    if i == 0 {
                        let dsz = px(24.0);
                        let cx = (cell.left + cell.right) / 2;
                        let cy = (num.top + num.bottom) / 2;
                        ellipse(mem, cx, cy, dsz / 2, dsz / 2, ACCENT);
                    }
                    text(mem, &dd.to_string(), num, f.body, if i == 0 { BG } else { TEXT }, DT_CENTER);
                }
            }
            Kind::Weather => match weather::state() {
                State::Ready(wx) => {
                    let (desc, kind) = text::weather_code(wx.code);
                    text(mem, &wx.place, RECT { bottom: inner.top + px(18.0), ..inner }, f.small, DIM, DT_LEFT);
                    let temp_r = RECT { top: inner.top + px(18.0), bottom: inner.top + px(70.0), right: inner.left + px(120.0), ..inner };
                    text(mem, &degrees(wx.temp), temp_r, f.big, TEXT, DT_LEFT);
                    sky(mem, inner.left + px(112.0), inner.top + px(20.0), px(48.0), kind);
                    let desc_r = RECT { left: inner.left + px(172.0), top: inner.top + px(24.0), right: inner.right, bottom: inner.top + px(44.0) };
                    text(mem, desc, desc_r, f.title, TEXT, DT_LEFT);
                    if let Some(today) = wx.days.first() {
                        let hl = RECT { top: desc_r.bottom, bottom: desc_r.bottom + px(18.0), ..desc_r };
                        text(mem, &format!("H {}  L {}", degrees(today.high), degrees(today.low)), hl, f.small, DIM, DT_LEFT);
                    }
                    // The next four days.
                    let (y, m, d) = status::today();
                    let row_top = inner.bottom - px(60.0);
                    let cw = (inner.right - inner.left) / 4;
                    for (i, day) in wx.days.iter().skip(1).take(4).enumerate() {
                        let (yy, mm, dd) = add_days(y, m, d, i as u32 + 1);
                        let left = inner.left + i as i32 * cw;
                        let cell = RECT { left, top: row_top, right: left + cw, bottom: inner.bottom };
                        text(mem, &weekday_short(yy, mm, dd), RECT { bottom: row_top + px(16.0), ..cell }, f.small, DIM, DT_CENTER);
                        let icon = px(24.0);
                        sky(mem, (cell.left + cell.right) / 2 - icon / 2, row_top + px(16.0), icon, text::weather_code(day.code).1);
                        text(mem, &format!("{} {}", degrees(day.high), degrees(day.low)), RECT { top: inner.bottom - px(18.0), ..cell }, f.small, TEXT, DT_CENTER);
                    }
                }
                other => {
                    let msg = match other {
                        State::NoCity => "Set your city in Glint settings \u{203A} Weather".to_string(),
                        State::Loading => "Getting the weather\u{2026}".to_string(),
                        State::Failed(m) => m,
                        State::Ready(_) => String::new(),
                    };
                    text(mem, "Weather", RECT { bottom: inner.top + px(22.0), ..inner }, f.title, TEXT, DT_LEFT);
                    sky(mem, inner.left, inner.top + px(34.0), px(56.0), Sky::PartlyCloudy);
                    let r = RECT { left: inner.left + px(68.0), top: inner.top + px(40.0), right: inner.right, bottom: inner.top + px(80.0) };
                    text(mem, &msg, r, f.body, DIM, DT_LEFT);
                }
            },
            Kind::System => {
                let st = &w.stats;
                let row = |i: i32| inner.top + i * px(38.0);
                let rows: [(&str, String, Option<f32>); 3] = [
                    ("CPU", format!("{:.0}%", st.cpu), Some(st.cpu / 100.0)),
                    (
                        "Memory",
                        format!("{} of {}", sysinfo::bytes(st.mem_used), sysinfo::bytes(st.mem_total)),
                        Some(if st.mem_total > 0 { st.mem_used as f32 / st.mem_total as f32 } else { 0.0 }),
                    ),
                    (
                        "Disk (C:)",
                        format!("{} of {}", sysinfo::bytes(st.disk_used), sysinfo::bytes(st.disk_total)),
                        Some(if st.disk_total > 0 { st.disk_used as f32 / st.disk_total as f32 } else { 0.0 }),
                    ),
                ];
                for (i, (label, value, frac)) in rows.iter().enumerate() {
                    let top = row(i as i32);
                    let line_r = RECT { top, bottom: top + px(18.0), ..inner };
                    text(mem, label, line_r, f.body, TEXT, DT_LEFT);
                    text(mem, value, line_r, f.small, DIM, DT_RIGHT);
                    if let Some(fr) = frac {
                        bar(mem, RECT { top: top + px(22.0), bottom: top + px(28.0), ..inner }, *fr, s);
                    }
                }
                let top = row(3);
                let line_r = RECT { top, bottom: top + px(18.0), ..inner };
                text(mem, "Network", line_r, f.body, TEXT, DT_LEFT);
                text(mem, &format!("\u{2193} {}   \u{2191} {}", sysinfo::rate(st.down), sysinfo::rate(st.up)), line_r, f.small, DIM, DT_RIGHT);
            }
            Kind::Media => {
                let art = RECT { left: inner.left, top: inner.top, right: inner.left + px(80.0), bottom: inner.top + px(80.0) };
                match (&w.now, &w.cover) {
                    (Some(_), Some(c)) => icons::draw_rounded(mem, c.bmp, c.size, art, px(12.0), BG),
                    _ => {
                        round_fill(mem, art, px(12.0), ROW_SEL);
                        text(mem, glyphs::MUSIC_NOTE, art, f.icon, ACCENT, DT_CENTER);
                    }
                }
                let tx = RECT { left: art.right + px(12.0), top: inner.top, right: inner.right, bottom: inner.top + px(20.0) };
                match &w.now {
                    Some(n) => {
                        let title = if n.title.is_empty() { "Playing" } else { &n.title };
                        text(mem, title, tx, f.title, TEXT, DT_LEFT);
                        text(mem, &n.artist, RECT { top: tx.bottom, bottom: tx.bottom + px(18.0), ..tx }, f.small, DIM, DT_LEFT);
                        let b = media_buttons(s);
                        for (r, g) in b.iter().zip([glyphs::SKIP_BACK, if n.playing { glyphs::PAUSE } else { glyphs::PLAY }, glyphs::SKIP_FORWARD]) {
                            round_fill(mem, *r, px(10.0), ROW_SEL);
                            text(mem, g, *r, f.icon_fill, TEXT, DT_CENTER);
                        }
                    }
                    None => {
                        text(mem, "Nothing playing", tx, f.title, DIM, DT_LEFT);
                        text(mem, "Music and videos show up here", RECT { top: tx.bottom, bottom: tx.bottom + px(18.0), ..tx }, f.small, DIM, DT_LEFT);
                    }
                }
            }
        }

        drop(shapes);
        let _ = BitBlt(hdc, 0, 0, rc.right, rc.bottom, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
    });
    let _ = EndPaint(hwnd, &ps);
}
