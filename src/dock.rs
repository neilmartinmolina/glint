// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! The dock: a centered bar at the bottom of the main screen with the
//! start button, pinned and open apps, and what's playing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::glyphs;
use crate::config::{ClockLayout, Config};
use crate::icons::{self, Icon};
use crate::media::{self, Command, Now};
use crate::search::{Act, ACCENT, BG, DIM, LINE, ROW_SEL, TEXT};
use crate::status::{self, Net, Status};
use crate::flyouts::{self, Kind};
use crate::{layout, tray, util};

pub const WM_DOCK_MEDIA: u32 = WM_APP + 10;
/// Volume, network or power changed (from `status::watch`).
const WM_DOCK_STATUS: u32 = WM_APP + 11;
/// The app in front went full screen or back (from the zoom watcher).
const WM_DOCK_ZOOM: u32 = WM_APP + 12;
/// The mixer changed an app's volume (text in `mixer::LAST_ADJUST`).
const WM_DOCK_APPVOL: u32 = WM_APP + 13;

const TIMER_REFRESH: usize = 1;
const TIMER_SLOW: usize = 2;
const TIMER_ANIM: usize = 3;
const TIMER_PEEK: usize = 4;
const TIMER_ZOOM: usize = 5;
const TIMER_CHEVRON: usize = 6;
// Shell hook codes (WPARAM of the SHELLHOOK message).
const SH_DESTROYED: u32 = 2;
const SH_ACTIVATED: u32 = 4;
const SH_RUDE_ACTIVATED: u32 = 0x8004;
const SH_FLASH: u32 = 0x8006;
const TIMER_CLOCK: usize = 7;
const TIMER_STATUS: usize = 8;
const TIMER_LAYOUT: usize = 9;
const TIMER_MAGNIFY: usize = 10;
const TIMER_REPAIR: usize = 11;
/// A safety net: windows are tracked through events, but re-read them now
/// and then in case one was missed.
const SAFETY_REFRESH_MS: u32 = 30_000;
/// How long the ^ takes to turn over.
const CHEVRON_MS: f32 = 180.0;

/// How long the slide in or out takes.
const SLIDE: Duration = Duration::from_millis(220);

// Sizes at 100% scale.
// Sizes at 100% (before the dock size and width settings). The dock's
// height is the icon plus the padding setting above and below it.
const MARGIN: f32 = 8.0;
const ICON: f32 = 34.0;
/// The hover highlight reaches this far past the icon.
const HOVER_PAD: f32 = 5.0;
/// One app's slot, side to side, at the compact width.
const SLOT: f32 = 46.0;
const SEP_W: f32 = 13.0;
const MEDIA_W: f32 = 250.0;
const BUTTON: f32 = 32.0;
const TRAY_W: f32 = 34.0;
/// Each icon in the status pill, and the pill's padding on each side.
const PILL_ICON: f32 = 32.0;
/// Space between the pill's icons.
const PILL_GAP: f32 = 6.0;
const PILL_PAD: f32 = 8.0;
/// Between ^, the pill and the clock (no separators there).
const GROUP_GAP: f32 = 4.0;
const CLOCK_W_STACKED: f32 = 100.0;
const CLOCK_W_LINE: f32 = 140.0;
/// How big an icon grows right under the pointer (magnify on hover),
/// limited by the space above it.
const MAG_MAX: f32 = 1.4;
/// Smooth resizing: how long the dock takes to settle.
const LAYOUT_MS: f32 = 220.0;
/// The date under (or over) the time: softer than the time, easy to read.
const DATE: COLORREF = COLORREF(200 | (196 << 8) | (190 << 16));
/// Unlit Wi-Fi bars: dim, but visible on the dock.
const UNLIT: COLORREF = COLORREF(88 | (84 << 8) | (80 << 16));

/// How a dock app is opened when it has no window.
#[derive(Clone, Debug)]
enum Launch {
    Exe(PathBuf),
    Shell(String),
}

#[derive(Clone, Debug)]
struct AppItem {
    /// Matches windows to the item: an exe path or "aumid:<id>", lowercase.
    key: String,
    name: String,
    launch: Option<Launch>,
    /// What to show its icon from (an exe path or shell:AppsFolder\…).
    icon_target: String,
    /// Most recent first.
    windows: Vec<HWND>,
    pinned: bool,
    /// How it's written in `pinned =`.
    pin_value: String,
    /// Other names for the same app: its program's path for an app-id item,
    /// "aumid:<id>" for a program the Start menu knows by an id, or
    /// "root:<folder>\\" for apps that move between version folders.
    also: Vec<String>,
}

impl AppItem {
    /// Whether this item is the app `ident` (a key-style identity).
    fn is(&self, ident: &str) -> bool {
        self.key == ident
            || self.also.iter().any(|a| a == ident || (a.starts_with("root:") && ident.starts_with(&a[5..]) && ident.ends_with(".exe")))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Spot {
    Start,
    App(usize),
    Art,
    Prev,
    Play,
    Next,
    Tray,
    /// Wi-Fi (0), sound (1) or battery (2) in the pill: each has its own
    /// label; a click anywhere on the pill opens quick settings.
    Status(u8),
    Clock,
}

#[derive(Default, Clone)]
struct Geometry {
    width: i32,
    height: i32,
    /// Where app icons' tops sit (the padding).
    icon_top: i32,
    /// How many separators belong to the left side (start | apps).
    left_seps: usize,
    start: RECT,
    apps: Vec<RECT>,
    seps: Vec<i32>,
    art: Option<RECT>,
    text: Option<RECT>,
    prev: Option<RECT>,
    play: Option<RECT>,
    next: Option<RECT>,
    tray: RECT,
    status: Option<RECT>,
    clock: RECT,
}

struct Fonts {
    title: HFONT,
    small: HFONT,
    icon: HFONT,
    icon_fill: HFONT,
    logo: HFONT,
    pill: HFONT,
    label: HFONT,
    clock: HFONT,
    clock_time: HFONT,
    clock_date: HFONT,
}

impl Fonts {
    fn all(&self) -> [HFONT; 10] {
        [self.title, self.small, self.icon, self.icon_fill, self.logo, self.pill, self.label, self.clock, self.clock_time, self.clock_date]
    }
}

/// Smooth resizing: where things were when the dock's contents changed.
struct LayoutAnim {
    start: Instant,
    from_width: i32,
    /// Each app's slot left edge before, by key. Apps not here grow in.
    from: HashMap<String, i32>,
}

impl LayoutAnim {
    fn t(&self) -> f32 {
        let t = (self.start.elapsed().as_secs_f32() * 1000.0 / LAYOUT_MS).min(1.0);
        1.0 - (1.0 - t).powi(3)
    }
}

fn lerp(a: i32, b: i32, t: f32) -> i32 {
    a + ((b - a) as f32 * t).round() as i32
}

struct Dock {
    hwnd: HWND,
    label: HWND,
    label_text: String,
    /// Where an app-volume label goes (screen x of the icon's centre, dock top).
    appvol_at: (i32, i32),
    items: Vec<AppItem>,
    /// Order running (unpinned) apps first appeared in, so they don't jump.
    running_order: Vec<String>,
    icons: HashMap<String, Option<Icon>>,
    /// The same icons at magnified size (only while magnify is on).
    icons_big: HashMap<String, Option<Icon>>,
    names: HashMap<String, String>,
    now: Option<Now>,
    art: Option<Icon>,
    art_bytes: Option<Vec<u8>>,
    /// The cover's colour (0x00BBGGRR), when it has one.
    art_tint: Option<u32>,
    hover: Option<Spot>,
    tracking: bool,
    scale: f32,
    fonts: Option<Fonts>,
    enabled: bool,
    hidden_for_fullscreen: bool,
    /// The app in front is maximized: the dock slides out of its way.
    autohidden: bool,
    /// Mouse at the bottom edge while auto-hidden: show it anyway.
    peek: bool,
    anim: Option<Anim>,
    status: Status,
    drag: Option<Drag>,
    config: Option<Config>,
    /// The ^: 0 points up (closed), 1 points down (open), animated between.
    chevron: f32,
    chevron_anim: Option<(f32, f32, Instant)>,
    /// Each window's app ID, looked up once (asking costs a COM call).
    app_ids: HashMap<isize, Option<String>>,
    /// Windows asking for attention (HSHELL_FLASH) until they're activated.
    flashing: Vec<HWND>,
    layout_anim: Option<LayoutAnim>,
    /// The pointer's x over the dock, for magnify on hover.
    mouse_x: Option<i32>,
    /// How far magnify is in: 0 (off) to 1, eased in and out.
    magnify: f32,
}

/// An app icon being dragged along the dock.
#[derive(Clone, Copy)]
struct Drag {
    index: usize,
    start_x: i32,
    x: i32,
    y: i32,
    active: bool,
}

#[derive(Clone, Copy)]
struct Anim {
    from: i32,
    to: i32,
    start: Instant,
}

thread_local! {
    static DOCK: RefCell<Option<Dock>> = const { RefCell::new(None) };
    static HOOKS: RefCell<Vec<HWINEVENTHOOK>> = const { RefCell::new(Vec::new()) };
    /// The "SHELLHOOK" message the shell sends the dock.
    static SHELL_MSG: Cell<u32> = const { Cell::new(0) };
    /// The zoom watcher thread's hook on the app in front's moves.
    static LOC_HOOK: Cell<HWINEVENTHOOK> = const { Cell::new(HWINEVENTHOOK(std::ptr::null_mut())) };
}

/// Whether the app in front is full screen, as last seen (shared with the
/// zoom watcher thread).
static ZOOMED: AtomicBool = AtomicBool::new(false);
static ZOOM_TARGET: AtomicIsize = AtomicIsize::new(0);
/// The dock window, for other threads.
static DOCK_HWND: AtomicIsize = AtomicIsize::new(0);

/// From any thread: re-read the open windows (the Start menu list is ready).
pub fn refresh_from_any_thread() {
    let h = DOCK_HWND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_DOCK_ZOOM, WPARAM(0), LPARAM(0));
        }
    }
}

fn with<R>(f: impl FnOnce(&mut Dock) -> R) -> Option<R> {
    DOCK.with(|d| d.try_borrow_mut().ok().and_then(|mut d| d.as_mut().map(f)))
}

/// Space to keep free at the bottom of the main screen for a dock of
/// this size.
pub fn reserve(c: &Config) -> i32 {
    ((ICON + 2.0 * c.dock_padding as f32 + 2.0 * MARGIN) * layout::primary_scale() * c.dock_size).round() as i32
}

pub fn set_config(cfg: Config) {
    let same = with(|d| {
        // Nothing the dock shows changed, and the pinned apps are already
        // in this order (a drop it has drawn already): no rebuild.
        let pins = d.items.iter().filter(|i| i.pinned).map(|i| i.pin_value.to_lowercase());
        let same = d.config.as_ref().is_some_and(|old| old.same_dock(&cfg))
            && pins.eq(cfg.pinned.iter().map(|p| p.to_lowercase()));
        // A helper pinned by an older Glint (Steam's steamwebhelper.exe):
        // swap it for its program once this settle is over.
        if cfg.pinned.iter().any(|p| layout::helper_owner_on_disk(&util::expand(p)).is_some()) {
            unsafe {
                SetTimer(Some(d.hwnd), TIMER_REPAIR, 100, None);
            }
        }
        d.config = Some(cfg);
        same
    })
    .unwrap_or(false);
    if !same {
        refresh();
    }
}

