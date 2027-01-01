// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Glint's own windows for people: Settings, the welcome tour, and
//! What's new after an update. One window, three modes, drawn in Glint's
//! colors with its own toggles, choices, sliders and buttons. Every change
//! is saved to glint.ini at once and applied live.

use std::cell::RefCell;
use std::path::PathBuf;

use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE,
    VK_ESCAPE, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{self, Config};
use crate::glyphs;
use crate::search::{Act, ACCENT, BG, DIM, LINE, ROW_SEL, TEXT};
use crate::util;

const GLINT_KEY: &str = r"Software\Glint";
pub const REPO_URL: &str = "https://github.com/neilmartinmolina/glint";

/// What changed in this version, for the What's new page.
const WHATS_NEW: &[&str] = &[
    "Every volume slider in quick settings has its own card: scroll over an app's card to change just that app, and a bubble shows the level as you change it.",
    "Ctrl+Space belongs to your game: in full-screen apps and in games that fill the screen (like Minecraft), the search shortcut goes to the game. Change it in Settings \u{203A} Search.",
    "Sound output now goes one level deeper: open a speaker or headset to set its volume and each app's volume and mute on it, with live levels. \u{201C}Play on\u{201D} sends an app to another output.",
    "Glint's menus have submenus: right-click the start button for Windows' tools and Shut down or sign out, an app for its recent files and windows, and the clock for its layout.",
    "A snappier dock: start, ^, the status icons and the clock open as you press, animations follow your screen's refresh, and the dock wakes up less often.",
    "Joining or switching Wi-Fi no longer freezes Glint while Windows connects.",
];

const SIDEBAR_BG: COLORREF = COLORREF(19 | (18 << 8) | (21 << 16));
/// The settings card behind each section's rows, its edge and a row under
/// the pointer.
const CARD: COLORREF = COLORREF(31 | (30 << 8) | (34 << 16));
const CARD_EDGE: COLORREF = COLORREF(43 | (41 << 8) | (46 << 16));
const CARD_HOT: COLORREF = COLORREF(37 | (36 << 8) | (40 << 16));
const HOT: COLORREF = COLORREF(56 | (52 << 8) | (46 << 16));

/// The sidebar's width at 100%.
const SIDEBAR_W: f32 = 236.0;
/// The fixed header (section title and subtitle) above the scrolling rows.
const HEADER_H: f32 = 112.0;
/// A toggle's slide, in milliseconds.
const TOGGLE_MS: f32 = 140.0;
const TIMER_ANIM: usize = 1;
/// Re-reads the background apps while that section is open.
const TIMER_LIVE: usize = 2;

/// Each section's icon and one line on what's in it.
const SECTION_INFO: &[(&str, &str)] = &[
    (glyphs::GEAR_SIX, "How Glint starts and what it takes over"),
    (glyphs::APP_WINDOW, "What the dock shows and how it behaves"),
    (glyphs::PALETTE, "Size, spacing, motion and the clock"),
    (glyphs::SQUARES_FOUR, "Clock, weather, system and media on the desktop"),
    (glyphs::CLOUD_SUN, "Where the weather comes from and how it reads"),
    (glyphs::LAYOUT, "Pane and Dungaw side by side"),
    (glyphs::FOLDERS, "Where Glint finds Pane and Dungaw"),
    (glyphs::MAGNIFYING_GLASS, "The start menu's search"),
    (glyphs::KEYBOARD, "Keys that work anywhere"),
    (glyphs::POWER, "What starts when you sign in, and when"),
    (glyphs::CPU, "Programs running with no window, and closing them"),
    (glyphs::ARROWS_CLOCKWISE, "Keeping Glint up to date"),
    (glyphs::INFO, "Glint, its files and its log"),
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Settings,
    Welcome,
    WhatsNew,
}

const SECTIONS: &[&str] =
    &["General", "Dock", "Dock look", "Widgets", "Weather", "Windows", "Apps", "Search", "Shortcuts", "Startup", "Background apps", "Updates", "About"];
/// Sections with live lists, by index.
const STARTUP: usize = 9;
const BACKGROUND: usize = 10;