pub fn create(hinst: HINSTANCE) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(dock_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("GlintDock"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let lc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(label_proc),
            hInstance: hinst,
            lpszClassName: w!("GlintLabel"),
            ..Default::default()
        };
        RegisterClassExW(&lc);
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let Ok(hwnd) =
            CreateWindowExW(ex, w!("GlintDock"), w!("Glint dock"), WS_POPUP, 0, 0, 100, 60, None, None, Some(hinst), None)
        else {
            util::log("couldn't create the dock");
            return;
        };
        let label = CreateWindowExW(
            ex | WS_EX_TRANSPARENT,
            w!("GlintLabel"),
            w!(""),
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
        for h in [hwnd, label] {
            style_window(h);
        }
        DOCK.with(|d| {
            *d.borrow_mut() = Some(Dock {
                hwnd,
                label,
                label_text: String::new(),
                appvol_at: (0, 0),
                items: Vec::new(),
                running_order: Vec::new(),
                icons: HashMap::new(),
                icons_big: HashMap::new(),
                names: HashMap::new(),
                now: None,
                art: None,
                art_bytes: None,
                art_tint: None,
                hover: None,
                tracking: false,
                scale: 0.0,
                fonts: None,
                enabled: false,
                hidden_for_fullscreen: false,
                autohidden: false,
                peek: false,
                anim: None,
                status: Status::empty(),
                drag: None,
                config: None,
                chevron: 0.0,
                chevron_anim: None,
                app_ids: HashMap::new(),
                flashing: Vec::new(),
                layout_anim: None,
                mouse_x: None,
                magnify: 0.0,
            })
        });
        // Watch windows opening, closing, minimizing and taking focus.
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        HOOKS.with(|hooks| {
            for (a, b) in ranges {
                let h = SetWinEventHook(a, b, None, Some(on_win_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
                hooks.borrow_mut().push(h);
            }
        });
        media::start(hwnd, WM_DOCK_MEDIA);
        status::watch(hwnd, WM_DOCK_STATUS);
        update_status();
        // The shell's own notices: a window asking for attention (flash).
        SHELL_MSG.with(|m| m.set(RegisterWindowMessageW(w!("SHELLHOOK"))));
        let _ = RegisterShellHookWindow(hwnd);
        start_zoom_watch(hwnd);
        DOCK_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        crate::apps::on_first_ready(refresh_from_any_thread);
    }
}

unsafe fn style_window(h: HWND) {
    let dark: u32 = 1;
    let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const u32).cast(), 4);
    let round = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
    let border = LINE;
    let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, (&border as *const COLORREF).cast(), 4);
}

/// Turns the dock on (takeover) or off.
pub fn set_enabled(on: bool) {
    let hwnd = with(|d| {
        d.enabled = on;
        d.hwnd
    });
    let Some(hwnd) = hwnd else { return };
    unsafe {
        if on {
            SetTimer(Some(hwnd), TIMER_SLOW, SAFETY_REFRESH_MS, None);
            SetTimer(Some(hwnd), TIMER_CLOCK, ms_to_next_minute(), None);
            refresh();
        } else {
            for t in [TIMER_SLOW, TIMER_PEEK, TIMER_ZOOM, TIMER_CLOCK] {
                let _ = KillTimer(Some(hwnd), t);
            }
            crate::frames::stop_all(hwnd);
            with(|d| d.anim = None);
            let _ = ShowWindow(hwnd, SW_HIDE);
            hide_label();
        }
    }
}

/// Opens or closes Glint's start menu above the start button (or in the
/// middle of the screen when the dock is off).
pub fn toggle_start() {
    if crate::search::is_visible() {
        crate::search::hide();
        return;
    }
    let on = with(|d| d.enabled && !d.hidden_for_fullscreen).unwrap_or(false);
    crate::search::show_at(if on { start_anchor() } else { None });
    // An auto-hidden dock comes up with its start menu.
    popups_changed();
}

/// Opens the start menu as Glint's greeting when it starts.
pub fn greet() {
    if crate::search::is_visible() {
        return;
    }
    let on = with(|d| d.enabled && !d.hidden_for_fullscreen).unwrap_or(false);
    crate::search::show_greeting(if on { start_anchor() } else { None });
    popups_changed();
}

/// A popup (start menu, tray) opened or closed: show or tuck the dock.
pub fn popups_changed() {
    if let Some(hwnd) = with(|d| d.hwnd) {
        place(hwnd);
        turn_chevron(hwnd);
    }
}

/// Whether the ^ stands for something open (its popup or one of its panels).
fn tray_open() -> bool {
    tray::popup_visible()
        || (!flyouts::is_quick_page() && matches!(flyouts::visible_kind(), Some(Kind::Network | Kind::Sound | Kind::Battery)))
}

/// Whether quick settings (or one of its pages) is open over the pill.
fn pill_open() -> bool {
    crate::quick::visible() || flyouts::is_quick_page()
}

fn popups_visible() -> bool {
    crate::search::is_visible() || tray::popup_visible() || flyouts::visible() || crate::quick::visible()
}

/// Starts turning the ^ toward where it should point.
fn turn_chevron(hwnd: HWND) {
    let target = if tray_open() { 1.0 } else { 0.0 };
    let start = with(|d| {
        let now = d.chevron;
        let heading = d.chevron_anim.map(|(_, to, _)| to).unwrap_or(now);
        if (heading - target).abs() < f32::EPSILON {
            return false;
        }
        d.chevron_anim = Some((now, target, Instant::now()));
        true
    })
    .unwrap_or(false);
    if start {
        crate::frames::start(hwnd, TIMER_CHEVRON);
    }
}

fn chevron_tick(hwnd: HWND) {
    let done = with(|d| {
        let Some((from, to, t0)) = d.chevron_anim else { return true };
        let t = (t0.elapsed().as_secs_f32() * 1000.0 / CHEVRON_MS).min(1.0);
        // Ease out: quick start, gentle landing.
        let e = 1.0 - (1.0 - t).powi(3);
        d.chevron = from + (to - from) * e;
        if t >= 1.0 {
            d.chevron = to;
            d.chevron_anim = None;
        }
        t >= 1.0
    })
    .unwrap_or(true);
    unsafe {
        if done {
            crate::frames::stop(hwnd, TIMER_CHEVRON);
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// The ^ in `r`, turned `turn` of the way over (0 up, 1 down).
unsafe fn draw_chevron(dc: HDC, r: RECT, turn: f32, scale: f32, color: COLORREF) {
    let (cx, cy) = ((r.left + r.right) as f32 / 2.0, (r.top + r.bottom) as f32 / 2.0);
    let (w, h) = (6.0 * scale, 3.1 * scale);
    let a = turn * std::f32::consts::PI;
    let (sin, cos) = a.sin_cos();
    let pts: Vec<(f32, f32)> = [(-w, h), (0.0, -h), (w, h)]
        .iter()
        .map(|&(x, y)| (cx + x * cos - y * sin, cy + x * sin + y * cos))
        .collect();
    crate::gfx::lines_f(dc, &pts, 2.0 * scale, color);
}

/// The point the start menu hangs from: above the start button.
fn start_anchor() -> Option<(i32, i32)> {
    // Measured from where the dock sits when shown, even if it's tucked away.
    with(|d| {
        let g = geometry(d);
        let (x, shown, _, _) = positions(g.width, g.height, d.scale);
        let cx = x + (g.start.left + g.start.right) / 2;
        (cx, shown - (MARGIN * d.scale) as i32)
    })
}

/// Milliseconds until the clock's minute turns over.
fn ms_to_next_minute() -> u32 {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (60 - t.wSecond as u32) * 1000 - (t.wMilliseconds as u32).min(999) + 20
}

/// Notices the app in front going full screen or back (a game starting,
/// F11 in a browser), on a thread of its own: it follows the foreground
/// window and watches only that app's moves, so neither a flood of events
/// nor a polling timer reaches the dock. The dock hears only of a change.
fn start_zoom_watch(dock: HWND) {
    ZOOM_TARGET.store(dock.0 as isize, Ordering::Relaxed);
    std::thread::spawn(|| unsafe {
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_zoom_event), 0, 0, flags);
        follow_foreground();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    });
}

/// (Zoom watcher thread.) Moves the move-watch to the app now in front.
unsafe fn follow_foreground() {
    let fg = GetForegroundWindow();
    let old = LOC_HOOK.with(|h| h.replace(HWINEVENTHOOK::default()));
    if !old.is_invalid() {
        let _ = UnhookWinEvent(old);
    }
    let mut pid = 0u32;
    if !fg.is_invalid() {
        GetWindowThreadProcessId(fg, Some(&mut pid));
    }
    if pid != 0 && pid != std::process::id() {
        let h = SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(on_zoom_event), pid, 0, WINEVENT_OUTOFCONTEXT);
        LOC_HOOK.with(|c| c.set(h));
    }
    check_zoom(fg);
}

fn check_zoom(fg: HWND) {
    let full = front_state(fg).0;
    if ZOOMED.swap(full, Ordering::Relaxed) != full {
        let dock = ZOOM_TARGET.load(Ordering::Relaxed);
        unsafe {
            let _ = PostMessageW(Some(HWND(dock as *mut _)), WM_DOCK_ZOOM, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn on_zoom_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    if event == EVENT_SYSTEM_FOREGROUND {
        follow_foreground();
        return;
    }
    if id_object != OBJID_WINDOW.0 || id_child != 0 {
        return;
    }
    let fg = GetForegroundWindow();
    if hwnd == fg {
        check_zoom(fg);
    }
}

unsafe extern "system" fn on_win_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _: u32,
    _: u32,
) {
    // Only whole top-level windows matter.
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.is_invalid() {
        return;
    }
    if event != EVENT_SYSTEM_FOREGROUND && GetAncestor(hwnd, GA_ROOT) != hwnd {
        return;
    }
    // Tooltips, menus and other apps' popups show and hide all the time and
    // never change the dock: only a window the dock lists, or one that could
    // become a dock window, is worth a refresh.
    if !worth_refresh(event, hwnd) {
        if event == EVENT_SYSTEM_FOREGROUND {
            // Focus moved between listed windows: just light up the new one.
            repaint();
        }
        return;
    }
    if let Some((h, on)) = with(|d| (d.hwnd, d.enabled)) {
        if on {
            // Coalesce bursts of events into one refresh.
            SetTimer(Some(h), TIMER_REFRESH, 80, None);
        }
    }
}

thread_local! {
    /// The windows the last refresh listed (as numbers), to tell which
    /// events concern the dock.
    static LISTED: RefCell<std::collections::HashSet<isize>> = RefCell::new(std::collections::HashSet::new());
}

/// Whether a window event could change what the dock shows.
unsafe fn worth_refresh(event: u32, hwnd: HWND) -> bool {
    let listed = LISTED.with(|l| l.borrow().contains(&(hwnd.0 as isize)));
    if listed {
        // Something the dock shows closed, hid, minimized or came back. On
        // focus it's already listed: a repaint is enough.
        return event != EVENT_SYSTEM_FOREGROUND;
    }
    match event {
        // Gone or hidden, and the dock never showed it: nothing changes.
        EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED => false,
        // Showing up or taking focus: only if it looks like an app window.
        _ => looks_like_app_window(hwnd),
    }
}

/// A cheap first look (the full rules are in `layout::app_windows`): a
/// visible top-level window that isn't a tool window, or says it's an app.
unsafe fn looks_like_app_window(hwnd: HWND) -> bool {
    if !IsWindowVisible(hwnd).as_bool() {
        return false;
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_APPWINDOW.0 != 0 {
        return true;
    }
    let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
    ex & WS_EX_TOOLWINDOW.0 == 0 && !owned
}

// --- Building the item list ----------------------------------------------

fn display_name(target: &str, cache: &mut HashMap<String, String>) -> String {
    if let Some(n) = cache.get(target) {
        return n.clone();
    }
    if let Some(desc) = file_description(target) {
        cache.insert(target.to_string(), desc.clone());
        return desc;
    }
    let name = unsafe {
        use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx};
        use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
        SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(target), None::<&IBindCtx>)
            .ok()
            .and_then(|item| item.GetDisplayName(SIGDN_NORMALDISPLAY).ok())
            .and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            })
    }
    .map(|n| n.trim_end_matches(".exe").to_string())
    .unwrap_or_else(|| {
        std::path::Path::new(target).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    });
    cache.insert(target.to_string(), name.clone());
    name
}