#[derive(Clone, Debug)]
enum Control {
    Toggle(bool),
    /// (label, value) options and the current value.
    Choice(Vec<(String, String)>, String),
    Slider { min: i32, max: i32, value: i32, unit: &'static str },
    Path,
    Hotkey(String),
    Button(&'static str),
    Info,
    /// A line of text to type: the value and what to show when empty.
    Text(String, &'static str),
}

#[derive(Clone, Copy, Debug)]
enum Action {
    DefaultBrowser,
    OpenPane,
    Arrange,
    ResetDock,
    ShowHidden,
    WhatsNew,
    Tour,
    SettingsFile,
    Log,
    ResetWidgets,
    GitHub,
    CheckUpdates,
    InstallUpdate,
    Install,
    ClearRecents,
    WindowsStartup,
    RefreshBackground,
    RetryNewer,
}

#[derive(Clone, Debug)]
struct Row {
    key: &'static str,
    /// For rows of a live list ("startup", "bgapp"): which entry.
    id: String,
    label: String,
    desc: String,
    control: Control,
    action: Option<Action>,
}

fn row(key: &'static str, label: &str, desc: &str, control: Control) -> Row {
    Row { key, id: String::new(), label: label.into(), desc: desc.into(), control, action: None }
}

fn button(label: &str, desc: &str, text: &'static str, action: Action) -> Row {
    Row { key: "", id: String::new(), label: label.into(), desc: desc.into(), control: Control::Button(text), action: Some(action) }
}

/// Settings › Startup: Windows' startup list with On / Later / Off.
fn startup_rows(c: &Config) -> Vec<Row> {
    let mut v = vec![row(
        "startup_delay",
        "Start \u{201C}Later\u{201D} apps after",
        "Glint opens them this long after it starts, one at a time, so sign-in stays quick",
        Control::Slider { min: 0, max: 120, value: c.startup_delay, unit: " s" },
    )];
    for e in crate::startup::cached() {
        if e.changeable {
            let state = e.state(&c.startup_later);
            let desc = match state {
                "on" => "Windows starts it when you sign in",
                "later" => "Glint starts it after sign-in",
                _ => "Doesn't start by itself",
            };
            v.push(Row {
                key: "startup",
                id: e.id.clone(),
                label: e.name.clone(),
                desc: desc.into(),
                control: Control::Choice(opts(&[("On", "on"), ("Later", "later"), ("Off", "off")]), state.into()),
                action: None,
            });
        } else {
            let desc = format!(
                "{} for everyone on this PC \u{00B7} changing it needs an administrator",
                if e.enabled { "Starts" } else { "Doesn't start" }
            );
            v.push(Row { key: "", id: e.id.clone(), label: e.name.clone(), desc, control: Control::Button("Change in Windows"), action: Some(Action::WindowsStartup) });
        }
    }
    v.push(button("Store apps", "Apps from the Microsoft Store are switched on and off in Windows settings", "Open", Action::WindowsStartup));
    v
}

/// Settings › Background apps: what's running with no window.
fn background_rows(c: &Config) -> Vec<Row> {
    let apps = crate::bgapps::cached();
    let total: u64 = apps.iter().map(|a| a.memory).sum();
    let mut v = vec![
        Row {
            key: "",
            id: String::new(),
            label: match apps.len() {
                0 => "Nothing is running in the background".into(),
                1 => "1 program running with no window".into(),
                n => format!("{n} programs running with no window"),
            },
            desc: format!("Using {} of memory. Glint never closes anything you haven't chosen here.", crate::bgapps::size_text(total)),
            control: Control::Button("Refresh"),
            action: Some(Action::RefreshBackground),
        },
        row(
            "bg_idle_minutes",
            "\u{201C}End when unused\u{201D} after",
            "How long those programs may go without a window before Glint closes them",
            Control::Slider { min: 5, max: 240, value: c.bg_idle_minutes, unit: " min" },
        ),
    ];
    for a in apps {
        let unused = match a.unused_min {
            0 => "had a window just now".to_string(),
            m if m < 60 => format!("no window for {m} min"),
            m => format!("no window for {} h {} min", m / 60, m % 60),
        };
        let marked = c.bg_end_unused.iter().any(|f| *f == a.file);
        v.push(Row {
            key: "bgapp",
            id: a.file.clone(),
            label: a.name.clone(),
            desc: format!("{} \u{00B7} {unused}", crate::bgapps::size_text(a.memory)),
            control: Control::Choice(opts(&[("Leave", "leave"), ("End when unused", "auto"), ("End now", "end")]), if marked { "auto" } else { "leave" }.into()),
            action: None,
        });
    }
    v
}

fn opts(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

fn hotkey_text(h: &Option<config::Hotkey>) -> String {
    h.as_ref().map(|h| h.text.clone()).unwrap_or_else(|| "None".into())
}

fn path_desc(p: &Option<PathBuf>) -> String {
    match p {
        Some(p) => p.to_string_lossy().into_owned(),
        None => "Not found. Choose where it's installed.".into(),
    }
}

fn settings_rows(section: usize, c: &Config) -> Vec<Row> {
    match section {
        0 => vec![
            row("start_at_login", "Start Glint when you sign in", "Glint's dock and widgets right after sign-in", Control::Toggle(c.start_at_login)),
            row("start_menu_on_launch", "Open the start menu on start", "Glint greets you with search and your recent apps and files", Control::Toggle(c.start_menu_on_launch)),
            row(
                "fast_startup",
                "Start sooner after sign-in",
                "Skips Windows' ~10 second wait before startup apps (all of them, not just Glint)",
                Control::Toggle(c.fast_startup),
            ),
            row("takeover", "Take over the screen", "Glint's dock replaces the Windows taskbar and desktop icons", Control::Toggle(c.takeover)),
            row(
                "minimize_on_start",
                "Minimize windows when Glint starts",
                "Every window steps aside as Glint takes over (after updates too)",
                Control::Toggle(c.minimize_on_start),
            ),
            row(
                "close_widget_apps",
                "Close other widget apps",
                "Closes Windows Widgets and Rainmeter when Glint starts",
                Control::Toggle(c.close_widget_apps),
            ),
            row(
                "windows_key",
                "Windows key opens",
                "A tap of the Windows key. Win+E, Win+L and other shortcuts always work.",
                Control::Choice(
                    opts(&[("Glint", "glint"), ("Windows Start", "windows")]),
                    if c.windows_key_glint { "glint" } else { "windows" }.into(),
                ),
            ),
        ],
        1 => vec![
            row(
                "dock_size",
                "Dock size",
                "How big the dock and its icons are",
                Control::Choice(opts(&[("Small", "small"), ("Medium", "medium"), ("Large", "large")]), c.dock_size_name().into()),
            ),
            row(
                "dock_autohide",
                "Hide for full-screen apps",
                "Slides away for games and full-screen video; maximized windows keep it",
                Control::Toggle(c.dock_autohide),
            ),
            row("dock_media", "Show what's playing", "Cover, song and controls on the right of the dock", Control::Toggle(c.dock_media)),
            row("media_tint", "Colour from the album", "Tints the music part of the dock with the cover's colour", Control::Toggle(c.media_tint)),
            row("status_pill", "Wi-Fi, sound and battery next to ^", "Click them for quick settings; off puts them inside ^", Control::Toggle(c.status_pill)),
            row("previews", "Window previews", "Hover an open app to see its windows; click one to switch, \u{00D7} to close", Control::Toggle(c.previews)),
            button(
                "Kept apps",
                "Drag icons along the dock to rearrange them; drag one up off the dock to remove it",
                "Reset to Dungaw and Pane",
                Action::ResetDock,
            ),
            if c.dock_hidden.is_empty() {
                row("", "Hidden apps", "Right-click an open app and choose \u{201C}Don't show in dock\u{201D} to keep it out", Control::Info)
            } else {
                button(
                    "Hidden apps",
                    &format!("Not shown in the dock: {}", c.dock_hidden.join(", ")),
                    "Show them again",
                    Action::ShowHidden,
                )
            },
        ],
        2 => vec![
            row(
                "dock_width",
                "Dock width",
                "How roomy the dock is from side to side",
                Control::Choice(opts(&[("Compact", "compact"), ("Comfortable", "comfortable"), ("Wide", "wide")]), c.dock_width_name().into()),
            ),
            row("dock_padding", "Space around icons", "Between the dock's icons and its edges", Control::Slider { min: 4, max: 24, value: c.dock_padding, unit: " px" }),
            row("dock_magnify", "Magnify on hover", "Icons grow as the pointer passes over them", Control::Toggle(c.dock_magnify)),
            row("dock_animate", "Smooth resizing", "The dock grows and shrinks as apps open and close, and icons slide into place", Control::Toggle(c.dock_animate)),
            row(
                "clock_layout",
                "Clock",
                "How the time and date stack in the dock",
                Control::Choice(opts(&[("Time on top", "time"), ("Date on top", "date"), ("One line", "line")]), c.clock_layout_name().into()),
            ),
        ],
        3 => vec![
            row("widgets", "Show widgets on the desktop", "Drag them anywhere; Glint remembers where", Control::Toggle(c.widgets)),
            row("widget_clock", "Clock & calendar", "The time, the date and the week ahead", Control::Toggle(c.widget_clock)),
            row("widget_weather", "Weather", "Now and the next four days, for your city", Control::Toggle(c.widget_weather)),
            row("widget_system", "System", "CPU, memory, disk and network use", Control::Toggle(c.widget_system)),
            row("widget_media", "Now playing", "Cover, song and controls", Control::Toggle(c.widget_media)),
            button("Positions", "Put every widget back in the top-right corner", "Reset", Action::ResetWidgets),
        ],
        4 => vec![
            row(
                "weather_city",
                "City",
                "For example Singapore, or Cebu City, Philippines",
                Control::Text(c.weather_city.clone(), "Type your city"),
            ),
            row(
                "weather_units",
                "Temperature",
                "Weather from Open-Meteo, updated every 30 minutes",
                Control::Choice(opts(&[("\u{00B0}C", "c"), ("\u{00B0}F", "f")]), if c.weather_fahrenheit { "f" } else { "c" }.into()),
            ),
        ],
        5 => vec![
            row(
                "layout",
                "Arrange shows",
                "What Arrange (Ctrl+Alt+A) opens and puts in place",
                Control::Choice(opts(&[("Side by side", "split"), ("Dungaw", "dungaw"), ("Pane", "pane")]), c.layout_name().into()),
            ),
            row(
                "pane_width",
                "Pane's share",
                "How much of the screen Pane gets when side by side",
                Control::Slider { min: 20, max: 70, value: c.pane_width as i32, unit: "%" },
            ),
            row("gap", "Space between windows", "Around and between Pane and Dungaw", Control::Slider { min: 0, max: 24, value: c.gap, unit: " px" }),
            button("Arrange now", "Put Pane and Dungaw side by side again", "Arrange", Action::Arrange),
        ],
        6 => vec![
            row("dungaw", "Dungaw", &path_desc(&c.dungaw), Control::Path),
            row("pane", "Pane", &path_desc(&c.pane), Control::Path),
            button(
                "Open links in Dungaw",
                "Opens Windows' Default apps: choose Dungaw for HTTP and HTTPS",
                "Default apps…",
                Action::DefaultBrowser,
            ),
            button("Open folders in Pane", "In Pane, open About and turn on Default file manager", "Open Pane", Action::OpenPane),
        ],
        7 => {
            let mut engines = opts(config::ENGINES);
            if !config::ENGINES.iter().any(|(_, u)| *u == c.search_url) {
                engines.push(("Custom".into(), c.search_url.clone()));
            }
            vec![
                row("search_url", "Search the web with", "Where searches from the start menu open, in Dungaw", Control::Choice(engines, c.search_url.clone())),
                row(
                    "search_leave_games",
                    "Leave the shortcut to games",
                    "In full-screen apps and games (like Minecraft) the search shortcut goes to the game",
                    Control::Toggle(c.search_leave_games),
                ),
                button("Recents", "What you opened from the start menu, shown below Dungaw and Pane", "Clear", Action::ClearRecents),
            ]
        }
        8 => vec![
            row("hotkey_search", "Search", "Opens search anywhere", Control::Hotkey(hotkey_text(&c.hotkey_search))),
            row("hotkey_arrange", "Arrange Pane and Dungaw", "Opens and places them side by side", Control::Hotkey(hotkey_text(&c.hotkey_arrange))),
            row(
                "hotkey_taskbar",
                "Switch dock and taskbar",
                "Between Glint's dock and the Windows taskbar",
                Control::Hotkey(hotkey_text(&c.hotkey_taskbar)),
            ),
            row(
                "",
                "Emergency: Ctrl+Alt+Shift+R",
                "Gives Windows its taskbar back and closes Glint, even if Glint stops responding",
                Control::Info,
            ),
        ],
        STARTUP => startup_rows(c),
        BACKGROUND => background_rows(c),
        11 => {
            use crate::updater::State;
            let last = crate::updater::last_checked().map(|t| format!(" \u{00B7} last checked {t}")).unwrap_or_default();
            let (label, desc, button, action) = match crate::updater::state() {
                State::Available(r) => (format!("Glint {} is available", r.version), format!("You have {}", util::version()), "Update now", Action::InstallUpdate),
                State::Checking => ("Checking\u{2026}".to_string(), "Looking at Glint's releases on GitHub".to_string(), "Check now", Action::CheckUpdates),
                State::Downloading(v) => (format!("Downloading Glint {v}\u{2026}"), "You'll be asked when to install it".to_string(), "Check now", Action::CheckUpdates),
                State::Ready(v) => (format!("Glint {v} is ready"), "Downloaded and checked; it installs the next time Glint starts".to_string(), "Restart now", Action::InstallUpdate),
                State::Failed(e) => ("Couldn't update".to_string(), format!("{e}{last}"), "Check now", Action::CheckUpdates),
                State::UpToDate | State::Idle => (format!("Glint {}", util::version()), format!("Up to date{last}"), "Check now", Action::CheckUpdates),
            };
            vec![
                row(
                    "check_updates",
                    "Check for updates",
                    "Every morning and evening; new versions download by themselves, then Glint asks when to install",
                    Control::Toggle(c.check_updates),
                ),
                Row { key: "", id: String::new(), label, desc, control: Control::Button(button), action: Some(action) },
            ]
        }
        _ => vec![
            if let (true, Some(bad)) = (crate::versions::is_fallback(), crate::versions::bad()) {
                button(
                    &format!("Glint {} (fallback)", util::version()),
                    &format!("Glint {bad} kept crashing, so the version before it took over"),
                    "Try again",
                    Action::RetryNewer,
                )
            } else if crate::identity::installed() {
                row("", &format!("Glint {}", util::version()), "Installed for you \u{00B7} \u{00A9} 2026 neilmartinmolina \u{00B7} MIT License", Control::Info)
            } else {
                button(
                    &format!("Glint {} (not installed)", util::version()),
                    "Install it for a Start menu entry, Win+R \u{201C}glint\u{201D} and Installed apps",
                    "Install",
                    Action::Install,
                )
            },
            button("GitHub", "github.com/neilmartinmolina/glint: source, issues and releases", "Open", Action::GitHub),
            button("What's new", "The changes in this version", "Show", Action::WhatsNew),
            button("Welcome tour", "The short introduction from the first start", "Start tour", Action::Tour),
            button("Settings file", "Everything here is saved in glint.ini", "Open", Action::SettingsFile),
            button("Log", "What Glint did, for when something goes wrong", "Open", Action::Log),
        ],
    }
}

/// The tour's pages: title, paragraphs, and (on the setup page) rows.
fn welcome_page(page: usize, c: &Config) -> (&'static str, Vec<&'static str>, Vec<Row>) {
    match page {
        0 => (
            "Welcome to Glint",
            vec![
                "Glint puts Dungaw, for the web, and Pane, for your files, first on your PC.",
                "It's one small program that uses a few MB of memory. The next pages take a minute.",
                "Made by neilmartinmolina \u{00B7} github.com/neilmartinmolina/glint",
            ],
            vec![],
        ),
        1 => (
            "Your dock",
            vec![
                "The Windows logo, or a tap of the Windows key, opens the start menu: search for anything.",
                "Click an app to bring it forward, click again to minimize. Right-click to keep it in the dock. Drag icons to rearrange them.",
                "On the right: what's playing; ^ with Wi-Fi, sound, battery and your tray icons; and the clock, which opens a calendar.",
                "The dock stays put for maximized windows and slides away only for full-screen games and videos.",
            ],
            vec![],
        ),
        2 => (
            "Search anything",
            vec![
                "Press Ctrl+Space, or open the start menu, and type.",
                "Apps by name or initials (vsc). Folders by path: type C:\\ and press Tab to complete. A site like github.com. Anything else searches the web.",
                "Type lock, restart or shut down for those too.",
            ],
            vec![],
        ),
        3 => (
            "Make it yours",
            vec!["You can change these and more in Settings any time."],
            vec![
                row("takeover", "Take over the screen", "Glint's dock replaces the Windows taskbar", Control::Toggle(c.takeover)),
                row(
                    "windows_key",
                    "Windows key opens",
                    "Win+E and other shortcuts always work",
                    Control::Choice(
                        opts(&[("Glint", "glint"), ("Windows Start", "windows")]),
                        if c.windows_key_glint { "glint" } else { "windows" }.into(),
                    ),
                ),
                row("start_at_login", "Start Glint when you sign in", "", Control::Toggle(c.start_at_login)),
                button("Open links in Dungaw", "Choose Dungaw for HTTP and HTTPS", "Default apps…", Action::DefaultBrowser),
            ],
        ),
        _ => (
            "You're set",
            vec![
                "Settings are in the start button's right-click menu and in the tray icon's menu.",
                "Ctrl+Alt+B switches between Glint's dock and the Windows taskbar any time, and quitting Glint always brings the taskbar back.",
            ],
            vec![],
        ),
    }
}
const PAGES: usize = 5;

// --- Window state ----------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Section(usize),
    Control(usize),
    Option(usize, usize),
    PathChange(usize),
    PathAuto(usize),
    Back,
    Next,
    Skip,
}

struct Fonts {
    title: HFONT,
    head: HFONT,
    body: HFONT,
    small: HFONT,
    /// Sidebar icons.
    icon: HFONT,
    /// The brand name at the top of the sidebar.
    brand: HFONT,
}

impl Control {
    /// Whether the row does something (a soft highlight on hover).
    fn clone_is_interactive(&self) -> bool {
        !matches!(self, Control::Info)
    }
}

impl Fonts {
    fn all(&self) -> [HFONT; 6] {
        [self.title, self.head, self.body, self.small, self.icon, self.brand]
    }
}

struct Panel {
    hwnd: HWND,
    mode: Mode,
    section: usize,
    page: usize,
    hover: Option<Hit>,
    tracking: bool,
    /// A slider being dragged: (row, value shown).
    slider: Option<(usize, i32)>,
    /// A shortcut being recorded: its row.
    capture: Option<usize>,
    capture_hint: Option<&'static str>,
    /// A text box being typed in: its row and the edit control.
    editing: Option<(usize, HWND)>,
    edit_brush: HBRUSH,
    fonts: Option<(f32, Fonts)>,
    /// How far the rows are scrolled (pixels), and where it's heading.
    scroll: f32,
    scroll_to: f32,
    /// The row under the pointer (a soft highlight).
    hover_row: Option<usize>,
    /// A toggle sliding: its row and when it started.
    toggle_anim: Option<(usize, std::time::Instant)>,
    /// The "Find a setting" box, where it is, and the font it was given.
    search: Option<(HWND, RECT, isize)>,
    /// What's typed in it: rows from every section that match.
    query: String,
}

/// Posted by the text box: wparam 1 = save, 0 = cancel.
const WM_EDIT_DONE: u32 = WM_APP + 30;
/// A live list was re-read on a worker thread.
const WM_LIVE_DONE: u32 = WM_APP + 32;
/// Paint found the search box missing or out of place.
const WM_PLACE_SEARCH: u32 = WM_APP + 31;
/// The search box's id (WM_COMMAND tells it apart from row text boxes).
const SEARCH_ID: usize = 77;

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Panel) -> R) -> Option<R> {
    PANEL.with(|p| p.try_borrow_mut().ok().and_then(|mut p| p.as_mut().map(f)))
}

pub fn register(hinst: HINSTANCE) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(hinst), PCWSTR(1 as _)).unwrap_or_default(),
            lpszClassName: w!("GlintPanel"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

/// Opens (or switches) the window to `mode`.
pub fn open(mode: Mode) {
    let existing = with(|p| {
        p.mode = mode;
        p.page = 0;
        p.capture = None;
        p.hwnd
    });
    if mode != Mode::Settings {
        util::reg_set_string(GLINT_KEY, "SeenVersion", &util::version());
    }
    let hwnd = match existing {
        Some(h) => h,
        None => match create(mode) {
            Some(h) => h,
            None => return,
        },
    };
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(title(mode)));
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        util::force_foreground(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Repaints the window if it's open (update status changed).
pub fn repaint() {
    if let Some(h) = with(|p| p.hwnd) {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

pub fn is_open() -> bool {
    with(|p| unsafe { IsWindowVisible(p.hwnd).as_bool() }).unwrap_or(false)
}

/// At start: the tour the first time, What's new after an update.
pub fn open_on_start() {
    if util::reg_get_dword(GLINT_KEY, "WelcomeDone") != Some(1) {
        open(Mode::Welcome);
    } else if util::reg_get_string(GLINT_KEY, "SeenVersion") != Some(util::version()) {
        open(Mode::WhatsNew);
    }
}

fn title(mode: Mode) -> &'static str {
    match mode {
        Mode::Settings => "Glint settings",
        Mode::Welcome => "Welcome to Glint",
        Mode::WhatsNew => "What's new in Glint",
    }
}

fn create(mode: Mode) -> Option<HWND> {
    unsafe {
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?.into();
        // Settings can be resized (its rows scroll); the tour stays fixed.
        let style = if mode == Mode::Settings {
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME
        } else {
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
        };
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("GlintPanel"),
            &HSTRING::from(title(mode)),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            100,
            100,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()?;
        // Dark title bar in Glint's colors (Windows 11).
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(20), (&dark as *const u32).cast(), 4);
        let caption = BG;
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(35), (&caption as *const COLORREF).cast(), 4);
        let text_color = TEXT;
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(36), (&text_color as *const COLORREF).cast(), 4);
        PANEL.with(|p| {
            *p.borrow_mut() = Some(Panel {
                hwnd,
                mode,
                section: 0,
                page: 0,
                hover: None,
                tracking: false,
                slider: None,
                capture: None,
                capture_hint: None,
                editing: None,
                edit_brush: CreateSolidBrush(ROW_SEL),
                fonts: None,
                scroll: 0.0,
                scroll_to: 0.0,
                hover_row: None,
                toggle_anim: None,
                search: None,
                query: String::new(),
            })
        });
        // Size the client area for this screen's scale, centered.
        let dpi = GetDpiForWindow(hwnd);
        let s = dpi as f32 / 96.0;
        let (cw, ch): (f32, f32) = if mode == Mode::Settings { (960.0, 660.0) } else { (820.0, 560.0) };
        let m = crate::layout::primary_monitor_rect();
        // Never bigger than the screen leaves room for.
        let cw = cw.min((m.right - m.left) as f32 / s - 80.0);
        let ch = ch.min((m.bottom - m.top) as f32 / s - 140.0);
        let mut r = RECT { left: 0, top: 0, right: (cw * s) as i32, bottom: (ch * s) as i32 };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let _ = SetWindowPos(hwnd, None, m.left + (m.right - m.left - w) / 2, m.top + (m.bottom - m.top - h) / 2, w, h, SWP_NOZORDER);
        Some(hwnd)
    }
}

// --- Layout --------------------------------------------------------------

struct Layout {
    scale: f32,
    w: i32,
    h: i32,
    content_left: i32,
    content_right: i32,
    /// Where the first row starts (scrolled).
    rows_top: i32,
    /// Where rows may show: below the fixed header.
    view_top: i32,
}

const ROW_H: f32 = 68.0;

fn layout(hwnd: HWND, mode: Mode) -> Layout {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    let px = |v: f32| (v * scale).round() as i32;
    let settings = mode == Mode::Settings;
    let sidebar = if settings { px(SIDEBAR_W) } else { 0 };
    // Read without borrowing mutably: layout is asked for from inside paint.
    let scroll = PANEL.with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().map(|p| p.scroll))).unwrap_or(0.0);
    let scroll = if settings { scroll.round() as i32 } else { 0 };
    // Wide windows: the rows stop growing past a comfortable width.
    let content_left = sidebar + px(40.0);
    let content_right = (rc.right - px(40.0)).min(content_left + px(820.0));
    Layout {
        scale,
        w: rc.right,
        h: rc.bottom,
        content_left,
        content_right,
        rows_top: if settings { px(HEADER_H) - scroll } else { px(196.0) },
        view_top: if settings { px(HEADER_H) - px(8.0) } else { 0 },
    }
}