/// An exe's own name for itself ("Google Chrome" for chrome.exe).
pub fn file_description(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    if !path.to_lowercase().ends_with(".exe") {
        return None;
    }
    unsafe {
        let file = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()).ok()?;
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(data.as_ptr().cast(), w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() || len < 4 {
            return None;
        }
        let lang = *(ptr as *const u16);
        let cp = *(ptr as *const u16).add(1);
        let key = HSTRING::from(format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"));
        if !VerQueryValueW(data.as_ptr().cast(), &key, &mut ptr, &mut len).as_bool() || len == 0 {
            return None;
        }
        let text = std::slice::from_raw_parts(ptr as *const u16, len as usize);
        let s = util::from_wide(text).trim().to_string();
        (!s.is_empty() && s.len() < 60).then_some(s)
    }
}

/// Whether settings say never to show this program (or app id) in the dock.
fn hidden(cfg: &Config, exe: &str, aumid: Option<&str>) -> bool {
    if cfg.dock_hidden.is_empty() {
        return false;
    }
    let file = exe.rsplit('\\').next().unwrap_or(exe);
    cfg.dock_hidden.iter().any(|h| h == exe || h == file || aumid.is_some_and(|a| a == h))
}

fn pinned_items(cfg: &Config, names: &mut HashMap<String, String>) -> Vec<AppItem> {
    let mut out = Vec::new();
    for p in &cfg.pinned {
        let lower = p.to_lowercase();
        let (path, name) = match lower.as_str() {
            "dungaw" => (cfg.dungaw.clone(), Some("Dungaw".to_string())),
            "pane" => (cfg.pane.clone(), Some("Pane".to_string())),
            _ => (None, None),
        };
        if lower == "dungaw" || lower == "pane" {
            let Some(path) = path else { continue };
            let s = path.to_string_lossy().into_owned();
            out.push(AppItem {
                key: s.to_lowercase(),
                name: name.unwrap_or_default(),
                launch: Some(Launch::Exe(path)),
                icon_target: s,
                windows: Vec::new(),
                pinned: true,
                pin_value: p.clone(),
                also: Vec::new(),
            });
        } else if let Some(id) = p.strip_prefix(r"shell:AppsFolder\").or_else(|| p.strip_prefix(r"shell:appsfolder\")) {
            let entry = crate::apps::by_id(id);
            let mut also = Vec::new();
            if let Some(exe) = entry.as_ref().and_then(|a| a.exe.clone()) {
                // Update.exe-style launchers: windows come from version folders beside it.
                if let Some(dir) = std::path::Path::new(&exe).parent() {
                    also.push(format!("root:{}\\", dir.to_string_lossy()));
                }
                also.push(exe);
            }
            out.push(AppItem {
                key: format!("aumid:{}", id.to_lowercase()),
                name: entry.map(|a| a.name).unwrap_or_else(|| display_name(p, names)),
                launch: Some(Launch::Shell(p.clone())),
                icon_target: p.clone(),
                windows: Vec::new(),
                pinned: true,
                pin_value: p.clone(),
                also,
            });
        } else {
            let path = PathBuf::from(util::expand(p));
            let key = path.to_string_lossy().to_lowercase();
            let entry = crate::apps::for_exe(&key).map(|(a, _)| a);
            out.push(AppItem {
                key,
                name: display_name(&path.to_string_lossy(), names),
                launch: Some(Launch::Exe(path.clone())),
                icon_target: path.to_string_lossy().into_owned(),
                windows: Vec::new(),
                pinned: true,
                pin_value: p.clone(),
                also: entry.map(|a| vec![format!("aumid:{}", a.id)]).unwrap_or_default(),
            });
        }
    }
    out
}

/// Rebuilds the item list from the pinned apps and the open windows, then
/// resizes and repaints. Also steps aside for full-screen apps.
pub fn refresh() {
    let Some((cfg, enabled, mut names, mut order, mut ids)) = with(|d| {
        (
            d.config.clone(),
            d.enabled,
            std::mem::take(&mut d.names),
            std::mem::take(&mut d.running_order),
            std::mem::take(&mut d.app_ids),
        )
    }) else {
        return;
    };
    let Some(cfg) = cfg else { return };
    if !enabled {
        with(|d| {
            d.names = names;
            d.running_order = order;
            d.app_ids = ids;
        });
        return;
    }
    let windows = layout::app_windows();
    ids.retain(|h, _| windows.iter().any(|w| w.hwnd.0 as isize == *h));
    LISTED.with(|l| *l.borrow_mut() = windows.iter().map(|w| w.hwnd.0 as isize).collect());

    let mut items = pinned_items(&cfg, &mut names);
    let mut running: Vec<AppItem> = Vec::new();
    crate::bgapps::note_windows(windows.iter().map(|w| w.exe.as_str()));
    for w in windows {
        let aumid = ids.entry(w.hwnd.0 as isize).or_insert_with(|| icons::window_app_id(w.hwnd).map(|a| a.to_lowercase())).clone();
        let frame_host = w.exe.ends_with("applicationframehost.exe");
        if hidden(&cfg, &w.exe, aumid.as_deref()) {
            continue;
        }
        // A window that names its app (a Chrome or Edge web app, a Store
        // app, an app with several programs) goes by that app when the Start
        // menu knows it, so each web app gets its own icon like on the
        // Windows taskbar. Otherwise it goes by its program.
        let entry = aumid.as_deref().filter(|_| crate::apps::ready()).and_then(crate::apps::by_id);
        // Web apps start through another program (chrome_proxy.exe): those
        // stay apart from the browser. An app whose entry is its own program
        // still joins the program's icon.
        let apart = entry.as_ref().is_some_and(|e| e.exe.as_deref().is_some_and(|x| x != w.exe));
        let entry = entry.filter(|_| apart || frame_host);
        let aumid_key = aumid.as_ref().map(|a| format!("aumid:{a}"));
        let found = items.iter_mut().chain(running.iter_mut()).find(|i| {
            if let Some(k) = &aumid_key {
                if i.is(k) {
                    return true;
                }
                if entry.is_some() {
                    return false;
                }
            }
            !frame_host && i.is(&w.exe)
        });
        if let Some(item) = found {
            item.windows.push(w.hwnd);
            continue;
        }
        let item = match (&aumid, frame_host, &entry) {
            // Store apps live inside ApplicationFrameHost: go by their app id.
            (Some(a), true, _) | (Some(a), false, Some(_)) => {
                let t = format!(r"shell:AppsFolder\{a}");
                let name = entry.as_ref().map(|e| e.name.clone()).unwrap_or_else(|| display_name(&t, &mut names));
                let also = if frame_host { Vec::new() } else { vec![w.exe.clone()] };
                AppItem { key: format!("aumid:{a}"), name, launch: Some(Launch::Shell(t.clone())), icon_target: t.clone(), windows: vec![w.hwnd], pinned: false, pin_value: t, also }
            }
            (_, true, _) => continue,
            _ => match crate::apps::for_exe(&w.exe) {
                // Apps that move to a new version folder each update are
                // kept by their Start menu entry, which doesn't move.
                Some((a, true)) => AppItem {
                    key: format!("aumid:{}", a.id),
                    name: a.name.clone(),
                    launch: Some(Launch::Shell(a.target.clone())),
                    icon_target: w.exe.clone(),
                    windows: vec![w.hwnd],
                    pinned: false,
                    pin_value: a.target.clone(),
                    also: vec![w.exe.clone()],
                },
                found => AppItem {
                    key: w.exe.clone(),
                    name: display_name(&w.exe, &mut names),
                    launch: Some(Launch::Exe(PathBuf::from(&w.exe))),
                    icon_target: w.exe.clone(),
                    windows: vec![w.hwnd],
                    pinned: false,
                    pin_value: w.exe.clone(),
                    also: found.map(|(a, _)| vec![format!("aumid:{}", a.id)]).unwrap_or_default(),
                },
            },
        };
        running.push(item);
    }
    // Keep running apps in the order they first showed up.
    order.retain(|k| running.iter().any(|r| &r.key == k));
    for r in &running {
        if !order.contains(&r.key) {
            order.push(r.key.clone());
        }
    }
    running.sort_by_key(|r| order.iter().position(|k| k == &r.key).unwrap_or(usize::MAX));
    items.extend(running);

    let scale = layout::primary_scale() * cfg.dock_size;
    let fg = unsafe { GetForegroundWindow() };
    let (mut fullscreen, maximized) = front_state(fg);
    // A game or video took the whole screen: give memory back while it
    // plays (Glint is out of sight anyway).
    if fullscreen && !ZOOMED.swap(fullscreen, Ordering::Relaxed) {
        util::log("full-screen app in front: trimming memory");
        util::trim_memory();
    }
    ZOOMED.store(fullscreen, Ordering::Relaxed);
    // "Hide for full-screen apps" off: the dock stays even over games.
    if !cfg.dock_autohide {
        fullscreen = false;
    }

    // Fonts and icons depend on the screen scale.
    let missing: Vec<String> = with(|d| {
        if d.scale != scale || d.fonts.is_none() {
            d.scale = scale;
            d.icons.clear();
            d.icons_big.clear();
            d.art = None;
            d.art_bytes = None;
            if let Some(old) = d.fonts.take() {
                for f in old.all() {
                    unsafe {
                        let _ = DeleteObject(f.into());
                    }
                }
            }
            d.fonts = Some(make_fonts(scale));
        }
        let big = cfg.dock_magnify;
        if !big {
            d.icons_big.clear();
        }
        items
            .iter()
            .map(|i| i.icon_target.clone())
            .filter(|t| !d.icons.contains_key(&t.to_lowercase()) || (big && !d.icons_big.contains_key(&t.to_lowercase())))
            .collect()
    })
    .unwrap_or_default();
    // Loading icons calls into the shell, which may run other messages:
    // do it without holding the dock's state.
    let size = (ICON * scale).round() as i32;
    let big_size = (ICON * MAG_MAX * scale).round() as i32;
    let big = cfg.dock_magnify;
    let loaded: Vec<(String, Option<Icon>, Option<Option<Icon>>)> = missing
        .into_iter()
        .map(|t| (t.to_lowercase(), icons::load(&t, size), big.then(|| icons::load(&t, big_size))))
        .collect();

    let Some(hwnd) = with(|d| {
        d.names = names;
        d.running_order = order;
        d.app_ids = ids;
        d.flashing.retain(|h| unsafe { IsWindow(Some(*h)).as_bool() });
        for (k, small, large) in loaded {
            d.icons.insert(k.clone(), small);
            if let Some(large) = large {
                d.icons_big.insert(k, large);
            }
        }
        // Let go of icons for apps that left the dock.
        d.icons.retain(|k, _| items.iter().any(|i| i.icon_target.to_lowercase() == *k));
        d.icons_big.retain(|k, _| items.iter().any(|i| i.icon_target.to_lowercase() == *k));
        // Where things are now, for smooth resizing.
        let before = geometry(d);
        let from = shown_lefts(d, &before);
        let mut wr = RECT::default();
        unsafe {
            let _ = GetWindowRect(d.hwnd, &mut wr);
        }
        d.items = items;
        begin_layout_anim(d, wr.right - wr.left, from);
        d.hidden_for_fullscreen = fullscreen;
        if d.autohidden != maximized {
            d.autohidden = maximized;
            d.peek = false;
        }
        d.hwnd
    }) else {
        return;
    };
    unsafe {
        // While auto-hidden, watch for the mouse at the bottom edge.
        if maximized {
            SetTimer(Some(hwnd), TIMER_PEEK, 100, None);
        } else {
            let _ = KillTimer(Some(hwnd), TIMER_PEEK);
        }
    }
    update_media(false);
    place(hwnd);
}

/// Re-reads volume and battery, and the network if it changed.
fn update_status() {
    let Some(last) = with(|d| d.status.clone()) else { return };
    let s = status::read(false, Some(&last));
    with(|d| d.status = s);
}

fn update_media(repaint: bool) {
    let now = media::now();
    let hwnd = with(|d| {
        let new_bytes = now.as_ref().and_then(|n| n.art.clone());
        if new_bytes != d.art_bytes {
            let size = (ICON * d.scale).round() as i32;
            let decoded = new_bytes.as_ref().and_then(|b| media::decode_cover_tint(b, size.max(1)));
            d.art_tint = decoded.as_ref().and_then(|(_, t)| *t);
            d.art = decoded.map(|(i, _)| i);
            d.art_bytes = new_bytes;
        }
        let shape_changed = d.now.is_some() != now.is_some();
        d.now = now.clone();
        (d.hwnd, shape_changed)
    });
    if let Some((hwnd, shape_changed)) = hwnd {
        if shape_changed {
            place(hwnd);
        } else if repaint {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }
}

/// Whether the app in front is full screen (a game, a full-screen video) on
/// the main screen. The second value (maximized) is no longer used to hide
/// the dock: maximized browsers and file managers keep it.
fn front_state(fg: HWND) -> (bool, bool) {
    unsafe {
        if fg.is_invalid() {
            return (false, false);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return (false, false);
        }
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) != primary {
            return (false, false);
        }
        // Maximized windows stop above the dock (the work area keeps its
        // room), so only a window covering the whole screen counts.
        (layout::is_fullscreen(fg), false)
    }
}

/// Where the dock sits when shown and when tucked away below the screen.
fn positions(width: i32, h: i32, scale: f32) -> (i32, i32, i32, i32) {
    let m = layout::primary_monitor_rect();
    let x = m.left + ((m.right - m.left) - width) / 2;
    let shown = m.bottom - h - (MARGIN * scale).round() as i32;
    (x, shown, m.bottom + 2, h)
}

/// Sizes the dock to its contents, centers it, and slides it in or out.
fn place(hwnd: HWND) {
    let popups_open = popups_visible();
    let Some((width, height, scale, want, anim)) = with(|d| {
        let want = d.enabled && !d.hidden_for_fullscreen && (!d.autohidden || d.peek || popups_open);
        let g = geometry(d);
        // Mid-resize: the width it has reached so far.
        let width = d.layout_anim.as_ref().map(|a| lerp(a.from_width, g.width, a.t())).unwrap_or(g.width);
        (width, g.height, d.scale, want, d.anim)
    }) else {
        return;
    };
    unsafe {
        let (x, shown, hidden, h) = positions(width, height, scale);
        let visible = IsWindowVisible(hwnd).as_bool();
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let current = if visible { r.top } else { hidden };
        let target = if want { shown } else { hidden };
        if !want {
            hide_label();
        }
        if !visible && !want {
            return;
        }
        let moving_there = anim.is_some_and(|a| a.to == target);
        if current == target && anim.is_none() {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, current, width, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        } else {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, current, width, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            if !moving_there {
                with(|d| d.anim = Some(Anim { from: current, to: target, start: Instant::now() }));
                crate::frames::start(hwnd, TIMER_ANIM);
            }
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// One frame of the slide (ease-out).
fn animate(hwnd: HWND) {
    let Some(anim) = with(|d| d.anim).flatten() else {
        crate::frames::stop(hwnd, TIMER_ANIM);
        return;
    };
    let t = (anim.start.elapsed().as_secs_f32() / SLIDE.as_secs_f32()).min(1.0);
    let ease = 1.0 - (1.0 - t).powi(3);
    let y = anim.from + ((anim.to - anim.from) as f32 * ease).round() as i32;
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), r.left, y, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE);
        if t >= 1.0 {
            crate::frames::stop(hwnd, TIMER_ANIM);
            with(|d| d.anim = None);
            if anim.to > anim.from {
                // Slid out: hide for real.
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

/// While auto-hidden: the mouse at the bottom edge brings the dock up, and
/// moving away from it lets it slide back down.
fn peek_tick(hwnd: HWND) {
    let Some((peek, width, height, scale)) = with(|d| {
        let g = geometry(d);
        (d.peek, g.width, g.height, d.scale)
    }) else {
        return;
    };
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let m = layout::primary_monitor_rect();
        let (x, shown, _, _) = positions(width, height, scale);
        let slack = (24.0 * scale) as i32;
        let want = if peek {
            let near = pt.x >= x - slack && pt.x <= x + width + slack && pt.y >= shown - slack && pt.y <= m.bottom;
            near || popups_visible()
        } else {
            pt.y >= m.bottom - 2 && pt.x >= m.left && pt.x < m.right
        };
        if want != peek {
            with(|d| d.peek = want);
            place(hwnd);
        }
    }
}

fn geometry(d: &Dock) -> Geometry {
    let s = d.scale.max(0.5);
    let px = |v: f32| (v * s).round() as i32;
    let c = d.config.as_ref();
    let pad = c.map_or(15, |c| c.dock_padding) as f32;
    // Wider docks space everything out side to side.
    let k = c.map_or(1.3, |c| c.dock_width);
    let mut g = Geometry::default();
    let h = px(ICON + 2.0 * pad);
    let hov = px(ICON + 2.0 * HOVER_PAD).min(h - px(2.0));
    let top = (h - hov) / 2;
    g.height = h;
    g.icon_top = (h - px(ICON)) / 2;
    let slot = px(SLOT * k);
    let sep = px(SEP_W * k);
    let box_at = |x: i32, w: i32| RECT { left: x, top, right: x + w, bottom: top + hov };
    // The padding at the ends too: from the dock's edge to the first icon.
    let end = px((pad - (SLOT * k - ICON) / 2.0).max(4.0));
    let mut x = end;
    g.start = box_at(x, slot);
    x += slot;
    g.seps.push(x + sep / 2);
    x += sep;
    for _ in &d.items {
        g.apps.push(box_at(x, slot));
        x += slot;
    }
    g.left_seps = g.seps.len();
    let show_media = c.is_none_or(|c| c.dock_media);
    if d.now.is_some() && show_media {
        g.seps.push(x + sep / 2);
        x += sep;
        let art = px(ICON);
        let art_top = (h - art) / 2;
        g.art = Some(RECT { left: x + px(3.0), top: art_top, right: x + px(3.0) + art, bottom: art_top + art });
        let btn = px(BUTTON);
        let btn_top = (h - btn) / 2;
        let media_end = x + px(MEDIA_W * k.sqrt());
        let next = RECT { left: media_end - btn, top: btn_top, right: media_end, bottom: btn_top + btn };
        let play = RECT { left: next.left - btn, top: btn_top, right: next.left, bottom: btn_top + btn };
        let prev = RECT { left: play.left - btn, top: btn_top, right: play.left, bottom: btn_top + btn };
        g.text = Some(RECT { left: x + px(3.0) + art + px(10.0), top: 0, right: prev.left - px(4.0), bottom: h });
        g.prev = Some(prev);
        g.play = Some(play);
        g.next = Some(next);
        x = media_end;
    }
    // ^, the status pill and the clock: one group, one separator before it.
    g.seps.push(x + sep / 2);
    x += sep;
    let gap = px(GROUP_GAP * k);
    g.tray = box_at(x, px(TRAY_W * k));
    x = g.tray.right;
    if c.is_none_or(|c| c.status_pill) {
        x += gap;
        let n = if d.status.battery.is_some() { 3.0 } else { 2.0 };
        let pill = box_at(x, px(2.0 * PILL_PAD + n * PILL_ICON + (n - 1.0) * PILL_GAP));
        x = pill.right;
        g.status = Some(pill);
    }
    x += gap;
    let stacked = c.is_none_or(|c| c.clock_layout != ClockLayout::OneLine);
    g.clock = box_at(x, px(if stacked { CLOCK_W_STACKED } else { CLOCK_W_LINE }));
    x = g.clock.right;
    g.width = x + end;
    g
}

/// Moves everything right of the apps by `dx` (mid-resize, the right end
/// stays put against the dock's edge while the apps slide).
fn shift_right(g: &mut Geometry, dx: i32) {
    if dx == 0 {
        return;
    }
    let mv = |r: &mut RECT| {
        r.left += dx;
        r.right += dx;
    };
    for r in [&mut g.art, &mut g.text, &mut g.prev, &mut g.play, &mut g.next, &mut g.status].into_iter().flatten() {
        mv(r);
    }
    mv(&mut g.tray);
    mv(&mut g.clock);
    for x in g.seps.iter_mut().skip(g.left_seps) {
        *x += dx;
    }
}

/// Each app's slot left edge as shown right now (mid-animation or not).
fn shown_lefts(d: &Dock, g: &Geometry) -> HashMap<String, i32> {
    d.items
        .iter()
        .zip(&g.apps)
        .map(|(it, r)| {
            let x = match &d.layout_anim {
                Some(a) => a.from.get(&it.key).map(|f| lerp(*f, r.left, a.t())).unwrap_or(r.left),
                None => r.left,
            };
            (it.key.clone(), x)
        })
        .collect()
}

/// Starts smooth resizing after the items changed, from the old width and
/// slot positions. Returns whether anything moves.
fn begin_layout_anim(d: &mut Dock, from_width: i32, from: HashMap<String, i32>) -> bool {
    let on = d.enabled && d.config.as_ref().is_some_and(|c| c.dock_animate) && !util::reduced_motion() && unsafe { IsWindowVisible(d.hwnd).as_bool() };
    if !on || from_width <= 0 {
        return false;
    }
    let g = geometry(d);
    let moved = g.width != from_width || d.items.iter().zip(&g.apps).any(|(it, r)| from.get(&it.key) != Some(&r.left));
    if moved {
        d.layout_anim = Some(LayoutAnim { start: Instant::now(), from_width, from });
        crate::frames::start(d.hwnd, TIMER_LAYOUT);
    }
    moved
}

/// One frame of smooth resizing.
fn layout_tick(hwnd: HWND) {
    let done = with(|d| d.layout_anim.as_ref().is_none_or(|a| a.t() >= 1.0)).unwrap_or(true);
    if done {
        with(|d| d.layout_anim = None);
        crate::frames::stop(hwnd, TIMER_LAYOUT);
    }
    place(hwnd);
}

/// How big each app's icon is drawn: magnified near the pointer, growing in
/// when just added. (1.0 is normal.)
fn icon_scale(d: &Dock, g: &Geometry, i: usize, cx: i32) -> f32 {
    let mut m = 1.0;
    if let (Some(mx), true) = (d.mouse_x, d.magnify > 0.0) {
        let pad = d.config.as_ref().map_or(15, |c| c.dock_padding) as f32;
        // Grow up into the padding, never past the dock's edge.
        let max = MAG_MAX.min(1.0 + (pad - 2.0).max(0.0) / ICON);
        let slot = g.apps.first().map(|r| r.right - r.left).unwrap_or(1).max(1) as f32;
        let dist = (mx - cx).abs() as f32 / slot;
        let fall = (1.0 - (dist / 2.0).powi(2)).max(0.0);
        m += (max - 1.0) * fall * d.magnify;
    }
    if let (Some(a), Some(it)) = (&d.layout_anim, d.items.get(i)) {
        if !a.from.contains_key(&it.key) {
            m *= a.t().max(0.05);
        }
    }
    m
}

/// Eases magnify in or out (TIMER_MAGNIFY).
fn magnify_tick(hwnd: HWND) {
    let done = with(|d| {
        let want = if d.mouse_x.is_some() && d.config.as_ref().is_some_and(|c| c.dock_magnify) && d.drag.is_none() { 1.0 } else { 0.0 };
        let step = if util::reduced_motion() { 1.0 } else { 0.16 };
        d.magnify = if want > d.magnify { (d.magnify + step).min(1.0) } else { (d.magnify - step).max(0.0) };
        (d.magnify - want).abs() < f32::EPSILON
    })
    .unwrap_or(true);
    unsafe {
        if done {
            crate::frames::stop(hwnd, TIMER_MAGNIFY);
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn spot_at(d: &Dock, x: i32, y: i32) -> Option<Spot> {
    let g = geometry(d);
    let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    if inside(&g.start) {
        return Some(Spot::Start);
    }
    if let Some(i) = g.apps.iter().position(inside) {
        return Some(Spot::App(i));
    }
    for (r, spot) in [
        (g.art, Spot::Art),
        (g.text, Spot::Art),
        (g.prev, Spot::Prev),
        (g.play, Spot::Play),
        (g.next, Spot::Next),
        (Some(g.tray), Spot::Tray),
        (Some(g.clock), Spot::Clock),
    ] {
        if r.as_ref().is_some_and(inside) {
            return Some(spot);
        }
    }
    if let Some(p) = g.status.filter(inside) {
        let n = if d.status.battery.is_some() { 3 } else { 2 };
        // Half the gap counts for each neighbour: hovering never falls between icons.
        let half_gap = (PILL_GAP * d.scale / 2.0).round() as i32;
        let i = pill_slots(&p, d.scale, n).iter().position(|r| x < r.right + half_gap).unwrap_or(n - 1);
        return Some(Spot::Status(i as u8));
    }
    None
}

/// The pill's icon spots, side by side and centred in it.
fn pill_slots(pill: &RECT, scale: f32, n: usize) -> Vec<RECT> {
    let w = (PILL_ICON * scale).round() as i32;
    let gap = (PILL_GAP * scale).round() as i32;
    let total = w * n as i32 + gap * (n as i32 - 1);
    let left = (pill.left + pill.right - total) / 2;
    (0..n as i32).map(|i| RECT { left: left + i * (w + gap), right: left + i * (w + gap) + w, ..*pill }).collect()
}

// --- Clicks --------------------------------------------------------------

/// The parts of the dock that act on mouse press instead of release.
fn opens_on_press(spot: Spot) -> bool {
    matches!(spot, Spot::Start | Spot::Tray | Spot::Status(_) | Spot::Clock)
}

fn click(spot: Spot) {
    match spot {
        Spot::Start => toggle_start(),
        Spot::App(i) => {
            let Some(item) = with(|d| d.items.get(i).cloned()).flatten() else { return };
            crate::search::hide();
            let fg = unsafe { GetForegroundWindow() };
            if item.windows.is_empty() {
                launch(&item);
            } else if let Some(pos) = item.windows.iter().position(|w| *w == fg) {
                if item.windows.len() > 1 {
                    // Cycle through the app's windows.
                    let next = item.windows[(pos + 1) % item.windows.len()];
                    layout::bring_forward(next);
                } else {
                    unsafe {
                        let _ = ShowWindowAsync(fg, SW_MINIMIZE);
                    }
                }
            } else {
                layout::bring_forward(item.windows[0]);
            }
        }
        Spot::Prev => media::send(Command::Previous),
        Spot::Play => media::send(Command::PlayPause),
        Spot::Next => media::send(Command::Next),
        Spot::Art => open_player(),
        Spot::Tray => {
            let Some((anchor, scale)) = with(|d| {
                let g = geometry(d);
                let mut r = RECT::default();
                unsafe {
                    let _ = GetWindowRect(d.hwnd, &mut r);
                }
                let t = g.tray;
                ((r.left + (t.left + t.right) / 2, r.top - (MARGIN * d.scale) as i32), d.scale)
            }) else {
                return;
            };
            crate::search::hide();
            crate::quick::hide();
            if flyouts::visible() {
                // A Wi-Fi/sound/battery panel is open over ^: close it.
                flyouts::hide();
            } else {
                tray::toggle_popup(anchor, scale);
            }
            repaint();
        }
        Spot::Status(_) => {
            // Quick settings sits centred over the pill.
            let Some(anchor) = with(|d| {
                let g = geometry(d);
                let mut r = RECT::default();
                unsafe {
                    let _ = GetWindowRect(d.hwnd, &mut r);
                }
                // Centred over the Wi-Fi, sound and battery group.
                g.status.map(|p| (r.left + (p.left + p.right) / 2, r.top - (MARGIN * d.scale) as i32))
            })
            .flatten() else {
                return;
            };
            crate::search::hide();
            tray::hide_popup();
            hide_label();
            if flyouts::is_quick_page() {
                flyouts::hide();
            } else {
                if flyouts::visible() {
                    flyouts::hide();
                }
                crate::quick::toggle(anchor);
            }
            repaint();
        }
        Spot::Clock => {
            let Some(anchor) = with(|d| {
                let g = geometry(d);
                let mut r = RECT::default();
                unsafe {
                    let _ = GetWindowRect(d.hwnd, &mut r);
                }
                (r.left + (g.clock.left + g.clock.right) / 2, r.top - (MARGIN * d.scale) as i32)
            }) else {
                return;
            };
            crate::search::hide();
            tray::hide_popup();
            crate::quick::hide();
            flyouts::toggle(Kind::Calendar, anchor);
            repaint();
        }
    }
}

/// The latest volume / network / battery readings (for the tray popup).
pub fn status_snapshot() -> Status {
    with(|d| d.status.clone()).unwrap_or_else(|| status::read(false, None))
}

/// Volume changed from a panel: read it again and repaint.
pub fn status_changed() {
    let width = with(|d| geometry(d).width);
    update_status();
    // A battery coming or going changes the pill's width.
    if with(|d| geometry(d).width) != width {
        if let Some(h) = with(|d| d.hwnd) {
            place(h);
        }
    }
    repaint();
    tray::repaint_popup(true);
    crate::quick::status_changed();
}

/// Re-reads the open windows shortly (a preview closed one).
pub fn refresh_soon() {
    if let Some(hwnd) = with(|d| d.hwnd) {
        unsafe {
            SetTimer(Some(hwnd), TIMER_REFRESH, 400, None);
        }
    }
}

/// Previews for an open app under the pointer, or none.
fn preview_for(spot: Option<Spot>) {
    let target = with(|d| match spot {
        Some(Spot::App(i)) => d.items.get(i).filter(|it| !it.windows.is_empty()).map(|it| {
            let g = geometry(d);
            let r = g.apps.get(i).copied().unwrap_or_default();
            let mut wr = RECT::default();
            unsafe {
                let _ = GetWindowRect(d.hwnd, &mut wr);
            }
            (it.windows.clone(), wr.left + (r.left + r.right) / 2, wr.top, d.scale)
        }),
        _ => None,
    })
    .flatten();
    match target {
        Some((windows, cx, top, scale)) => crate::preview::hover(windows, cx, top, scale),
        None => crate::preview::unhover(),
    }
}

/// Called when an app adds, changes or removes a tray icon.
pub fn refresh_tray() {
    if let Some(hwnd) = with(|d| d.hwnd) {
        place(hwnd);
    }
}

fn launch(item: &AppItem) {
    match &item.launch {
        Some(Launch::Exe(p)) => {
            util::run(p, None);
        }
        Some(Launch::Shell(t)) => {
            util::shell_open(t);
        }
        None => {}
    }
}

/// Brings the playing app forward (or opens it).
fn open_player() {
    let Some((app_id, items)) = with(|d| (d.now.as_ref().map(|n| n.app_id.to_lowercase()), d.items.clone())) else {
        return;
    };
    let Some(app_id) = app_id else { return };
    let aumid_key = format!("aumid:{app_id}");
    let found = items.iter().find(|i| {
        !i.windows.is_empty() && (i.key == aumid_key || i.key.ends_with(&format!("\\{app_id}")))
    });
    match found {
        Some(i) => layout::bring_forward(i.windows[0]),
        None => {
            util::shell_open(&format!(r"shell:AppsFolder\{app_id}"));
        }
    }
}

const M_NEW: u32 = 1;
const M_PIN: u32 = 2;
const M_UNPIN: u32 = 3;
const M_CLOSE: u32 = 4;
const M_HIDE: u32 = 5;
/// Recent files: M_RECENT + n.
const M_RECENT: u32 = 100;
const M_START_SETTINGS: u32 = 10;
const M_START_WINDOWS: u32 = 11;
const M_START_TAKEOVER: u32 = 12;
const M_START_QUIT: u32 = 13;
// The start button's Windows tools (like Win+X), the power submenu, the
// clock's menu, and an app's windows.
const M_TASKMGR: u32 = 20;
const M_TERMINAL: u32 = 21;
const M_WIN_SETTINGS: u32 = 22;
const M_DEVICES: u32 = 23;
const M_DISKS: u32 = 24;
const M_RUN: u32 = 25;
const M_FILES: u32 = 26;
const M_DESKTOP: u32 = 27;
const M_EVENTS: u32 = 28;
const M_LOCK: u32 = 30;
const M_SIGN_OUT: u32 = 31;
const M_SLEEP: u32 = 32;
const M_RESTART: u32 = 33;
const M_SHUT_DOWN: u32 = 34;
const M_DATE_TIME: u32 = 40;
const M_NOTIFICATIONS: u32 = 41;
const M_QUICK: u32 = 42;
const M_CALENDAR: u32 = 43;
const M_CLOCK_TIME: u32 = 44;
const M_CLOCK_DATE: u32 = 45;
const M_CLOCK_LINE: u32 = 46;
const M_NOTIFY_SETTINGS: u32 = 47;
const M_WINDOW: u32 = 200;

fn context_menu(spot: Spot) {
    use crate::menu::Item;
    let item = match spot {
        Spot::App(i) => with(|d| d.items.get(i).cloned()).flatten(),
        _ => None,
    };
    let mut items = Vec::new();
    let mut recent_files: Vec<(String, std::path::PathBuf)> = Vec::new();
    match spot {
        Spot::Start => {
            // Windows' own tools, like its Win+X menu.
            items.push(Item::action(M_TASKMGR, "Task Manager"));
            items.push(Item::action(M_TERMINAL, "Terminal"));
            items.push(Item::action(M_WIN_SETTINGS, "Settings"));
            items.push(Item::action(M_FILES, "File Explorer"));
            items.push(Item::submenu(
                "System tools",
                vec![
                    Item::action(M_DEVICES, "Device Manager"),
                    Item::action(M_DISKS, "Disk Management"),
                    Item::action(M_EVENTS, "Event Viewer"),
                ],
            ));
            items.push(Item::action(M_RUN, "Run"));
            items.push(Item::Separator);
            items.push(Item::submenu(
                "Shut down or sign out",
                vec![
                    Item::action(M_LOCK, "Lock"),
                    Item::action(M_SIGN_OUT, "Sign out"),
                    Item::Separator,
                    Item::action(M_SLEEP, "Sleep"),
                    Item::action(M_RESTART, "Restart"),
                    Item::action(M_SHUT_DOWN, "Shut down"),
                ],
            ));
            items.push(Item::action(M_DESKTOP, "Desktop"));
            items.push(Item::Separator);
            items.push(Item::submenu(
                "Glint",
                vec![
                    Item::action(M_START_SETTINGS, "Glint settings"),
                    Item::action(M_START_WINDOWS, "Windows Start menu"),
                    Item::action(M_START_TAKEOVER, "Use the Windows taskbar"),
                    Item::Separator,
                    Item::action(M_START_QUIT, "Quit Glint"),
                ],
            ));
        }
        Spot::Clock => {
            let layout = with(|d| d.config.as_ref().map(|c| c.clock_layout)).flatten();
            let check = |id: u32, label: &str, on: bool| Item::Action { id, label: label.into(), shortcut: None, checked: on };
            items.push(Item::action(M_CALENDAR, "Calendar"));
            items.push(Item::action(M_NOTIFICATIONS, "Notification centre"));
            items.push(Item::action(M_QUICK, "Quick settings"));
            items.push(Item::Separator);
            items.push(Item::submenu(
                "Clock layout",
                vec![
                    check(M_CLOCK_TIME, "Time above the date", layout == Some(ClockLayout::TimeOnTop)),
                    check(M_CLOCK_DATE, "Date above the time", layout == Some(ClockLayout::DateOnTop)),
                    check(M_CLOCK_LINE, "One line", layout == Some(ClockLayout::OneLine)),
                ],
            ));
            items.push(Item::submenu(
                "Do not disturb",
                vec![Item::action(M_NOTIFICATIONS, "Turn on in Notification centre"), Item::action(M_NOTIFY_SETTINGS, "Notification settings")],
            ));
            items.push(Item::action(M_DATE_TIME, "Adjust date and time"));
        }
        Spot::App(_) => {
            let Some(it) = &item else { return };
            let it = it.clone();
            let it = &it;
            // Its recent files, like a taskbar jump list.
            let exe = std::iter::once(&it.key).chain(it.also.iter()).find(|e| e.ends_with(".exe") && !e.starts_with("root:")).cloned();
            let files = exe.map(|e| crate::recents::for_program(&e, 6)).unwrap_or_default();
            items.push(Item::Header(it.name.clone()));
            if !files.is_empty() {
                let list = files.iter().enumerate().map(|(n, (label, _))| Item::action(M_RECENT + n as u32, label.clone())).collect();
                items.push(Item::submenu("Recent", list));
            }
            recent_files = files;
            // Several windows: pick one by its title.
            if it.windows.len() > 1 {
                let list = it
                    .windows
                    .iter()
                    .take(20)
                    .enumerate()
                    .map(|(n, w)| {
                        let mut buf = [0u16; 128];
                        let len = unsafe { GetWindowTextW(*w, &mut buf) } as usize;
                        let title = String::from_utf16_lossy(&buf[..len]);
                        Item::action(M_WINDOW + n as u32, if title.is_empty() { format!("Window {}", n + 1) } else { title })
                    })
                    .collect();
                items.push(Item::submenu("Windows", list));
            }
            if !recent_files.is_empty() || it.windows.len() > 1 {
                items.push(Item::Separator);
            }
            if it.launch.is_some() {
                items.push(Item::action(M_NEW, if it.windows.is_empty() { "Open" } else { "Open new window" }));
            }
            items.push(if it.pinned { Item::action(M_UNPIN, "Remove from dock") } else { Item::action(M_PIN, "Keep in dock") });
            if !it.pinned && !it.windows.is_empty() {
                items.push(Item::action(M_HIDE, "Don't show in dock"));
            }
            if !it.windows.is_empty() {
                items.push(Item::Separator);
                items.push(Item::action(M_CLOSE, if it.windows.len() > 1 { "Close all windows" } else { "Close window" }));
            }
        }
        _ => return,
    }
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let cmd = crate::menu::show(items, crate::menu::above_dock(pt)).unwrap_or(0);
    unsafe {
        match cmd {
            M_NEW => {
                if let Some(it) = &item {
                    launch(it);
                }
            }
            M_HIDE => {
                if let Some(it) = &item {
                    hide_app(it);
                }
            }
            M_PIN | M_UNPIN => {
                if let Some(it) = &item {
                    set_pinned(it, cmd == M_PIN);
                }
            }
            M_CLOSE => {
                if let Some(it) = &item {
                    for w in &it.windows {
                        let _ = PostMessageW(Some(*w), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
            c if (M_RECENT..M_RECENT + 20).contains(&c) => {
                if let Some((_, lnk)) = recent_files.get((c - M_RECENT) as usize) {
                    util::shell_open(&lnk.to_string_lossy());
                }
            }
            c if (M_WINDOW..M_WINDOW + 20).contains(&c) => {
                if let Some(w) = item.as_ref().and_then(|it| it.windows.get((c - M_WINDOW) as usize)) {
                    layout::bring_forward(*w);
                }
            }
            M_TASKMGR => {
                util::shell_open("taskmgr.exe");
            }
            M_TERMINAL => {
                if !util::shell_open("wt.exe") {
                    util::shell_open("powershell.exe");
                }
            }
            M_WIN_SETTINGS => {
                util::shell_open("ms-settings:");
            }
            M_FILES => {
                util::shell_open("explorer.exe");
            }
            M_DEVICES => {
                util::shell_open("devmgmt.msc");
            }
            M_DISKS => {
                util::shell_open("diskmgmt.msc");
            }
            M_EVENTS => {
                util::shell_open("eventvwr.msc");
            }
            M_RUN => press_with_win(0x52), // Win+R
            M_DESKTOP => press_with_win(0x44), // Win+D
            M_LOCK => crate::run(Act::Lock),
            M_SIGN_OUT => crate::run(Act::SignOut),
            M_SLEEP => {
                let _ = windows::Win32::System::Power::SetSuspendState(false, false, false);
            }
            M_RESTART => crate::run(Act::Restart),
            M_SHUT_DOWN => crate::run(Act::ShutDown),
            M_CALENDAR => click(Spot::Clock),
            M_NOTIFICATIONS => press_with_win(0x4E), // Win+N
            M_QUICK => click(Spot::Status(0)),
            M_NOTIFY_SETTINGS => {
                util::shell_open("ms-settings:notifications");
            }
            M_DATE_TIME => {
                util::shell_open("ms-settings:dateandtime");
            }
            M_CLOCK_TIME => crate::save_setting("clock_layout", "time"),
            M_CLOCK_DATE => crate::save_setting("clock_layout", "date"),
            M_CLOCK_LINE => crate::save_setting("clock_layout", "line"),
            M_START_WINDOWS => open_windows_start(),
            M_START_SETTINGS => crate::run(Act::Settings),
            M_START_TAKEOVER => crate::run(Act::Taskbar),
            M_START_QUIT => crate::run(Act::Quit),
            _ => {}
        }
    }
}

/// Presses Windows + `vk` (Run, Desktop, Notification centre).
fn press_with_win(vk: u16) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_LWIN,
    };
    let key = |k: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() }, ..Default::default() } },
    };
    unsafe {
        SendInput(&[key(VK_LWIN, false), key(VIRTUAL_KEY(vk), false), key(VIRTUAL_KEY(vk), true), key(VK_LWIN, true)], std::mem::size_of::<INPUT>() as i32);
    }
}

/// Presses the Windows key, for Windows' own Start menu.
fn open_windows_start() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_LWIN,
    };
    let key = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VK_LWIN, dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() }, ..Default::default() },
        },
    };
    unsafe {
        SendInput(&[key(false), key(true)], std::mem::size_of::<INPUT>() as i32);
    }
}

/// How an app is written in `pinned =`: Dungaw and Pane by name.
fn pin_name(cfg: &Config, value: &str) -> String {
    let lower = value.to_lowercase();
    if cfg.dungaw.as_ref().is_some_and(|p| p.to_string_lossy().to_lowercase() == lower) {
        "dungaw".into()
    } else if cfg.pane.as_ref().is_some_and(|p| p.to_string_lossy().to_lowercase() == lower) {
        "pane".into()
    } else {
        value.to_string()
    }
}

fn set_pinned(item: &AppItem, pin: bool) {
    let Some(cfg) = with(|d| d.config.clone()).flatten() else { return };
    let mut list = cfg.pinned.clone();
    if pin {
        list.push(pin_name(&cfg, &item.pin_value));
    } else {
        list.retain(|p| !p.eq_ignore_ascii_case(&item.pin_value));
    }
    crate::save_setting("pinned", &list.join(" | "));
}

/// Adds an app to `dock_hidden =`: by app id for app-id items, else by
/// program file name (so it stays hidden after the app moves folders).
fn hide_app(item: &AppItem) {
    let Some(cfg) = with(|d| d.config.clone()).flatten() else { return };
    let ident = match item.key.strip_prefix("aumid:") {
        Some(id) => id.to_string(),
        None => item.key.rsplit('\\').next().unwrap_or(&item.key).to_string(),
    };
    let mut list = cfg.dock_hidden.clone();
    if !list.contains(&ident) {
        list.push(ident);
    }
    crate::save_setting("dock_hidden", &list.join(" | "));
}