/// How far the rows can scroll (pixels).
fn max_scroll(hwnd: HWND, rows: usize) -> f32 {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    let content = (HEADER_H + rows as f32 * ROW_H + 56.0) * scale;
    (content - rc.bottom as f32).max(0.0)
}

/// Scrolls by `delta` pixels, smoothly.
fn scroll_by(hwnd: HWND, delta: f32) {
    let c = crate::cfg();
    let n = with(|p| current_rows(p, &c).len()).unwrap_or(0);
    let max = max_scroll(hwnd, n);
    with(|p| p.scroll_to = (p.scroll_to + delta).clamp(0.0, max));
    crate::frames::start(hwnd, TIMER_ANIM);
}

/// One frame of scrolling and toggle sliding; stops the timer when done.
fn anim_tick(hwnd: HWND) {
    let busy = with(|p| {
        let d = p.scroll_to - p.scroll;
        p.scroll = if d.abs() < 0.6 || util::reduced_motion() { p.scroll_to } else { p.scroll + d * 0.28 };
        if p.toggle_anim.is_some_and(|(_, t)| t.elapsed().as_secs_f32() * 1000.0 >= TOGGLE_MS || util::reduced_motion()) {
            p.toggle_anim = None;
        }
        p.scroll != p.scroll_to || p.toggle_anim.is_some()
    })
    .unwrap_or(false);
    unsafe {
        if !busy {
            crate::frames::stop(hwnd, TIMER_ANIM);
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// The current rows (settings section or the tour's setup page).
fn current_rows(p: &Panel, c: &Config) -> Vec<Row> {
    match p.mode {
        Mode::Settings if !p.query.trim().is_empty() => search_rows(&p.query, c),
        Mode::Settings => settings_rows(p.section, c),
        Mode::Welcome => welcome_page(p.page, c).2,
        Mode::WhatsNew => Vec::new(),
    }
}

/// Every setting that matches `q`, each saying which section it's in.
fn search_rows(q: &str, c: &Config) -> Vec<Row> {
    let mut out = Vec::new();
    for (s, name) in SECTIONS.iter().enumerate() {
        for mut r in settings_rows(s, c) {
            let hay = format!("{} {} {name}", r.label, r.desc);
            if crate::text::matches_all(&hay, q) {
                r.desc = if r.desc.is_empty() { (*name).to_string() } else { format!("{name} \u{00B7} {}", r.desc) };
                out.push(r);
            }
        }
    }
    out
}

/// Where the search box sits in the sidebar.
fn search_rect(l: &Layout) -> RECT {
    let px = |v: f32| (v * l.scale).round() as i32;
    RECT { left: px(16.0), top: px(78.0), right: px(SIDEBAR_W - 16.0), bottom: px(112.0) }
}

/// Makes or moves the search box (after paint asks: WM_PLACE_SEARCH).
fn place_search(hwnd: HWND) {
    let l = layout(hwnd, Mode::Settings);
    let r = search_rect(&l);
    let px = |v: f32| (v * l.scale).round() as i32;
    let Some(font) = with(|p| p.fonts.as_ref().map(|f| f.1.body)).flatten() else { return };
    let line_h = px(20.0);
    let (x, y, w, h) = (r.left + px(34.0), (r.top + r.bottom) / 2 - line_h / 2, r.right - r.left - px(44.0), line_h);
    unsafe {
        let existing = with(|p| p.search.map(|s| s.0)).flatten();
        let edit = match existing {
            Some(e) => {
                let _ = SetWindowPos(e, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                e
            }
            None => {
                let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok().map(Into::into);
                let Ok(e) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    x,
                    y,
                    w,
                    h,
                    Some(hwnd),
                    Some(HMENU(SEARCH_ID as *mut _)),
                    hinst,
                    None,
                ) else {
                    return;
                };
                let _ = windows::Win32::UI::Shell::SetWindowSubclass(e, Some(search_proc), 2, 0);
                // EM_SETCUEBANNER: the grey hint while empty.
                let cue = util::wide("Find a setting");
                SendMessageW(e, 0x1501, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize)));
                e
            }
        };
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        with(|p| p.search = Some((edit, r, font.0 as isize)));
    }
}

/// Esc empties the search; Enter does nothing (no beep).
unsafe extern "system" fn search_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN if wp.0 == 0x1B => {
            let _ = SetWindowTextW(hwnd, w!(""));
            LRESULT(0)
        }
        WM_CHAR if wp.0 == 0x0D || wp.0 == 0x1B => LRESULT(0),
        _ => windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wp, lp),
    }
}

/// The search box's text changed: show what matches.
fn search_changed(hwnd: HWND) {
    let Some(Some(edit)) = with(|p| p.search.map(|s| s.0)) else { return };
    let q = unsafe {
        let mut buf = vec![0u16; 256];
        let n = GetWindowTextW(edit, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..n])
    };
    end_edit(hwnd, true);
    with(|p| {
        p.query = q;
        p.scroll = 0.0;
        p.scroll_to = 0.0;
        p.hover_row = None;
        p.toggle_anim = None;
    });
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn row_rect(l: &Layout, i: usize) -> RECT {
    let px = |v: f32| (v * l.scale).round() as i32;
    // Rows sit together in one card, Windows 11 style.
    let top = l.rows_top + i as i32 * px(ROW_H);
    RECT { left: l.content_left, top, right: l.content_right, bottom: top + px(ROW_H) }
}

/// The sidebar's section items.
fn section_rect(l: &Layout, i: usize) -> RECT {
    let px = |v: f32| (v * l.scale).round() as i32;
    let top = px(124.0) + i as i32 * px(36.0);
    RECT { left: px(12.0), top, right: px(SIDEBAR_W - 12.0), bottom: top + px(33.0) }
}

/// The control's own rectangle(s) on the right of a row.
fn control_rects(l: &Layout, r: RECT, control: &Control, dc: Option<(HDC, HFONT)>) -> Vec<RECT> {
    let px = |v: f32| (v * l.scale).round() as i32;
    let right = r.right - px(16.0);
    let mid = (r.top + r.bottom) / 2;
    let pill = |w: i32, h: i32, right: i32| RECT { left: right - w, top: mid - h / 2, right, bottom: mid + h / 2 };
    match control {
        Control::Toggle(_) => vec![pill(px(44.0), px(24.0), right)],
        Control::Choice(options, _) => {
            // Each option as wide as its text.
            let mut rects = Vec::new();
            let mut x = right;
            // One segmented control: the options touch, inside a track.
            x -= px(3.0);
            for (label, _) in options.iter().rev() {
                let w = text_width(dc, label) + px(26.0);
                rects.push(pill(w, px(28.0), x));
                x -= w;
            }
            rects.reverse();
            rects
        }
        Control::Slider { .. } => vec![pill(px(200.0), px(24.0), right - px(56.0))],
        Control::Path => {
            let auto = pill(px(64.0), px(30.0), right);
            let change = pill(px(92.0), px(30.0), auto.left - px(6.0));
            vec![change, auto]
        }
        Control::Hotkey(text) => {
            let w = (text_width(dc, text) + px(28.0)).max(px(150.0));
            vec![pill(w, px(30.0), right)]
        }
        Control::Button(text) => vec![pill(text_width(dc, text) + px(32.0), px(32.0), right)],
        Control::Info => vec![],
        Control::Text(..) => vec![pill(px(240.0), px(32.0), right)],
    }
}

fn text_width(dc: Option<(HDC, HFONT)>, s: &str) -> i32 {
    let Some((dc, font)) = dc else { return s.chars().count() as i32 * 8 };
    unsafe {
        let old = SelectObject(dc, font.into());
        let mut w: Vec<u16> = s.encode_utf16().collect();
        let mut r = RECT::default();
        crate::util::draw_text(dc, &mut w, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old);
        r.right - r.left
    }
}

fn nav_rects(l: &Layout) -> (RECT, RECT, RECT) {
    let px = |v: f32| (v * l.scale).round() as i32;
    let bottom = l.h - px(28.0);
    let next = RECT { left: l.w - px(32.0) - px(130.0), top: bottom - px(38.0), right: l.w - px(32.0), bottom };
    let back = RECT { left: next.left - px(10.0) - px(96.0), top: next.top, right: next.left - px(10.0), bottom };
    let skip = RECT { left: px(32.0), top: next.top, right: px(32.0) + px(110.0), bottom };
    (back, next, skip)
}

fn hit_test(hwnd: HWND, x: i32, y: i32) -> Option<Hit> {
    let c = crate::cfg();
    let (mode, section) = with(|p| (p.mode, p.section))?;
    let l = layout(hwnd, mode);
    let px = |v: f32| (v * l.scale).round() as i32;
    let pt = POINT { x, y };
    let inside = |r: &RECT| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
    if mode == Mode::Settings && x < px(SIDEBAR_W) {
        return (0..SECTIONS.len()).find(|&i| inside(&section_rect(&l, i))).map(Hit::Section);
    }
    // Rows scrolled up under the header can't be clicked.
    if y < l.view_top {
        return None;
    }
    if mode != Mode::Settings {
        let (back, next, skip) = nav_rects(&l);
        let page = with(|p| p.page).unwrap_or(0);
        if inside(&next) {
            return Some(Hit::Next);
        }
        if mode == Mode::Welcome && page > 0 && inside(&back) {
            return Some(Hit::Back);
        }
        if (mode == Mode::Welcome && page + 1 < PAGES) || mode == Mode::WhatsNew {
            if inside(&skip) {
                return Some(Hit::Skip);
            }
        }
    }
    let rows = with(|p| current_rows(p, &c)).unwrap_or_default();
    let _ = section;
    let fonts = with(|p| p.fonts.as_ref().map(|f| f.1.body)).flatten();
    let dc = unsafe { GetDC(Some(hwnd)) };
    let mut hit = None;
    for (i, r) in rows.iter().enumerate() {
        let rr = row_rect(&l, i);
        let rects = control_rects(&l, rr, &r.control, fonts.map(|f| (dc, f)));
        match &r.control {
            Control::Choice(..) => {
                if let Some(o) = rects.iter().position(inside) {
                    hit = Some(Hit::Option(i, o));
                }
            }
            Control::Path => {
                if rects.first().is_some_and(inside) {
                    hit = Some(Hit::PathChange(i));
                } else if rects.get(1).is_some_and(inside) {
                    hit = Some(Hit::PathAuto(i));
                }
            }
            Control::Slider { .. } => {
                let mut t = rects[0];
                t.top -= px(8.0);
                t.bottom += px(8.0);
                if inside(&t) {
                    hit = Some(Hit::Control(i));
                }
            }
            _ => {
                if rects.iter().any(inside) {
                    hit = Some(Hit::Control(i));
                }
            }
        }
        if hit.is_some() {
            break;
        }
    }
    unsafe {
        ReleaseDC(Some(hwnd), dc);
    }
    hit
}