/// Replaces pinned helper programs with the program they belong to.
fn repair_helper_pins() {
    let Some(cfg) = with(|d| d.config.clone()).flatten() else { return };
    let mut list: Vec<String> = Vec::new();
    let mut changed = false;
    for p in &cfg.pinned {
        let v = match layout::helper_owner_on_disk(&util::expand(p)) {
            Some(owner) => {
                util::log(&format!("pins: {p} -> {owner}"));
                changed = true;
                owner
            }
            None => p.clone(),
        };
        if !list.iter().any(|x| x.eq_ignore_ascii_case(&v)) {
            list.push(v);
        }
    }
    if changed {
        crate::save_setting("pinned", &list.join(" | "));
    }
}

// --- Dragging to rearrange ------------------------------------------------

/// The slot a dragged app would land in (its index once dropped).
fn drop_index(d: &Dock, g: &Geometry, x: i32) -> usize {
    let n = d.items.len();
    let (Some(first), true) = (g.apps.first(), n > 0) else { return 0 };
    let slot = (first.right - first.left).max(1);
    (((x - first.left) as f32 / slot as f32).floor().max(0.0) as usize).min(n - 1)
}

/// Dragged up off the dock: a pinned app gets removed on release.
fn removing(d: &Dock, drag: &Drag) -> bool {
    let off = (geometry(d).height as f32 * 0.9) as i32;
    drag.y < -off && d.items.get(drag.index).is_some_and(|i| i.pinned)
}

/// The app shown in each slot while dragging (None: the gap).
fn drag_order(d: &Dock, g: &Geometry) -> Option<Vec<Option<usize>>> {
    let drag = d.drag.filter(|dr| dr.active)?;
    let mut v: Vec<Option<usize>> = (0..d.items.len()).filter(|&j| j != drag.index).map(Some).collect();
    if !removing(d, &drag) {
        v.insert(drop_index(d, g, drag.x).min(v.len()), None);
    }
    Some(v)
}

fn finish_drag(drag: Drag) {
    let t0 = Instant::now();
    let Some((items, target, remove, cfg, hwnd)) = with(|d| {
        let g = geometry(d);
        (d.items.clone(), drop_index(d, &g, drag.x), removing(d, &drag), d.config.clone(), d.hwnd)
    }) else {
        return;
    };
    let (Some(cfg), Some(moved)) = (cfg, items.get(drag.index).cloned()) else { return };
    if remove {
        set_pinned(&moved, false);
        return;
    }
    let mut order: Vec<AppItem> = items.iter().enumerate().filter(|(j, _)| *j != drag.index).map(|(_, i)| i.clone()).collect();
    let target = target.min(order.len());
    let pinned_others = order.iter().filter(|i| i.pinned).count();
    // Dropped among the pinned apps: it's kept in the dock from now on.
    let pin = moved.pinned || target <= pinned_others;
    let mut moved = moved;
    if pin && !moved.pinned {
        moved.pinned = true;
        moved.pin_value = pin_name(&cfg, &moved.pin_value);
    }
    // Pinned apps stay ahead of the running ones.
    let target = if moved.pinned { target.min(pinned_others) } else { target };
    order.insert(target, moved);
    let list: Vec<String> = order.iter().filter(|i| i.pinned).map(|i| i.pin_value.clone()).collect();
    // Show the new order first, so the drop looks instant whatever follows.
    let moved_key = order.get(target).map(|i| i.key.clone()).unwrap_or_default();
    with(|d| {
        d.running_order = order.iter().filter(|i| !i.pinned).map(|i| i.key.clone()).collect();
        d.items = order;
        // The others already sit where the gap left them; the dropped icon
        // glides from the pointer into its slot.
        let g = geometry(d);
        let mut from: HashMap<String, i32> = d.items.iter().zip(&g.apps).map(|(it, r)| (it.key.clone(), r.left)).collect();
        let slot = g.apps.first().map(|r| r.right - r.left).unwrap_or(0);
        from.insert(moved_key.clone(), drag.x - slot / 2);
        d.layout_anim = None;
        let mut wr = RECT::default();
        unsafe {
            let _ = GetWindowRect(d.hwnd, &mut wr);
        }
        begin_layout_anim(d, wr.right - wr.left, from);
    });
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
        let _ = UpdateWindow(hwnd);
    }
    let shown = t0.elapsed();
    if pin && list != cfg.pinned {
        // Quiet save: the dock sees its pinned apps already match and
        // doesn't rebuild.
        crate::save_setting("pinned", &list.join(" | "));
    }
    util::log(&format!("drop: drawn in {} ms, saved in {} ms", shown.as_millis(), t0.elapsed().as_millis()));
}

// --- Hover label ---------------------------------------------------------

fn hover_text(d: &Dock, spot: Spot) -> String {
    match spot {
        Spot::Start => "Start".into(),
        Spot::App(i) => {
            let Some(it) = d.items.get(i) else { return String::new() };
            // A single window: its title says more than the app name.
            if it.windows.len() == 1 {
                let mut buf = [0u16; 256];
                let n = unsafe { GetWindowTextW(it.windows[0], &mut buf) } as usize;
                let title = String::from_utf16_lossy(&buf[..n]);
                if !title.is_empty() && title != it.name {
                    return format!("{} \u{2014} {}", it.name, title);
                }
            }
            if it.windows.len() > 1 {
                return format!("{} ({} windows)", it.name, it.windows.len());
            }
            it.name.clone()
        }
        Spot::Art => d.now.as_ref().map(|n| format!("Open {}", app_label(&n.app_id))).unwrap_or_default(),
        Spot::Prev => "Previous".into(),
        Spot::Play => if d.now.as_ref().is_some_and(|n| n.playing) { "Pause".into() } else { "Play".into() },
        Spot::Next => "Next".into(),
        Spot::Tray if d.config.as_ref().is_none_or(|c| c.status_pill) => "Show hidden icons".into(),
        Spot::Tray => "Wi-Fi, sound, battery and tray icons \u{2014} scroll for volume".into(),
        Spot::Status(0) => match (d.status.net, &d.status.ssid, d.status.signal) {
            (Net::WiFi, Some(name), Some(sig)) => format!("{name} \u{00B7} signal {sig}%"),
            (Net::WiFi, Some(name), None) => name.clone(),
            (Net::WiFi, None, _) => "Wi-Fi".into(),
            (Net::Wired, _, _) => "Wired network".into(),
            (Net::Offline, _, _) => "Not connected".into(),
        },
        Spot::Status(1) => match d.status.volume {
            Some(v) if d.status.muted => format!("Muted ({}%)", (v * 100.0).round() as i32),
            Some(v) => format!("Volume {}%", (v * 100.0).round() as i32),
            None => "No sound output".into(),
        },
        Spot::Status(_) => match d.status.battery {
            Some((p, true)) if p >= 100 => "Battery 100%, plugged in".into(),
            Some((p, true)) => format!("Battery {p}%, charging"),
            Some((p, false)) => format!("Battery {p}%"),
            None => String::new(),
        },
        Spot::Clock => status::long_date(),
    }
}

fn app_label(app_id: &str) -> String {
    let base = app_id.rsplit('!').last().unwrap_or(app_id);
    let base = base.split('_').next().unwrap_or(base);
    let base = base.rsplit('.').find(|p| !p.eq_ignore_ascii_case("exe")).unwrap_or(base);
    base.to_string()
}