// --- Acting on clicks ----------------------------------------------------

fn save(key: &str, value: &str) {
    crate::save_setting(key, value);
}

fn do_action(a: Action) {
    match a {
        Action::DefaultBrowser => {
            util::shell_open("ms-settings:defaultapps");
        }
        Action::OpenPane => crate::run(Act::OpenPane),
        Action::Arrange => crate::run(Act::Arrange),
        Action::ResetDock => save("pinned", "dungaw | pane"),
        Action::ShowHidden => save("dock_hidden", ""),
        Action::WindowsStartup => {
            util::shell_open("ms-settings:startupapps");
        }
        Action::RefreshBackground => {
            crate::bgapps::refresh();
            repaint();
        }
        Action::WhatsNew => open(Mode::WhatsNew),
        Action::Tour => open(Mode::Welcome),
        Action::SettingsFile => {
            util::shell_open(&config::path().to_string_lossy());
        }
        Action::Log => {
            util::shell_open(&util::log_path().to_string_lossy());
        }
        Action::CheckUpdates => crate::updater::check(crate::main_window(), crate::WM_UPDATE_CHECKED),
        Action::InstallUpdate => crate::updater::install(crate::main_window(), crate::WM_UPDATE_STAGED),
        Action::ClearRecents => crate::recents::clear(),
        Action::RetryNewer => {
            // Give the newer version another go: it takes over from this one.
            crate::versions::clear_bad();
            if let Some(main_exe) = crate::versions::exe_dir().map(|d| d.join("Glint.exe")) {
                let _ = std::process::Command::new(main_exe).spawn();
            }
        }
        Action::Install => {
            // Glint Setup is this same exe; it takes over from here.
            if let Ok(me) = std::env::current_exe() {
                let _ = std::process::Command::new(me).arg("--install").spawn();
            }
        }
        Action::GitHub => {
            util::shell_open(REPO_URL);
        }
        Action::ResetWidgets => {
            for name in ["clock", "weather", "system", "media"] {
                crate::write_setting(&format!("widget_pos_{name}"), "auto");
            }
            save("widgets", if crate::cfg().widgets { "true" } else { "false" });
        }
    }
}

fn slider_value(l: &Layout, track: RECT, x: i32, min: i32, max: i32) -> i32 {
    let _ = l;
    let t = ((x - track.left) as f32 / (track.right - track.left).max(1) as f32).clamp(0.0, 1.0);
    min + ((max - min) as f32 * t).round() as i32
}

fn click(hwnd: HWND, hit: Hit, x: i32) {
    let c = crate::cfg();
    let Some((mode, rows)) = with(|p| (p.mode, current_rows(p, &c))) else { return };
    match hit {
        Hit::Section(i) => {
            end_edit(hwnd, true);
            // Picking a section leaves the search.
            if let Some(Some(e)) = with(|p| p.search.map(|s| s.0)) {
                if with(|p| !p.query.is_empty()).unwrap_or(false) {
                    unsafe {
                        let _ = SetWindowTextW(e, w!(""));
                    }
                }
            }
            match i {
                STARTUP => crate::startup::refresh(),
                BACKGROUND => crate::bgapps::refresh(),
                _ => {}
            }
            unsafe {
                // The background list stays live while it's showing.
                if i == BACKGROUND {
                    SetTimer(Some(hwnd), TIMER_LIVE, 4000, None);
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_LIVE);
                }
            }
            with(|p| {
                p.section = i;
                p.capture = None;
                // Each section opens at its top.
                p.scroll = 0.0;
                p.scroll_to = 0.0;
                p.hover_row = None;
                p.toggle_anim = None;
            });
        }
        Hit::Next => {
            let done = with(|p| {
                if p.mode == Mode::Welcome && p.page + 1 < PAGES {
                    p.page += 1;
                    false
                } else {
                    true
                }
            })
            .unwrap_or(true);
            if done {
                finish(hwnd, mode);
                return;
            }
        }
        Hit::Back => {
            with(|p| p.page = p.page.saturating_sub(1));
        }
        Hit::Skip => {
            if mode == Mode::WhatsNew {
                // "Open settings" on What's new.
                with(|p| {
                    p.mode = Mode::Settings;
                    p.section = 0;
                });
                unsafe {
                    let _ = SetWindowTextW(hwnd, &HSTRING::from(title(Mode::Settings)));
                }
            } else {
                finish(hwnd, mode);
                return;
            }
        }
        Hit::Option(i, o) => {
            if let Some(Control::Choice(options, _)) = rows.get(i).map(|r| &r.control) {
                if let Some((_, value)) = options.get(o) {
                    match rows[i].key {
                        "startup" => crate::startup::choose(&rows[i].id, value),
                        "bgapp" => crate::bgapps::choose(&rows[i].id, value),
                        key => save(key, value),
                    }
                }
            }
        }
        Hit::PathChange(i) => {
            if let Some(path) = pick_exe(hwnd) {
                save(rows[i].key, &path);
            }
        }
        Hit::PathAuto(i) => save(rows[i].key, "auto"),
        Hit::Control(i) => {
            let Some(r) = rows.get(i) else { return };
            match &r.control {
                Control::Toggle(v) => {
                    with(|p| p.toggle_anim = Some((i, std::time::Instant::now())));
                    crate::frames::start(hwnd, TIMER_ANIM);
                    save(r.key, if *v { "false" } else { "true" });
                }
                Control::Button(_) => {
                    if let Some(a) = r.action {
                        do_action(a);
                    }
                }
                Control::Text(value, _) => start_edit(hwnd, i, value),
                Control::Hotkey(_) => {
                    // Record the next key combination pressed.
                    crate::suspend_hotkeys();
                    with(|p| {
                        p.capture = Some(i);
                        p.capture_hint = None;
                    });
                }
                Control::Slider { min, max, .. } => {
                    let l = layout(hwnd, mode);
                    let rr = row_rect(&l, i);
                    let track = control_rects(&l, rr, &r.control, None)[0];
                    let v = slider_value(&l, track, x, *min, *max);
                    with(|p| p.slider = Some((i, v)));
                    unsafe {
                        let _ = SetCapture(hwnd);
                    }
                }
                _ => {}
            }
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Opens a text box over a Text row's field.
fn start_edit(hwnd: HWND, i: usize, value: &str) {
    end_edit(hwnd, true);
    let mode = with(|p| p.mode).unwrap_or(Mode::Settings);
    let l = layout(hwnd, mode);
    let rr = row_rect(&l, i);
    let c = crate::cfg();
    let Some(Some(control)) = with(|p| current_rows(p, &c).get(i).map(|r| r.control.clone())) else { return };
    let field = control_rects(&l, rr, &control, None)[0];
    let px = |v: f32| (v * l.scale).round() as i32;
    let font = with(|p| p.fonts.as_ref().map(|f| f.1.body)).flatten();
    unsafe {
        let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok().map(Into::into);
        let line_h = px(20.0);
        let Ok(edit) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            &HSTRING::from(value),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            field.left + px(12.0),
            (field.top + field.bottom) / 2 - line_h / 2,
            field.right - field.left - px(24.0),
            line_h,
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
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(edit, Some(edit_proc), 1, 0);
        let len = value.encode_utf16().count();
        SendMessageW(edit, windows::Win32::UI::Controls::EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(len as isize)));
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(edit));
        with(|p| p.editing = Some((i, edit)));
    }
}

/// Closes the text box, saving what was typed unless cancelled.
fn end_edit(hwnd: HWND, save_it: bool) {
    let Some(Some((i, edit))) = with(|p| p.editing.take()) else { return };
    let typed = unsafe {
        let mut buf = vec![0u16; 512];
        let n = GetWindowTextW(edit, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..n])
    };
    unsafe {
        let _ = DestroyWindow(edit);
    }
    if save_it {
        let c = crate::cfg();
        if let Some(Some(key)) = with(|p| current_rows(p, &c).get(i).map(|r| r.key)) {
            save(key, typed.trim());
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN if wp.0 == 0x0D || wp.0 == 0x1B => {
            let parent = GetParent(hwnd).unwrap_or_default();
            let _ = PostMessageW(Some(parent), WM_EDIT_DONE, WPARAM((wp.0 == 0x0D) as usize), LPARAM(0));
            LRESULT(0)
        }
        // No beep for Enter and Esc.
        WM_CHAR if wp.0 == 0x0D || wp.0 == 0x1B => LRESULT(0),
        _ => windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wp, lp),
    }
}

fn finish(hwnd: HWND, mode: Mode) {
    if mode == Mode::Welcome {
        util::reg_set_dword(GLINT_KEY, "WelcomeDone", 1);
    }
    util::reg_set_string(GLINT_KEY, "SeenVersion", &util::version());
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

fn pick_exe(owner: HWND) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let filter: Vec<u16> = "Programs (*.exe)\0*.exe\0\0".encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    unsafe { GetOpenFileNameW(&mut ofn).as_bool().then(|| util::from_wide(&buf)) }
}