fn show_label(spot: Spot) {
    // Quick settings is up over the pill: the label would cover its footer.
    if matches!(spot, Spot::Status(_)) && pill_open() {
        hide_label();
        return;
    }
    let Some((text, cx, top)) = with(|d| {
        let g = geometry(d);
        let r = match spot {
            Spot::Start => g.start,
            Spot::App(i) => g.apps.get(i).copied().unwrap_or_default(),
            Spot::Art => g.art.unwrap_or_default(),
            Spot::Prev => g.prev.unwrap_or_default(),
            Spot::Play => g.play.unwrap_or_default(),
            Spot::Next => g.next.unwrap_or_default(),
            Spot::Tray => g.tray,
            Spot::Status(i) => g
                .status
                .map(|p| {
                    let n = if d.status.battery.is_some() { 3 } else { 2 };
                    pill_slots(&p, d.scale, n).get(i as usize).copied().unwrap_or(p)
                })
                .unwrap_or_default(),
            Spot::Clock => g.clock,
        };
        let mut wr = RECT::default();
        unsafe {
            let _ = GetWindowRect(d.hwnd, &mut wr);
        }
        (hover_text(d, spot), wr.left + (r.left + r.right) / 2, wr.top)
    }) else {
        return;
    };
    if text.is_empty() {
        hide_label();
    } else {
        show_label_text(&text, cx, top);
    }
}

/// Shows a label centered on `cx`, just above `top` (screen coordinates).
pub fn show_label_text(text: &str, cx: i32, top: i32) {
    let Some((label, font, scale)) = with(|d| {
        d.label_text = text.to_string();
        (d.label, d.fonts.as_ref().map(|f| f.label), d.scale)
    }) else {
        return;
    };
    unsafe {
        let dc = GetDC(Some(label));
        let old = font.map(|f| SelectObject(dc, f.into()));
        let mut w: Vec<u16> = text.encode_utf16().collect();
        let mut m = RECT { left: 0, top: 0, right: (420.0 * scale) as i32, bottom: 0 };
        crate::util::draw_text(dc, &mut w, &mut m, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
        if let Some(o) = old {
            SelectObject(dc, o);
        }
        ReleaseDC(Some(label), dc);
        let lw = (m.right - m.left).min((420.0 * scale) as i32) + (24.0 * scale) as i32;
        let lh = (26.0 * scale) as i32;
        let x = cx - lw / 2;
        let y = top - lh - (8.0 * scale) as i32;
        let _ = SetWindowPos(label, Some(HWND_TOPMOST), x, y, lw, lh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(Some(label), None, false);
    }
}

pub fn hide_label_pub() {
    hide_label();
}

fn hide_label() {
    if let Some(label) = with(|d| d.label) {
        unsafe {
            let _ = ShowWindow(label, SW_HIDE);
        }
    }
}

// --- Window procedures ---------------------------------------------------

fn mouse_pos(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn dock_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_pos(lp);
            crate::preview::hide();
            let spot = with(|d| spot_at(d, x, y)).flatten();
            // Start, ^, the status pill and the clock open on press, not
            // release: a click feels instant (the dock never takes focus,
            // so an open popup stays open until this toggles it).
            if let Some(sp) = spot.filter(|sp| opens_on_press(*sp)) {
                hide_label();
                click(sp);
                return LRESULT(0);
            }
            if let Some(Spot::App(i)) = spot {
                with(|d| d.drag = Some(Drag { index: i, start_x: x, x, y, active: false }));
                let _ = SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            // Lost the mouse mid-drag (Alt+Tab, a popup): call it off.
            if with(|d| d.drag.take().is_some_and(|dr| dr.active)).unwrap_or(false) {
                hide_label();
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE if with(|d| d.drag.is_some()).unwrap_or(false) => {
            let (x, y) = mouse_pos(lp);
            let state = with(|d| {
                let threshold = (6.0 * d.scale) as i32;
                let dr = d.drag.as_mut()?;
                dr.x = x;
                dr.y = y;
                if !dr.active && (x - dr.start_x).abs() > threshold {
                    dr.active = true;
                    d.hover = None;
                }
                let dr = *dr;
                Some((dr.active, removing(d, &dr)))
            })
            .flatten();
            if let Some((true, remove)) = state {
                if remove {
                    let mut pt = POINT { x, y };
                    let _ = ClientToScreen(hwnd, &mut pt);
                    show_label_text("Release to remove from dock", pt.x, pt.y - 10);
                } else {
                    hide_label();
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse_pos(lp);
            let changed = with(|d| {
                if !d.tracking {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: d.hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut t);
                    d.tracking = true;
                }
                let spot = spot_at(d, x, y);
                let changed = spot != d.hover;
                d.hover = spot;
                // Magnify follows the pointer over the start button and apps.
                let over_apps = matches!(spot, Some(Spot::App(_)) | Some(Spot::Start));
                let mag_on = d.config.as_ref().is_some_and(|c| c.dock_magnify);
                let was = d.mouse_x;
                d.mouse_x = (mag_on && over_apps).then_some(x);
                let mag = mag_on && (was.is_some() || d.mouse_x.is_some());
                (changed || mag, spot)
            });
            if with(|d| d.mouse_x.is_some() != (d.magnify >= 1.0)).unwrap_or(false) {
                crate::frames::start(hwnd, TIMER_MAGNIFY);
            }
            if let Some((true, spot)) = changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
                preview_for(spot);
                match spot {
                    // While previews are up they say it all.
                    Some(Spot::App(_)) if crate::preview::is_visible() => hide_label(),
                    Some(s) => show_label(s),
                    None => hide_label(),
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|d| {
                d.tracking = false;
                d.hover = None;
                d.mouse_x = None;
            });
            crate::frames::start(hwnd, TIMER_MAGNIFY);
            crate::preview::unhover();
            hide_label();
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = mouse_pos(lp);
            // Take the drag before letting go of the mouse (that sends
            // WM_CAPTURECHANGED).
            let drag = with(|d| d.drag.take()).flatten();
            if drag.is_some() {
                let _ = ReleaseCapture();
            }
            match drag {
                Some(dr) if dr.active => {
                    hide_label();
                    finish_drag(Drag { x, y, ..dr });
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                _ => {
                    // Start, ^, status and clock already acted on press.
                    if let Some(spot) = with(|d| spot_at(d, x, y)).flatten().filter(|sp| !opens_on_press(*sp)) {
                        hide_label();
                        click(spot);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            let (x, y) = mouse_pos(lp);
            if let Some(Spot::App(i)) = with(|d| spot_at(d, x, y)).flatten() {
                if let Some(item) = with(|d| d.items.get(i).cloned()).flatten() {
                    launch(&item);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = mouse_pos(lp);
            if let Some(spot) = with(|d| spot_at(d, x, y)).flatten() {
                hide_label();
                crate::preview::hide();
                context_menu(spot);
            }
            LRESULT(0)
        }
        // A screen-synced animation frame: step each running animation
        // exactly as its timer used to.
        m if m == crate::frames::message() && m != 0 => {
            for id in crate::frames::due(hwnd) {
                dock_proc(hwnd, WM_TIMER, WPARAM(id), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wp.0 {
                TIMER_ANIM => animate(hwnd),
                TIMER_PEEK => peek_tick(hwnd),
                TIMER_ZOOM => {
                    // From before 0.5.10; the zoom watcher does this now.
                    let _ = KillTimer(Some(hwnd), TIMER_ZOOM);
                }
                TIMER_CHEVRON => chevron_tick(hwnd),
                TIMER_LAYOUT => layout_tick(hwnd),
                TIMER_MAGNIFY => magnify_tick(hwnd),
                TIMER_REPAIR => {
                    let _ = KillTimer(Some(hwnd), TIMER_REPAIR);
                    repair_helper_pins();
                }
                TIMER_REFRESH => {
                    let _ = KillTimer(Some(hwnd), TIMER_REFRESH);
                    refresh();
                    tray::keep_on_top();
                }
                TIMER_CLOCK => {
                    SetTimer(Some(hwnd), TIMER_CLOCK, ms_to_next_minute(), None);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                TIMER_STATUS => {
                    let _ = KillTimer(Some(hwnd), TIMER_STATUS);
                    status_changed();
                }
                _ => {
                    update_status();
                    refresh();
                    tray::keep_on_top();
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            // Scroll on the volume icon changes the volume.
            let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut pt);
            let spot = with(|d| spot_at(d, pt.x, pt.y)).flatten();
            let pill = with(|d| d.config.as_ref().is_none_or(|c| c.status_pill)).unwrap_or(true);
            let on_pill = matches!(spot, Some(Spot::Status(_)));
            if let Some(Spot::App(i)) = spot {
                // Scroll over an open app: only that app's volume.
                let notches = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
                let job = with(|d| {
                    let it = d.items.get(i).filter(|it| !it.windows.is_empty())?;
                    let mut pids = Vec::new();
                    let mut exes = Vec::new();
                    for w in &it.windows {
                        let mut pid = 0u32;
                        GetWindowThreadProcessId(*w, Some(&mut pid));
                        if pid != 0 && !pids.contains(&pid) {
                            pids.push(pid);
                        }
                    }
                    for e in std::iter::once(&it.key).chain(it.also.iter()) {
                        if e.ends_with(".exe") && !e.starts_with("root:") {
                            exes.push(e.clone());
                        }
                    }
                    let g = geometry(d);
                    let r = g.apps.get(i).copied().unwrap_or_default();
                    let mut wr = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut wr);
                    d.appvol_at = (wr.left + (r.left + r.right) / 2, wr.top);
                    Some((pids, exes, it.name.clone()))
                })
                .flatten();
                if let Some((pids, exes, name)) = job {
                    crate::mixer::adjust(pids, exes, name, notches * 0.02, (hwnd, WM_DOCK_APPVOL));
                }
                return LRESULT(0);
            }
            if on_pill || (spot == Some(Spot::Tray) && !pill) {
                let notches = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
                status::change_volume(notches * 0.02);
                update_status();
                let v = status_snapshot().volume.unwrap_or(0.0);
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let cx = with(|d| {
                    let g = geometry(d);
                    let r = if on_pill { g.status.unwrap_or(g.tray) } else { g.tray };
                    (r.left + r.right) / 2
                })
                .unwrap_or(0);
                show_label_text(&format!("Volume {}%", (v * 100.0).round() as i32), wr.left + cx, wr.top);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_DOCK_MEDIA => {
            update_media(true);
            crate::widgets::media_changed();
            LRESULT(0)
        }
        WM_DOCK_STATUS => {
            // Changes come in bursts (a volume drag): read once they settle.
            SetTimer(Some(hwnd), TIMER_STATUS, 60, None);
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            SetTimer(Some(hwnd), TIMER_STATUS, 60, None);
            LRESULT(1)
        }
        WM_DOCK_ZOOM => {
            refresh();
            LRESULT(0)
        }
        WM_DOCK_APPVOL => {
            let text = crate::mixer::LAST_ADJUST.lock().ok().and_then(|mut l| l.take());
            if let (Some(t), Some((cx, top))) = (text, with(|d| d.appvol_at)) {
                show_label_text(&t, cx, top);
            }
            LRESULT(0)
        }
        m if m != 0 && m == SHELL_MSG.with(|s| s.get()) => {
            let target = HWND(lp.0 as *mut _);
            match wp.0 as u32 {
                SH_FLASH => {
                    let added = with(|d| {
                        // Kept even for a window the dock hasn't listed yet (just
                        // opened): the ring shows once it's listed.
                        let new = !d.flashing.contains(&target);
                        if new {
                            d.flashing.push(target);
                        }
                        new
                    });
                    if added == Some(true) {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                SH_ACTIVATED | SH_DESTROYED | SH_RUDE_ACTIVATED => {
                    if with(|d| {
                        let n = d.flashing.len();
                        d.flashing.retain(|h| *h != target);
                        n != d.flashing.len()
                    }) == Some(true)
                    {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                _ => {}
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

unsafe extern "system" fn label_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            fill(dc, rc, BG);
            DOCK.with(|d| {
                if let Ok(d) = d.try_borrow() {
                    if let Some(d) = d.as_ref() {
                        if let Some(f) = &d.fonts {
                            SetBkMode(dc, TRANSPARENT);
                            text(dc, &d.label_text, rc, f.label, TEXT, DT_CENTER);
                        }
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// --- Painting ------------------------------------------------------------

/// `a` moved toward `b` by `t` (0..1).
fn mix(a: COLORREF, b: COLORREF, t: f32) -> COLORREF {
    let ch = |c: u32, sh: u32| ((c >> sh) & 0xFF) as f32;
    let m = |sh: u32| (ch(a.0, sh) + (ch(b.0, sh) - ch(a.0, sh)) * t).round() as u32;
    COLORREF(m(0) | (m(8) << 8) | (m(16) << 16))
}

fn make_fonts(scale: f32) -> Fonts {
    let font = |px: f32, weight: i32, face: PCWSTR| unsafe {
        let h = -((px * scale).round() as i32);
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
    let icon = |px: f32, w: crate::gfx::Weight| crate::gfx::icon_font(-((px * scale).round() as i32), w);
    Fonts {
        title: font(13.0, 600, w!("Segoe UI")),
        small: font(11.5, 400, w!("Segoe UI")),
        icon: icon(18.0, crate::gfx::Weight::Bold),
        icon_fill: icon(18.0, crate::gfx::Weight::Fill),
        logo: icon(26.0, crate::gfx::Weight::Fill),
        pill: icon(21.0, crate::gfx::Weight::Bold),
        label: font(12.5, 400, w!("Segoe UI")),
        clock: font(14.0, 600, w!("Segoe UI")),
        clock_time: font(15.0, 600, w!("Segoe UI")),
        clock_date: font(12.5, 500, w!("Segoe UI")),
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

unsafe fn text(dc: HDC, s: &str, mut r: RECT, font: HFONT, color: COLORREF, flags: DRAW_TEXT_FORMAT) {
    SelectObject(dc, font.into());
    SetTextColor(dc, color);
    let mut w: Vec<u16> = s.encode_utf16().collect();
    crate::util::draw_text(dc, &mut w, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}


thread_local! {
    /// The dock's back buffer (DC, bitmap, the DC's old bitmap, size), kept
    /// between paints: animation repaints every frame, and making a new
    /// bitmap each time is wasted work.
    static BACK: std::cell::Cell<Option<(HDC, HBITMAP, HGDIOBJ, i32, i32)>> = const { std::cell::Cell::new(None) };
}

/// A back buffer of at least this size (made again only when it changes).
unsafe fn back_buffer(hdc: HDC, w: i32, h: i32) -> HDC {
    if let Some((dc, _, _, bw, bh)) = BACK.get() {
        if bw == w && bh == h {
            return dc;
        }
    }
    if let Some((dc, bmp, old, _, _)) = BACK.take() {
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
    }
    let dc = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old = SelectObject(dc, bmp.into());
    BACK.set(Some((dc, bmp, old, w, h)));
    dc
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    let mem = back_buffer(hdc, w.max(1), h.max(1));
    SetBkMode(mem, TRANSPARENT);
    fill(mem, rc, BG);
    let shapes = crate::gfx::batch(mem);
    let start_open = crate::search::is_visible();

    DOCK.with(|d| {
        let Ok(d) = d.try_borrow() else { return };
        let Some(d) = d.as_ref() else { return };
        let Some(f) = d.fonts.as_ref() else { return };
        let s = d.scale;
        let px = |v: f32| (v * s).round() as i32;
        let mut g = geometry(d);
        // Mid-resize the window is narrower or wider than the layout: the
        // right end sticks to the dock's right edge.
        let dx = w - g.width;
        shift_right(&mut g, dx);
        let hover_bg = |r: RECT| {
            let inset = px(2.0);
            round_fill(mem, RECT { left: r.left + inset, top: r.top + inset, right: r.right - inset, bottom: r.bottom - inset }, px(10.0), ROW_SEL);
        };
        let magnifying = d.magnify > 0.0;

        // Start button.
        let start_hot = d.hover == Some(Spot::Start) || start_open;
        if start_hot {
            hover_bg(g.start);
        }
        text(mem, glyphs::WINDOWS_LOGO, g.start, f.logo, if start_hot { ACCENT } else { TEXT }, DT_CENTER);

        for x in &g.seps {
            fill(mem, RECT { left: *x, top: g.icon_top + px(4.0), right: *x + px(1.0).max(1), bottom: h - g.icon_top - px(4.0) }, LINE);
        }

        // Apps.
        let fg = GetForegroundWindow();
        let icon_px = px(ICON);
        let order = drag_order(d, &g).unwrap_or_else(|| (0..d.items.len()).map(Some).collect());
        let lefts = shown_lefts(d, &g);
        let draw_icon = |it: &AppItem, ix: i32, iy: i32, size: i32| {
            let key = it.icon_target.to_lowercase();
            // Magnified: the bigger copy, so it stays sharp.
            let big = if size > icon_px { d.icons_big.get(&key).and_then(|i| i.as_ref()) } else { None };
            match big.or_else(|| d.icons.get(&key).and_then(|i| i.as_ref())) {
            Some(icon) => icons::draw(mem, icon.bmp, icon.size, ix, iy, size),
            None => {
                let box_r = RECT { left: ix, top: iy, right: ix + size, bottom: iy + size };
                round_fill(mem, box_r, px(9.0), ROW_SEL);
                let letter = it.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
                text(mem, &letter, box_r, f.title, TEXT, DT_CENTER);
            }
            }
        };
        for (slot, target) in order.iter().zip(&g.apps) {
            let Some(i) = *slot else { continue };
            let it = &d.items[i];
            // Sliding into place, or where the drag put it.
            let left = if d.drag.is_some_and(|dr| dr.active) { target.left } else { lefts.get(&it.key).copied().unwrap_or(target.left) };
            let r = RECT { left, right: left + (target.right - target.left), ..*target };
            if d.hover == Some(Spot::App(i)) && !magnifying {
                hover_bg(r);
            }
            // Asking for attention: an amber ring until it's opened.
            if it.windows.iter().any(|w| d.flashing.contains(w)) {
                let inset = px(2.0);
                let ring = RECT { left: r.left + inset, top: r.top + inset, right: r.right - inset, bottom: r.bottom - inset };
                crate::gfx::round_outline(mem, ring, px(10.0), ACCENT, (1.6 * s).max(1.0));
            }
            let cx = (r.left + r.right) / 2;
            let m = icon_scale(d, &g, i, cx);
            let size = (icon_px as f32 * m).round() as i32;
            // Magnified icons grow upward from their resting bottom edge.
            let bottom = g.icon_top + icon_px;
            let iy = if m > 1.0 { bottom - size } else { g.icon_top + (icon_px - size) / 2 };
            draw_icon(it, cx - size / 2, iy, size);
            // Open: a dot; in front: an amber bar.
            if !it.windows.is_empty() {
                let active = it.windows.contains(&fg);
                let y = r.bottom - px(2.0);
                let (half, color) = if active { (px(7.0), ACCENT) } else { (px(2.0), DIM) };
                round_fill(mem, RECT { left: cx - half, top: y - px(1.5), right: cx + half, bottom: y + px(1.5) }, px(3.0), color);
            }
        }

        // The app being dragged follows the mouse.
        if let Some(dr) = d.drag.filter(|dr| dr.active) {
            if let Some(it) = d.items.get(dr.index) {
                let iy = g.icon_top - px(3.0);
                let iy = if removing(d, &dr) { iy - px(6.0) } else { iy };
                draw_icon(it, dr.x - icon_px / 2, iy, icon_px);
            }
        }

        // Now playing.
        if let (Some(now), Some(art_r), Some(text_r)) = (&d.now, g.art, g.text) {
            let tint = d.art_tint.filter(|_| d.config.as_ref().is_some_and(|c| c.media_tint)).map(COLORREF);
            let wash = tint.map(|t| mix(BG, t, if d.hover == Some(Spot::Art) { 0.30 } else { 0.18 }));
            if let Some(w) = wash {
                // A soft wash of the cover's colour behind the music.
                let pad = px(4.0);
                let right = g.next.map_or(text_r.right, |n| n.right) + pad;
                let r = RECT { left: art_r.left - pad, top: art_r.top - pad, right, bottom: art_r.bottom + pad };
                round_fill(mem, r, px(12.0), w);
            }
            if d.hover == Some(Spot::Art) && tint.is_none() {
                let pad = px(4.0);
                round_fill(
                    mem,
                    RECT { left: art_r.left - pad, top: art_r.top - pad, right: text_r.right, bottom: art_r.bottom + pad },
                    px(12.0),
                    ROW_SEL,
                );
            }
            match &d.art {
                Some(a) => icons::draw_rounded(mem, a.bmp, a.size, art_r, px(8.0), wash.unwrap_or(if d.hover == Some(Spot::Art) { ROW_SEL } else { BG })),
                None => {
                    round_fill(mem, art_r, px(8.0), ROW_SEL);
                    text(mem, glyphs::MUSIC_NOTE, art_r, f.icon, ACCENT, DT_CENTER);
                }
            }
            let mid = (text_r.top + text_r.bottom) / 2;
            let title = if now.title.is_empty() { "Playing".to_string() } else { now.title.clone() };
            text(mem, &title, RECT { bottom: mid + px(1.0), top: mid - px(17.0), ..text_r }, f.title, TEXT, DT_LEFT);
            let sub = if now.artist.is_empty() { app_label(&now.app_id) } else { now.artist.clone() };
            text(mem, &sub, RECT { top: mid + px(1.0), bottom: mid + px(17.0), ..text_r }, f.small, tint.map_or(DIM, |t| mix(DIM, t, 0.6)), DT_LEFT);
            let buttons = [
                (g.prev, Spot::Prev, glyphs::SKIP_BACK),
                (g.play, Spot::Play, if now.playing { glyphs::PAUSE } else { glyphs::PLAY }),
                (g.next, Spot::Next, glyphs::SKIP_FORWARD),
            ];
            for (r, spot, glyph) in buttons {
                if let Some(r) = r {
                    let hot = d.hover == Some(spot);
                    if hot {
                        hover_bg(r);
                    }
                    text(mem, glyph, r, f.icon_fill, if hot { tint.unwrap_or(ACCENT) } else { TEXT }, DT_CENTER);
                }
            }
        }

        // ^, the status pill and the clock.
        let open = tray_open();
        let hot = d.hover == Some(Spot::Tray) || open;
        if hot {
            hover_bg(g.tray);
        }
        draw_chevron(mem, g.tray, d.chevron, d.scale, if hot { ACCENT } else { TEXT });
        if let Some(pill) = g.status {
            let open = pill_open();
            if matches!(d.hover, Some(Spot::Status(_))) || open {
                hover_bg(pill);
            }
            let color = if open { ACCENT } else { TEXT };
            let st = &d.status;
            let n = if st.battery.is_some() { 3 } else { 2 };
            let slots = pill_slots(&pill, s, n);
            let size = 21.5 * s;
            let mid = |r: &RECT| ((r.left + r.right) as f32 / 2.0, (r.top + r.bottom) as f32 / 2.0);
            let (wx, wy) = mid(&slots[0]);
            match st.net {
                Net::WiFi => {
                    let level = icons::wifi_level(st.signal.unwrap_or(100));
                    crate::sysicons::wifi(mem, wx, wy, size, Some(level), color, UNLIT);
                }
                Net::Wired => text(mem, glyphs::NETWORK, slots[0], f.pill, color, DT_CENTER),
                Net::Offline => crate::sysicons::wifi(mem, wx, wy, size, None, color, UNLIT),
            }
            let (vx, vy) = mid(&slots[1]);
            crate::sysicons::speaker(mem, vx, vy, size, st.volume, st.muted, color, UNLIT);
            if let (Some((pct, plugged)), Some(r)) = (st.battery, slots.get(2)) {
                let (bx, by) = mid(r);
                crate::sysicons::battery(mem, bx, by, size, pct, plugged, st.saver, color);
            }
        }
        let calendar_open = flyouts::visible_kind() == Some(Kind::Calendar);
        if d.hover == Some(Spot::Clock) || calendar_open {
            hover_bg(g.clock);
        }
        let clock_color = if calendar_open { ACCENT } else { TEXT };
        let layout = d.config.as_ref().map_or(ClockLayout::TimeOnTop, |c| c.clock_layout);
        if layout == ClockLayout::OneLine {
            text(mem, &status::clock_text(), g.clock, f.clock, clock_color, DT_CENTER);
        } else {
            let mid = (g.clock.top + g.clock.bottom) / 2;
            let upper = RECT { top: mid - px(19.0), bottom: mid + px(1.0), ..g.clock };
            let lower = RECT { top: mid + px(1.0), bottom: mid + px(18.0), ..g.clock };
            let (time_r, date_r) = if layout == ClockLayout::TimeOnTop { (upper, lower) } else { (lower, upper) };
            text(mem, &status::clock_time(), time_r, f.clock_time, clock_color, DT_CENTER);
            text(mem, &status::short_date(), date_r, f.clock_date, if calendar_open { ACCENT } else { DATE }, DT_CENTER);
        }
    });

    drop(shapes);
    // Only the part Windows asked for goes to the screen.
    let p = ps.rcPaint;
    let _ = BitBlt(hdc, p.left, p.top, p.right - p.left, p.bottom - p.top, Some(mem), p.left, p.top, SRCCOPY);
    let _ = EndPaint(hwnd, &ps);
}

/// Repaints (the start button lights up while the start menu is open).
pub fn repaint() {
    if let Some(hwnd) = with(|d| d.hwnd) {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}