/// The name a key is written with in settings, if it can be a shortcut key.
fn key_name(vk: u32) -> Option<String> {
    Some(match vk {
        0x41..=0x5A | 0x30..=0x39 => char::from_u32(vk)?.to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x20 => "Space".into(),
        0x0D => "Enter".into(),
        0x09 => "Tab".into(),
        0xC0 => "`".into(),
        _ => return None,
    })
}

fn held_modifiers() -> String {
    let down = |vk: i32| unsafe { GetKeyState(vk) } < 0;
    let mut parts = Vec::new();
    if down(VK_CONTROL.0 as i32) {
        parts.push("Ctrl");
    }
    if down(VK_MENU.0 as i32) {
        parts.push("Alt");
    }
    if down(VK_SHIFT.0 as i32) {
        parts.push("Shift");
    }
    if down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32) {
        parts.push("Win");
    }
    parts.join("+")
}

/// A key pressed while recording a shortcut. Returns true if handled.
fn capture_key(hwnd: HWND, vk: u32) -> bool {
    let Some(i) = with(|p| p.capture).flatten() else { return false };
    let c = crate::cfg();
    let Some(key) = with(|p| current_rows(p, &c).get(i).map(|r| r.key)).flatten() else { return false };
    let modifier = matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5);
    let mut done = false;
    if vk == VK_ESCAPE.0 as u32 {
        done = true;
        crate::resume_hotkeys();
    } else if vk == VK_BACK.0 as u32 || vk == VK_DELETE.0 as u32 {
        save(key, "none");
        done = true;
    } else if !modifier {
        let mods = held_modifiers();
        match key_name(vk) {
            Some(name) => {
                let text = if mods.is_empty() { name } else { format!("{mods}+{name}") };
                if config::parse_hotkey(&text).is_some() {
                    save(key, &text);
                    done = true;
                } else {
                    with(|p| p.capture_hint = Some("Add Ctrl, Alt, Shift or Win"));
                }
            }
            None => {
                with(|p| p.capture_hint = Some("Use a letter, digit, F-key, Space, Enter, Tab or `"));
            }
        }
    }
    if done {
        with(|p| {
            p.capture = None;
            p.capture_hint = None;
        });
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    true
}

// --- Window procedure ----------------------------------------------------

fn mouse(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let (x, y) = mouse(lp);
            // Dragging a slider.
            if let Some((i, _)) = with(|p| p.slider).flatten() {
                let c = crate::cfg();
                let mode = with(|p| p.mode).unwrap_or(Mode::Settings);
                let rows = with(|p| current_rows(p, &c)).unwrap_or_default();
                if let Some(Control::Slider { min, max, .. }) = rows.get(i).map(|r| r.control.clone()) {
                    let l = layout(hwnd, mode);
                    let track = control_rects(&l, row_rect(&l, i), &rows[i].control, None)[0];
                    let v = slider_value(&l, track, x, min, max);
                    with(|p| p.slider = Some((i, v)));
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            let hit = hit_test(hwnd, x, y);
            // The row under the pointer, for its soft highlight.
            let row = {
                let mode = with(|p| p.mode).unwrap_or(Mode::Settings);
                let l = layout(hwnd, mode);
                let c = crate::cfg();
                let n = with(|p| current_rows(p, &c).len()).unwrap_or(0);
                (0..n).find(|&i| {
                    let r = row_rect(&l, i);
                    y >= l.view_top && x >= r.left && x < r.right && y >= r.top && y < r.bottom
                })
            };
            if with(|p| std::mem::replace(&mut p.hover_row, row) != row).unwrap_or(false) {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            let changed = with(|p| {
                if !p.tracking {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut t);
                    p.tracking = true;
                }
                let changed = p.hover != hit;
                p.hover = hit;
                changed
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
                p.hover = None;
                p.hover_row = None;
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if with(|p| p.mode) == Some(Mode::Settings) {
                end_edit(hwnd, true);
                let notches = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
                let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
                scroll_by(hwnd, -notches * ROW_H * 1.5 * scale);
            }
            LRESULT(0)
        }
        m if m == crate::frames::message() && m != 0 => {
            for id in crate::frames::due(hwnd) {
                proc_(hwnd, WM_TIMER, WPARAM(id), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_ANIM => {
            anim_tick(hwnd);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_LIVE => {
            // Scanned on a worker, then repainted here.
            static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !BUSY.swap(true, std::sync::atomic::Ordering::Relaxed) {
                let h = hwnd.0 as isize;
                std::thread::spawn(move || {
                    crate::bgapps::refresh();
                    BUSY.store(false, std::sync::atomic::Ordering::Relaxed);
                    let _ = PostMessageW(Some(HWND(h as *mut _)), WM_LIVE_DONE, WPARAM(0), LPARAM(0));
                });
            }
            LRESULT(0)
        }
        WM_LIVE_DONE => {
            if with(|p| p.section == BACKGROUND && p.query.is_empty()).unwrap_or(false) {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            // A bigger window may need less scrolling.
            let c = crate::cfg();
            let n = with(|p| current_rows(p, &c).len()).unwrap_or(0);
            let max = max_scroll(hwnd, n);
            with(|p| {
                p.scroll = p.scroll.min(max);
                p.scroll_to = p.scroll_to.min(max);
            });
            end_edit(hwnd, true);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            let s = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            // Tall enough for every section in the sidebar (plus the title bar).
            let sidebar = 124.0 + SECTIONS.len() as f32 * 36.0 + 20.0 + 40.0;
            mm.ptMinTrackSize = POINT { x: (780.0 * s) as i32, y: (sidebar * s) as i32 };
            LRESULT(0)
        }
        WM_PLACE_SEARCH => {
            place_search(hwnd);
            LRESULT(0)
        }
        WM_EDIT_DONE => {
            end_edit(hwnd, wp.0 == 1);
            LRESULT(0)
        }
        WM_COMMAND => {
            if (wp.0 & 0xFFFF) == SEARCH_ID {
                match (wp.0 >> 16) as u32 {
                    EN_CHANGE => search_changed(hwnd),
                    // Its frame lights up while typing.
                    EN_SETFOCUS | EN_KILLFOCUS => {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            // The text box lost focus: keep what was typed.
            if (wp.0 >> 16) as u32 == EN_KILLFOCUS {
                end_edit(hwnd, true);
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wp.0 as *mut _);
            SetTextColor(dc, TEXT);
            SetBkColor(dc, ROW_SEL);
            LRESULT(with(|p| p.edit_brush).unwrap_or_default().0 as isize)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse(lp);
            end_edit(hwnd, true);
            // Clicking elsewhere stops recording a shortcut.
            if with(|p| p.capture.take().is_some()).unwrap_or(false) {
                crate::resume_hotkeys();
            }
            if let Some(hit) = hit_test(hwnd, x, y) {
                click(hwnd, hit, x);
            } else {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some((i, v)) = with(|p| p.slider.take()).flatten() {
                let _ = ReleaseCapture();
                let c = crate::cfg();
                if let Some(key) = with(|p| current_rows(p, &c).get(i).map(|r| r.key)).flatten() {
                    save(key, &v.to_string());
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if capture_key(hwnd, wp.0 as u32) {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_SYSCHAR | WM_CHAR if with(|p| p.capture.is_some()).unwrap_or(false) => LRESULT(0),
        WM_KILLFOCUS => {
            if with(|p| p.capture.take().is_some()).unwrap_or(false) {
                crate::resume_hotkeys();
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            let mode = with(|p| p.mode).unwrap_or(Mode::Settings);
            if mode == Mode::Welcome {
                util::reg_set_dword(GLINT_KEY, "WelcomeDone", 1);
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            crate::frames::stop_all(hwnd);
            // Settings is the heaviest window: hand its memory back after.
            util::trim_memory();
            if with(|p| p.capture.is_some()).unwrap_or(false) {
                crate::resume_hotkeys();
            }
            if let Some(b) = with(|p| p.edit_brush) {
                let _ = DeleteObject(b.into());
            }
            if let Some(Some((_, f))) = with(|p| p.fonts.take()) {
                for h in f.all() {
                    let _ = DeleteObject(h.into());
                }
            }
            PANEL.with(|p| *p.borrow_mut() = None);
            util::trim_memory();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// --- Painting --------------------------------------------------------------

fn make_fonts(scale: f32) -> Fonts {
    let font = |px: f32, weight: i32| unsafe {
        CreateFontW(
            -((px * scale).round() as i32),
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
            crate::gfx::pick_face(w!("Segoe UI"), -((px * scale).round() as i32)))
    };
    Fonts {
        title: font(26.0, 600),
        head: font(14.0, 600),
        body: font(13.5, 400),
        small: font(12.0, 400),
        icon: crate::gfx::icon_font(-((17.0 * scale).round() as i32), crate::gfx::Weight::Regular),
        brand: font(17.0, 700),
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

unsafe fn round_outline(dc: HDC, r: RECT, radius: i32, color: COLORREF) {
    crate::gfx::round_outline(dc, r, radius, color, 1.5);
}

unsafe fn text(dc: HDC, s: &str, mut r: RECT, font: HFONT, color: COLORREF, flags: DRAW_TEXT_FORMAT) {
    SelectObject(dc, font.into());
    SetTextColor(dc, color);
    let mut w: Vec<u16> = s.encode_utf16().collect();
    crate::util::draw_text(dc, &mut w, &mut r, flags | DT_NOPREFIX);
}

/// Wrapped text; returns the height it took.
unsafe fn paragraph(dc: HDC, s: &str, r: RECT, font: HFONT, color: COLORREF) -> i32 {
    SelectObject(dc, font.into());
    let mut w: Vec<u16> = s.encode_utf16().collect();
    let mut m = r;
    crate::util::draw_text(dc, &mut w, &mut m, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
    text(dc, s, r, font, color, DT_WORDBREAK | DT_LEFT);
    m.bottom - m.top
}

unsafe fn pill_button(dc: HDC, r: RECT, label: &str, font: HFONT, primary: bool, hot: bool, scale: f32) {
    let radius = (r.bottom - r.top).min((10.0 * scale) as i32 * 2);
    let bg = match (primary, hot) {
        (true, false) => ACCENT,
        (true, true) => COLORREF(255 | (190 << 8) | (90 << 16)),
        (false, true) => COLORREF(56 | (52 << 8) | (46 << 16)),
        (false, false) => ROW_SEL,
    };
    round_fill(dc, r, radius, bg);
    if !primary {
        crate::gfx::round_outline(dc, r, radius, CARD_EDGE, scale.max(1.0));
    }
    text(dc, label, r, font, if primary { BG } else { TEXT }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let Some(mode) = with(|p| p.mode) else {
        let _ = EndPaint(hwnd, &ps);
        return;
    };
    let l = layout(hwnd, mode);
    let px = |v: f32| (v * l.scale).round() as i32;
    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, l.w.max(1), l.h.max(1));
    let old = SelectObject(mem, bmp.into());
    SetBkMode(mem, TRANSPARENT);
    fill(mem, RECT { left: 0, top: 0, right: l.w, bottom: l.h }, BG);

    // Fonts for this scale.
    let need = with(|p| p.fonts.as_ref().is_none_or(|(s, _)| *s != l.scale)).unwrap_or(false);
    if need {
        let f = make_fonts(l.scale);
        if let Some(Some((_, old))) = with(|p| p.fonts.replace((l.scale, f))) {
            for h in old.all() {
                let _ = DeleteObject(h.into());
            }
        }
    }
    let Some(Some((title_f, head_f, body_f, small_f, icon_f, brand_f))) =
        with(|p| p.fonts.as_ref().map(|(_, f)| (f.title, f.head, f.body, f.small, f.icon, f.brand)))
    else {
        let _ = EndPaint(hwnd, &ps);
        return;
    };
    let c = crate::cfg();
    let (section, page, hover, slider, capture, hint) =
        with(|p| (p.section, p.page, p.hover, p.slider, p.capture, p.capture_hint)).unwrap_or((0, 0, None, None, None, None));

    match mode {
        // Drawn after the rows (below), so rows scroll under the header.
        Mode::Settings => {}
        Mode::Welcome => {
            let (title_s, paras, _) = welcome_page(page, &c);
            // A little glint, then the page.
            draw_glint(mem, l.content_left + px(14.0), px(58.0), l.scale);
            text(mem, title_s, RECT { left: l.content_left, top: px(88.0), right: l.content_right, bottom: px(124.0) }, title_f, TEXT, DT_SINGLELINE | DT_VCENTER);
            let mut y = px(136.0);
            for p in paras {
                let h = paragraph(mem, p, RECT { left: l.content_left, top: y, right: l.content_right, bottom: l.h }, body_f, DIM);
                y += h + px(10.0);
            }
            // Page dots.
            let dots_y = l.h - px(48.0);
            for i in 0..PAGES {
                let cx = l.w / 2 - px(40.0) + i as i32 * px(20.0);
                let (wd, color) = if i == page { (px(14.0), ACCENT) } else { (px(6.0), LINE) };
                round_fill(mem, RECT { left: cx - wd / 2, top: dots_y - px(3.0), right: cx + wd / 2, bottom: dots_y + px(3.0) }, px(6.0), color);
            }
        }
        Mode::WhatsNew => {
            draw_glint(mem, l.content_left + px(14.0), px(58.0), l.scale);
            text(
                mem,
                &format!("What's new in Glint {}", util::version()),
                RECT { left: l.content_left, top: px(88.0), right: l.content_right, bottom: px(124.0) },
                title_f,
                TEXT,
                DT_SINGLELINE | DT_VCENTER,
            );
            let mut y = px(140.0);
            for item in WHATS_NEW {
                round_fill(mem, RECT { left: l.content_left, top: y + px(8.0), right: l.content_left + px(6.0), bottom: y + px(14.0) }, px(6.0), ACCENT);
                let h = paragraph(mem, item, RECT { left: l.content_left + px(18.0), top: y, right: l.content_right, bottom: l.h }, body_f, TEXT);
                y += h + px(12.0);
            }
        }
    }

    // Rows (settings, or the tour's setup page): one card, rows divided by
    // hairlines. Only the rows in view are drawn.
    let rows = with(|p| current_rows(p, &c)).unwrap_or_default();
    let hover_row = with(|p| p.hover_row).flatten();
    let toggle_anim = with(|p| p.toggle_anim).flatten();
    let l2 = Layout { ..l };
    let shapes = crate::gfx::batch(mem);
    if !rows.is_empty() {
        let first = row_rect(&l2, 0);
        let last = row_rect(&l2, rows.len() - 1);
        let card = RECT { top: first.top, bottom: last.bottom, ..first };
        round_fill(mem, card, px(16.0), CARD_EDGE);
        let inner = RECT { left: card.left + 1, top: card.top + 1, right: card.right - 1, bottom: card.bottom - 1 };
        round_fill(mem, inner, px(15.0), CARD);
    }
    for (i, r) in rows.iter().enumerate() {
        let rr = row_rect(&l2, i);
        if rr.bottom < l2.view_top || rr.top > l.h {
            continue;
        }
        if hover_row == Some(i) && r.control.clone_is_interactive() {
            let inset = px(4.0);
            round_fill(mem, RECT { left: rr.left + inset, top: rr.top + inset, right: rr.right - inset, bottom: rr.bottom - inset }, px(10.0), CARD_HOT);
        }
        if i > 0 {
            fill(mem, RECT { left: rr.left + px(18.0), top: rr.top, right: rr.right - px(18.0), bottom: rr.top + 1 }, CARD_EDGE);
        }
        let rects = control_rects(&l2, rr, &r.control, Some((mem, body_f)));
        let ctrl_left = rects.first().map(|r| r.left).unwrap_or(rr.right) - px(16.0);
        let text_r = RECT { left: rr.left + px(20.0), top: rr.top, right: ctrl_left, bottom: rr.bottom };
        let mid = (rr.top + rr.bottom) / 2;
        if r.desc.is_empty() {
            text(mem, &r.label, text_r, head_f, TEXT, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        } else {
            text(mem, &r.label, RECT { bottom: mid + px(1.0), top: mid - px(21.0), ..text_r }, head_f, TEXT, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
            text(mem, &r.desc, RECT { top: mid + px(3.0), bottom: mid + px(22.0), ..text_r }, small_f, DIM, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        }
        let hot = |h: Hit| hover == Some(h);
        match &r.control {
            Control::Toggle(on) => {
                let t = rects[0];
                // Slides over TOGGLE_MS after a click.
                let mut pos = if *on { 1.0 } else { 0.0 };
                if let Some((ai, started)) = toggle_anim {
                    if ai == i {
                        let k = (started.elapsed().as_secs_f32() * 1000.0 / TOGGLE_MS).min(1.0);
                        let k = 1.0 - (1.0 - k).powi(3);
                        pos = if *on { k } else { 1.0 - k };
                    }
                }
                let h = t.bottom - t.top;
                if pos > 0.5 {
                    round_fill(mem, t, h, if hot(Hit::Control(i)) { COLORREF(255 | (190 << 8) | (90 << 16)) } else { ACCENT });
                } else {
                    round_fill(mem, t, h, if hot(Hit::Control(i)) { HOT } else { CARD });
                    crate::gfx::round_outline(mem, t, h, DIM, (1.0 * l.scale).max(1.0));
                }
                let k = h - px(if pos > 0.5 { 8.0 } else { 10.0 });
                let travel = (t.right - t.left) - h;
                let cx = t.left + h / 2 + (travel as f32 * pos) as i32;
                let cy = (t.top + t.bottom) / 2;
                round_fill(mem, RECT { left: cx - k / 2, top: cy - k / 2, right: cx + k / 2, bottom: cy + k / 2 }, k, if pos > 0.5 { BG } else { DIM });
            }
            Control::Choice(options, current) => {
                // A segmented control: a track, the chosen segment lit.
                if let (Some(a), Some(z)) = (rects.first(), rects.last()) {
                    let track = RECT { left: a.left - px(3.0), top: a.top - px(3.0), right: z.right + px(3.0), bottom: a.bottom + px(3.0) };
                    round_fill(mem, track, track.bottom - track.top, SIDEBAR_BG);
                    crate::gfx::round_outline(mem, track, track.bottom - track.top, CARD_EDGE, (1.0 * l.scale).max(1.0));
                }
                for (o, ((label, value), rect)) in options.iter().zip(&rects).enumerate() {
                    let selected = value == current;
                    if selected {
                        round_fill(mem, *rect, rect.bottom - rect.top, ACCENT);
                    } else if hot(Hit::Option(i, o)) {
                        round_fill(mem, *rect, rect.bottom - rect.top, HOT);
                    }
                    text(mem, label, *rect, body_f, if selected { BG } else { TEXT }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }
            }
            Control::Slider { min, max, value, unit } => {
                let t = rects[0];
                let v = slider.filter(|(si, _)| *si == i).map(|(_, v)| v).unwrap_or(*value);
                let frac = (v - min) as f32 / (max - min).max(1) as f32;
                let ty = (t.top + t.bottom) / 2;
                round_fill(mem, RECT { left: t.left, top: ty - px(2.0), right: t.right, bottom: ty + px(2.0) }, px(4.0), CARD_EDGE);
                let kx = t.left + ((t.right - t.left) as f32 * frac) as i32;
                round_fill(mem, RECT { left: t.left, top: ty - px(2.0), right: kx, bottom: ty + px(2.0) }, px(4.0), ACCENT);
                let k = px(18.0);
                round_fill(mem, RECT { left: kx - k / 2, top: ty - k / 2, right: kx + k / 2, bottom: ty + k / 2 }, k, TEXT);
                let dot = px(8.0);
                round_fill(mem, RECT { left: kx - dot / 2, top: ty - dot / 2, right: kx + dot / 2, bottom: ty + dot / 2 }, dot, ACCENT);
                text(mem, &format!("{v}{unit}"), RECT { left: t.right + px(10.0), top: t.top, right: rr.right - px(12.0), bottom: t.bottom }, body_f, TEXT, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
            }
            Control::Path => {
                pill_button(mem, rects[0], "Change\u{2026}", body_f, false, hot(Hit::PathChange(i)), l.scale);
                pill_button(mem, rects[1], "Auto", body_f, false, hot(Hit::PathAuto(i)), l.scale);
            }
            Control::Hotkey(current) => {
                let t = rects[0];
                let recording = capture == Some(i);
                let label = if recording {
                    let held = held_modifiers();
                    if held.is_empty() { "Press keys\u{2026}".to_string() } else { format!("{held}+\u{2026}") }
                } else {
                    current.clone()
                };
                round_fill(mem, t, px(10.0), if recording || hot(Hit::Control(i)) { HOT } else { SIDEBAR_BG });
                crate::gfx::round_outline(mem, t, px(10.0), if recording { ACCENT } else { CARD_EDGE }, (1.0 * l.scale).max(1.0));
                text(mem, &label, t, body_f, if recording { ACCENT } else { TEXT }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
            Control::Button(label) => pill_button(mem, rects[0], label, body_f, false, hot(Hit::Control(i)), l.scale),
            Control::Info => {}
            Control::Text(value, placeholder) => {
                let t = rects[0];
                let editing = with(|p| p.editing.map(|e| e.0)).flatten() == Some(i);
                round_fill(mem, t, px(10.0), if hot(Hit::Control(i)) && !editing { HOT } else { ROW_SEL });
                if editing {
                    round_outline(mem, t, px(10.0), ACCENT);
                } else {
                    crate::gfx::round_outline(mem, t, px(10.0), CARD_EDGE, (1.0 * l.scale).max(1.0));
                    let (shown, color) = if value.is_empty() { (*placeholder, DIM) } else { (value.as_str(), TEXT) };
                    let tr = RECT { left: t.left + px(12.0), right: t.right - px(12.0), ..t };
                    text(mem, shown, tr, body_f, color, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                }
            }
        }
    }

    if mode == Mode::Settings {
        // The fixed header: rows scroll beneath it.
        let sidebar_r = px(SIDEBAR_W);
        fill(mem, RECT { left: sidebar_r, top: 0, right: l.w, bottom: l2.view_top }, BG);
        let head = RECT { left: l.content_left, top: px(30.0), right: l.content_right, bottom: px(68.0) };
        let query = with(|p| p.query.trim().to_string()).unwrap_or_default();
        let sub = RECT { top: px(68.0), bottom: px(92.0), ..head };
        if query.is_empty() {
            text(mem, SECTIONS[section], head, title_f, TEXT, DT_SINGLELINE | DT_VCENTER);
            text(mem, SECTION_INFO.get(section).map(|i| i.1).unwrap_or(""), sub, body_f, DIM, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        } else {
            text(mem, "Search", head, title_f, TEXT, DT_SINGLELINE | DT_VCENTER);
            let found = match rows.len() {
                0 => format!("Nothing matches \u{201C}{query}\u{201D}"),
                1 => format!("1 setting matches \u{201C}{query}\u{201D}"),
                n => format!("{n} settings match \u{201C}{query}\u{201D}"),
            };
            text(mem, &found, sub, body_f, DIM, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        }
        let scrolled = with(|p| p.scroll).unwrap_or(0.0) > 0.5;
        if scrolled {
            fill(mem, RECT { left: sidebar_r + 1, top: l2.view_top - 1, right: l.w, bottom: l2.view_top }, CARD_EDGE);
        }
        // An overlay scrollbar when the section is taller than the window.
        let max = max_scroll(hwnd, rows.len());
        if max > 0.0 {
            let view_h = (l.h - l2.view_top) as f32;
            let total = view_h + max;
            let thumb_h = (view_h * view_h / total).max(px(32.0) as f32);
            let pos = with(|p| p.scroll).unwrap_or(0.0) / max;
            let y = l2.view_top as f32 + px(6.0) as f32 + (view_h - thumb_h - px(12.0) as f32) * pos;
            let x = l.w - px(8.0);
            round_fill(mem, RECT { left: x, top: y as i32, right: x + px(4.0), bottom: (y + thumb_h) as i32 }, px(4.0), CARD_EDGE);
        }

        // Sidebar: the brand, then each section with its icon.
        fill(mem, RECT { left: 0, top: 0, right: sidebar_r, bottom: l.h }, SIDEBAR_BG);
        fill(mem, RECT { left: sidebar_r, top: 0, right: sidebar_r + 1, bottom: l.h }, LINE);
        draw_glint(mem, px(36.0), px(46.0), l.scale * 0.8);
        text(mem, "Glint", RECT { left: px(60.0), top: px(28.0), right: sidebar_r - px(12.0), bottom: px(50.0) }, brand_f, TEXT, DT_SINGLELINE | DT_VCENTER);
        text(mem, &format!("Version {}", util::version()), RECT { left: px(60.0), top: px(48.0), right: sidebar_r - px(12.0), bottom: px(66.0) }, small_f, DIM, DT_SINGLELINE | DT_VCENTER);
        // The search box: its frame here, the text box itself is a child window.
        let sr = search_rect(&l);
        let focused = with(|p| p.search.is_some_and(|s| unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() } == s.0)).unwrap_or(false);
        round_fill(mem, sr, px(10.0), ROW_SEL);
        crate::gfx::round_outline(mem, sr, px(10.0), if focused { ACCENT } else { CARD_EDGE }, (1.0 * l.scale).max(1.0));
        text(mem, glyphs::MAGNIFYING_GLASS, RECT { left: sr.left + px(6.0), right: sr.left + px(32.0), ..sr }, icon_f, DIM, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        let placed = with(|p| p.search.map(|s| (s.1, s.2))).flatten();
        if placed != Some((sr, body_f.0 as isize)) {
            let _ = PostMessageW(Some(hwnd), WM_PLACE_SEARCH, WPARAM(0), LPARAM(0));
        }
        let searching = !query.is_empty();
        for (i, name) in SECTIONS.iter().enumerate() {
            let r = section_rect(&l, i);
            let selected = i == section && !searching;
            if selected {
                round_fill(mem, r, px(16.0), ROW_SEL);
                round_fill(mem, RECT { left: r.left, top: r.top + px(10.0), right: r.left + px(3.0), bottom: r.bottom - px(10.0) }, px(3.0), ACCENT);
            } else if hover == Some(Hit::Section(i)) {
                round_fill(mem, r, px(16.0), CARD);
            }
            let icon = SECTION_INFO.get(i).map(|x| x.0).unwrap_or("");
            let ir = RECT { left: r.left + px(14.0), right: r.left + px(40.0), ..r };
            text(mem, icon, ir, icon_f, if selected { ACCENT } else { DIM }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            let tr = RECT { left: r.left + px(48.0), ..r };
            text(mem, name, tr, if selected { head_f } else { body_f }, if selected { TEXT } else { DIM }, DT_SINGLELINE | DT_VCENTER);
        }
    }
    drop(shapes);

    // Shortcut recording help under the rows.
    if capture.is_some() {
        let y = l2.rows_top + rows.len() as i32 * px(ROW_H) + px(10.0);
        let msg = hint.unwrap_or("Press the new shortcut. Esc cancels, Backspace turns it off.");
        text(mem, msg, RECT { left: l.content_left + px(4.0), top: y, right: l.content_right, bottom: y + px(24.0) }, small_f, if hint.is_some() { ACCENT } else { DIM }, DT_SINGLELINE | DT_VCENTER);
    }

    // Tour / What's new buttons.
    if mode != Mode::Settings {
        let (back, next, skip) = nav_rects(&l);
        let next_label = match mode {
            Mode::WhatsNew => "Got it",
            _ if page + 1 == PAGES => "Get started",
            _ => "Next",
        };
        pill_button(mem, next, next_label, head_f, true, hover == Some(Hit::Next), l.scale);
        if mode == Mode::Welcome && page > 0 {
            pill_button(mem, back, "Back", body_f, false, hover == Some(Hit::Back), l.scale);
        }
        let skip_label = match mode {
            Mode::WhatsNew => Some("Open settings"),
            _ if page + 1 < PAGES => Some("Skip tour"),
            _ => None,
        };
        if let Some(s) = skip_label {
            text(mem, s, skip, body_f, if hover == Some(Hit::Skip) { TEXT } else { DIM }, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        }
    }

    let _ = BitBlt(hdc, 0, 0, l.w, l.h, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}

/// Glint's four-point star, drawn.
unsafe fn draw_glint(dc: HDC, cx: i32, cy: i32, scale: f32) {
    let star = |long: f32, short: f32, color: COLORREF| {
        let pts: Vec<(f32, f32)> = (0..8)
            .map(|i| {
                let a = std::f32::consts::FRAC_PI_4 * i as f32 - std::f32::consts::FRAC_PI_2;
                let r = if i % 2 == 0 { long } else { short } * scale;
                (cx as f32 + r * a.cos(), cy as f32 + r * a.sin())
            })
            .collect();
        crate::gfx::polygon(dc, &pts, color);
    };
    star(18.0, 4.0, ACCENT);
    star(7.0, 2.0, COLORREF(255 | (226 << 8) | (170 << 16)));
}
