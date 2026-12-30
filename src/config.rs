// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Settings: %APPDATA%\Glint\glint.ini, plain `key = value` lines.

use std::path::PathBuf;

use crate::util;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Layout {
    /// Pane on the left, Dungaw on the right.
    Split,
    Dungaw,
    Pane,
    None,
}

impl Layout {
    pub fn needs_pane(self) -> bool {
        matches!(self, Layout::Split | Layout::Pane)
    }
    pub fn needs_dungaw(self) -> bool {
        matches!(self, Layout::Split | Layout::Dungaw)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ClockLayout {
    TimeOnTop,
    DateOnTop,
    OneLine,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub dungaw: Option<PathBuf>,
    pub pane: Option<PathBuf>,
    pub layout: Layout,
    pub pane_width: u32,
    pub gap: i32,
    /// Glint's dock replaces Windows' taskbar and desktop icons.
    pub takeover: bool,
    /// Dock apps: "dungaw", "pane", an exe path, or a shell:AppsFolder\… id.
    pub pinned: Vec<String>,
    /// Programs or app ids never shown in the dock (lowercase).
    pub dock_hidden: Vec<String>,
    /// Startup apps Glint starts itself, a while after sign-in (ids from startup.rs).
    pub startup_later: Vec<String>,
    /// Seconds after Glint starts before the first of them.
    pub startup_delay: i32,
    /// Background programs ended once unused for `bg_idle_minutes` (file names, lowercase).
    pub bg_end_unused: Vec<String>,
    pub bg_idle_minutes: i32,
    /// A tap of the Windows key opens Glint's start menu (with takeover on).
    pub windows_key_glint: bool,
    /// The dock's size: 0.85 (small), 1.0 (medium) or 1.25 (large).
    pub dock_size: f32,
    /// Slide the dock away while the app in front is maximized.
    pub dock_autohide: bool,
    /// Show what's playing in the dock.
    pub dock_media: bool,
    /// Tint the dock's media part with the album cover's colour.
    pub media_tint: bool,
    /// Live window previews when hovering an open app in the dock.
    pub previews: bool,
    /// Wi-Fi, sound and battery in their own pill next to the ^.
    pub status_pill: bool,
    /// How roomy the dock is side to side: 1.0 (compact), 1.15
    /// (comfortable) or 1.3 (wide).
    pub dock_width: f32,
    /// Space between the dock's icons and its edges, in pixels at 100%.
    pub dock_padding: i32,
    /// Icons grow as the pointer passes over them.
    pub dock_magnify: bool,
    /// The dock animates its width and slides icons into place.
    pub dock_animate: bool,
    /// The dock's clock: time over date, date over time, or one line.
    pub clock_layout: ClockLayout,
    /// Open the start menu ("Get Started") when Glint starts.
    pub start_menu_on_launch: bool,
    /// Minimize other windows when Glint starts (the switch to Glint).
    pub minimize_on_start: bool,
    /// Close other widget apps when Glint starts, and which ones.
    pub close_widget_apps: bool,
    /// Look for new releases on GitHub every morning and evening.
    pub check_updates: bool,
    pub close_on_start: Vec<String>,
    /// Desktop widgets: all on/off, then each one.
    pub widgets: bool,
    pub widget_clock: bool,
    pub widget_weather: bool,
    pub widget_system: bool,
    pub widget_media: bool,
    /// Where each widget was dragged to (screen x, y), by name.
    pub widget_pos: Vec<(String, (i32, i32))>,
    /// The weather widget's city, and °F instead of °C.
    pub weather_city: String,
    pub weather_fahrenheit: bool,
    pub start_at_login: bool,
    pub fast_startup: bool,
    pub search_url: String,
    /// Leave the search shortcut to full-screen apps and games (Ctrl+Space
    /// is sprint and jump in Minecraft).
    pub search_leave_games: bool,
    pub hotkey_search: Option<Hotkey>,
    pub hotkey_arrange: Option<Hotkey>,
    pub hotkey_taskbar: Option<Hotkey>,
    /// Lines Glint couldn't use, to tell the user about.
    pub problems: Vec<String>,
}

const DEFAULT_FILE: &str = r#"# Glint settings. Save this file, then choose "Reload settings" from
# Glint's tray icon (or restart Glint).

# Where the apps are. "auto" looks in their usual install folders.
dungaw = auto
pane = auto

# What Arrange (Ctrl+Alt+A) puts on screen:
#   split  = Pane on the left, Dungaw on the right
#   dungaw = Dungaw full screen
#   pane   = Pane full screen
layout = split
# Pane's share of the screen in the split layout, in percent.
pane_width = 36
# Space around and between the windows, in pixels (0 for none).
gap = 8

# Glint takes over the screen: its dock replaces the Windows taskbar and
# the desktop icons are hidden. Ctrl+Alt+B switches back and forth, and
# quitting Glint always brings Windows' own taskbar back.
takeover = true
# Apps kept in the dock, in order, separated by |. Use dungaw, pane, a
# program's path, or right-click an app in the dock and choose "Keep in dock".
pinned = dungaw | pane
# Programs never shown in the dock, separated by |: a program's file name
# (updater.exe), its path, or an app id. Right-click an app in the dock and
# choose "Don't show in dock" to add one.
dock_hidden =

# Startup apps Glint starts itself, startup_delay seconds after it starts and
# a few seconds apart (Settings › Startup, "Later"). Windows doesn't start them.
startup_later =
startup_delay = 20
# Background programs Glint ends once they've had no window for
# bg_idle_minutes (Settings › Background apps, "End when unused").
bg_end_unused =
bg_idle_minutes = 30
# What a tap of the Windows key opens while Glint's dock is on: glint (its
# start menu) or windows (Windows' Start). Win+E, Win+L etc. always work.
windows_key = glint
# The dock: small, medium or large; slide away for full-screen apps (games,
# full-screen video; maximized windows keep it); show what's playing.
dock_size = medium
dock_autohide = true
dock_media = true
# Colour the music part of the dock from the album cover.
media_tint = true
# Live previews of an app's windows when you hover it in the dock.
previews = true
# Wi-Fi, sound and battery next to the ^ (off: inside the ^ popup).
status_pill = true
# How roomy the dock is side to side: compact, comfortable or wide; the
# space around its icons in pixels (4-24); icons growing under the pointer;
# the dock animating as apps come and go.
dock_width = wide
dock_padding = 15
dock_magnify = true
dock_animate = true
# The dock's clock: time (time over date), date (date over time) or line.
clock_layout = time
# Open the start menu, with your recents, when Glint starts.
start_menu_on_launch = true

# Minimize all windows when Glint starts (and after it updates).
minimize_on_start = true
# Close other widget apps when Glint starts (Glint has its own widgets).
close_widget_apps = true
# Look for a new Glint on GitHub every morning and evening.
check_updates = true
close_on_start = Widgets.exe | WidgetService.exe | WidgetBoard.exe | Rainmeter.exe

# Widgets on the desktop. Drag them to move them.
widgets = true
widget_clock = true
widget_weather = true
widget_system = true
widget_media = true
# The weather widget's city (e.g. Singapore, or Cebu City, Philippines),
# and c or f.
weather_city =
weather_units = c
# Start Glint when you sign in to Windows.
start_at_login = true
# Skip Windows' ~10 second wait before startup apps run after sign-in.
# This applies to all your startup apps, not just Glint.
fast_startup = false

# Web searches open in Dungaw at this address; {q} becomes what you typed.
search_url = https://duckduckgo.com/?q={q}

# Leave the search shortcut to full-screen apps and games (Minecraft and
# other games that fill the screen get Ctrl+Space themselves).
search_leave_games = true

# Hotkeys: combine Ctrl, Alt, Shift, Win with a letter, digit, F1-F24,
# Space, Enter, Tab or ` (backquote).
hotkey_search = Ctrl+Space
hotkey_arrange = Ctrl+Alt+A
hotkey_taskbar = Ctrl+Alt+B
"#;

pub fn path() -> PathBuf {
    util::data_dir().join("glint.ini")
}

/// Reads the settings, writing the commented default file the first time.
pub fn load() -> Config {
    let p = path();
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(_) => {
            let _ = std::fs::write(&p, DEFAULT_FILE.replace('\n', "\r\n"));
            DEFAULT_FILE.to_string()
        }
    };
    parse(&text)
}

pub fn parse(text: &str) -> Config {
    let mut c = parse_defaults();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            c.problems.push(format!("line {}: expected key = value", n + 1));
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().trim_matches('"').to_string();
        let ok = match set(&mut c, &key, &value) {
            Some(ok) => ok,
            None => {
                c.problems.push(format!("line {}: unknown setting {key}", n + 1));
                true
            }
        };
        if !ok {
            c.problems.push(format!("line {}: can't use \"{value}\" for {key}", n + 1));
        }
    }
    c
}

/// Applies one `key = value` setting to `c`. Returns whether the value was
/// usable, or None for a key Glint doesn't know. `key` is lowercase.
pub fn set(c: &mut Config, key: &str, value: &str) -> Option<bool> {
    let value = value.trim().trim_matches('"').to_string();
    let ok = match key {
        "dungaw" => {
            c.dungaw = app_path(&value, find_dungaw);
            c.dungaw.is_some() || value.eq_ignore_ascii_case("auto")
        }
        "pane" => {
            c.pane = app_path(&value, find_pane);
            c.pane.is_some() || value.eq_ignore_ascii_case("auto")
        }
        "layout" => {
            let l = match value.to_ascii_lowercase().as_str() {
                "split" => Some(Layout::Split),
                "dungaw" => Some(Layout::Dungaw),
                "pane" => Some(Layout::Pane),
                "none" | "off" => Some(Layout::None),
                _ => None,
            };
            l.map(|l| c.layout = l).is_some()
        }
        "pane_width" => match value.trim_end_matches('%').parse::<u32>() {
            Ok(v) if (15..=85).contains(&v) => {
                c.pane_width = v;
                true
            }
            _ => false,
        },
        "gap" => match value.trim_end_matches("px").parse::<i32>() {
            Ok(v) if (0..=64).contains(&v) => {
                c.gap = v;
                true
            }
            _ => false,
        },
        // hide_taskbar was v0.1's name for it.
        "takeover" | "hide_taskbar" => boolean(&value).map(|v| c.takeover = v).is_some(),
        "windows_key" => match value.to_ascii_lowercase().as_str() {
            "glint" => {
                c.windows_key_glint = true;
                true
            }
            "windows" => {
                c.windows_key_glint = false;
                true
            }
            _ => false,
        },
        "dock_size" => {
            let v = match value.to_ascii_lowercase().as_str() {
                "small" => Some(0.85),
                "medium" => Some(1.0),
                "large" => Some(1.25),
                _ => None,
            };
            v.map(|v| c.dock_size = v).is_some()
        }
        "dock_autohide" => boolean(&value).map(|v| c.dock_autohide = v).is_some(),
        "minimize_on_start" => boolean(&value).map(|v| c.minimize_on_start = v).is_some(),
        "close_widget_apps" => boolean(&value).map(|v| c.close_widget_apps = v).is_some(),
        "check_updates" => boolean(&value).map(|v| c.check_updates = v).is_some(),
        "close_on_start" => {
            c.close_on_start = value.split('|').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
            true
        }
        "widgets" => boolean(&value).map(|v| c.widgets = v).is_some(),
        "widget_clock" => boolean(&value).map(|v| c.widget_clock = v).is_some(),
        "widget_weather" => boolean(&value).map(|v| c.widget_weather = v).is_some(),
        "widget_system" => boolean(&value).map(|v| c.widget_system = v).is_some(),
        "widget_media" => boolean(&value).map(|v| c.widget_media = v).is_some(),
        k if k.starts_with("widget_pos_") => {
            let name = k.trim_start_matches("widget_pos_").to_string();
            c.widget_pos.retain(|(n, _)| *n != name);
            if value.is_empty() || value.eq_ignore_ascii_case("auto") {
                true
            } else {
                let parts: Vec<Option<i32>> = value.split(',').map(|p| p.trim().parse().ok()).collect();
                match parts.as_slice() {
                    [Some(x), Some(y)] => {
                        c.widget_pos.push((name, (*x, *y)));
                        true
                    }
                    _ => false,
                }
            }
        }
        "weather_city" => {
            c.weather_city = value.clone();
            true
        }
        "weather_units" => match value.to_ascii_lowercase().as_str() {
            "c" | "celsius" => {
                c.weather_fahrenheit = false;
                true
            }
            "f" | "fahrenheit" => {
                c.weather_fahrenheit = true;
                true
            }
            _ => false,
        },
        "dock_media" => boolean(&value).map(|v| c.dock_media = v).is_some(),
        "media_tint" => boolean(&value).map(|v| c.media_tint = v).is_some(),
        "previews" => boolean(&value).map(|v| c.previews = v).is_some(),
        "status_pill" => boolean(&value).map(|v| c.status_pill = v).is_some(),
        "dock_width" => {
            let v = match value.to_ascii_lowercase().as_str() {
                "compact" => Some(1.0),
                "comfortable" => Some(1.15),
                "wide" => Some(1.3),
                _ => None,
            };
            v.map(|v| c.dock_width = v).is_some()
        }
        "dock_padding" => match value.trim_end_matches("px").trim().parse::<i32>() {
            Ok(v) if (4..=24).contains(&v) => {
                c.dock_padding = v;
                true
            }
            _ => false,
        },
        "dock_magnify" => boolean(&value).map(|v| c.dock_magnify = v).is_some(),
        "dock_animate" => boolean(&value).map(|v| c.dock_animate = v).is_some(),
        "clock_layout" => {
            let v = match value.to_ascii_lowercase().as_str() {
                "time" => Some(ClockLayout::TimeOnTop),
                "date" => Some(ClockLayout::DateOnTop),
                "line" => Some(ClockLayout::OneLine),
                _ => None,
            };
            v.map(|v| c.clock_layout = v).is_some()
        }
        "start_menu_on_launch" => boolean(&value).map(|v| c.start_menu_on_launch = v).is_some(),
        "pinned" => {
            c.pinned = value.split('|').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
            true
        }
        "startup_later" => {
            c.startup_later = value.split('|').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
            true
        }
        "startup_delay" => value.trim().parse::<i32>().ok().map(|v| c.startup_delay = v.clamp(0, 300)).is_some(),
        "bg_end_unused" => {
            c.bg_end_unused = value.split('|').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect();
            true
        }
        "bg_idle_minutes" => value.trim().parse::<i32>().ok().map(|v| c.bg_idle_minutes = v.clamp(5, 240)).is_some(),
        "dock_hidden" => {
            c.dock_hidden = value.split('|').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect();
            true
        }
        "start_at_login" => boolean(&value).map(|v| c.start_at_login = v).is_some(),
        "search_leave_games" => boolean(&value).map(|v| c.search_leave_games = v).is_some(),
        "fast_startup" => boolean(&value).map(|v| c.fast_startup = v).is_some(),
        "search_url" => {
            let ok = value.starts_with("http") && value.contains("{q}");
            if ok {
                c.search_url = value.clone();
            }
            ok
        }
        "hotkey_search" | "hotkey_arrange" | "hotkey_taskbar" => {
            let off = value.is_empty() || value.eq_ignore_ascii_case("none");
            let hk = if off { None } else { parse_hotkey(&value) };
            if off || hk.is_some() {
                match key {
                    "hotkey_search" => c.hotkey_search = hk,
                    "hotkey_arrange" => c.hotkey_arrange = hk,
                    _ => c.hotkey_taskbar = hk,
                }
                true
            } else {
                false
            }
        }
        _ => return None,
    };
    Some(ok)
}

impl Config {
    /// Settings the dock draws from (besides `pinned`, which it compares
    /// with its own items).
    pub fn same_dock(&self, o: &Config) -> bool {
        self.dungaw == o.dungaw
            && self.pane == o.pane
            && self.dock_size == o.dock_size
            && self.dock_autohide == o.dock_autohide
            && self.dock_media == o.dock_media
            && self.media_tint == o.media_tint
            && self.status_pill == o.status_pill
            && self.dock_width == o.dock_width
            && self.dock_padding == o.dock_padding
            && self.dock_magnify == o.dock_magnify
            && self.dock_animate == o.dock_animate
            && self.clock_layout == o.clock_layout
            && self.dock_hidden == o.dock_hidden
    }

    pub fn same_widgets(&self, o: &Config) -> bool {
        self.widgets == o.widgets
            && self.widget_clock == o.widget_clock
            && self.widget_weather == o.widget_weather
            && self.widget_system == o.widget_system
            && self.widget_media == o.widget_media
            && self.widget_pos == o.widget_pos
            && self.weather_city == o.weather_city
            && self.weather_fahrenheit == o.weather_fahrenheit
    }

    /// Settings `apply_settings` acts on: shortcuts, sign-in, the taskbar.
    pub fn same_system(&self, o: &Config) -> bool {
        self.takeover == o.takeover
            && self.windows_key_glint == o.windows_key_glint
            && self.dock_size == o.dock_size
            && self.dock_padding == o.dock_padding
            && self.start_at_login == o.start_at_login
            && self.fast_startup == o.fast_startup
            && self.hotkey_search == o.hotkey_search
            && self.hotkey_arrange == o.hotkey_arrange
            && self.hotkey_taskbar == o.hotkey_taskbar
            && self.dungaw.is_some() == o.dungaw.is_some()
            && self.pane.is_some() == o.pane.is_some()
            && self.problems == o.problems
    }
}

fn parse_defaults() -> Config {
    Config {
        dungaw: find_dungaw(),
        pane: find_pane(),
        layout: Layout::Split,
        pane_width: 36,
        gap: 8,
        takeover: true,
        pinned: vec!["dungaw".into(), "pane".into()],
        dock_hidden: Vec::new(),
        startup_later: Vec::new(),
        startup_delay: 20,
        bg_end_unused: Vec::new(),
        bg_idle_minutes: 30,
        windows_key_glint: true,
        dock_size: 1.0,
        dock_autohide: true,
        dock_media: true,
        media_tint: true,
        previews: true,
        status_pill: true,
        dock_width: 1.3,
        dock_padding: 15,
        dock_magnify: true,
        dock_animate: true,
        clock_layout: ClockLayout::TimeOnTop,
        start_menu_on_launch: true,
        minimize_on_start: true,
        close_widget_apps: true,
        check_updates: true,
        close_on_start: ["Widgets.exe", "WidgetService.exe", "WidgetBoard.exe", "Rainmeter.exe"].map(String::from).to_vec(),
        widgets: true,
        widget_clock: true,
        widget_weather: true,
        widget_system: true,
        widget_media: true,
        widget_pos: Vec::new(),
        weather_city: String::new(),
        weather_fahrenheit: false,
        start_at_login: true,
        fast_startup: false,
        search_url: "https://duckduckgo.com/?q={q}".into(),
        search_leave_games: true,
        hotkey_search: parse_hotkey("Ctrl+Space"),
        hotkey_arrange: parse_hotkey("Ctrl+Alt+A"),
        hotkey_taskbar: parse_hotkey("Ctrl+Alt+B"),
        problems: Vec::new(),
    }
}

fn boolean(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn app_path(value: &str, auto: fn() -> Option<PathBuf>) -> Option<PathBuf> {
    if value.is_empty() || value.eq_ignore_ascii_case("auto") {
        return auto();
    }
    let p = PathBuf::from(util::expand(value));
    p.is_file().then_some(p)
}

fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

/// Dungaw's installer (Velopack) keeps the app in %LOCALAPPDATA%\DungawBrowser\current.
pub fn find_dungaw() -> Option<PathBuf> {
    let p = local_app_data()?.join(r"DungawBrowser\current\Dungaw.exe");
    p.is_file().then_some(p)
}

/// Pane's installer puts it in %LOCALAPPDATA%\Programs\Pane.
pub fn find_pane() -> Option<PathBuf> {
    let p = local_app_data()?.join(r"Programs\Pane\pane.exe");
    p.is_file().then_some(p)
}

pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

pub fn parse_hotkey(text: &str) -> Option<Hotkey> {
    let mut mods = 0;
    let mut vk = None;
    for part in text.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "alt" => mods |= MOD_ALT,
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" => mods |= MOD_SHIFT,
            "win" | "windows" | "super" => mods |= MOD_WIN,
            key => {
                if vk.is_some() {
                    return None;
                }
                vk = Some(key_code(key)?);
            }
        }
    }
    let vk = vk?;
    // A bare key (no modifier) would swallow normal typing.
    if mods == 0 && !(0x70..=0x87).contains(&vk) {
        return None;
    }
    Some(Hotkey { mods, vk, text: text.trim().to_string() })
}

fn key_code(key: &str) -> Option<u32> {
    let k = match key {
        "space" => 0x20,
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "`" | "backquote" | "backtick" | "tilde" => 0xC0,
        _ if key.len() == 1 => {
            let c = key.chars().next()?.to_ascii_uppercase();
            if c.is_ascii_alphanumeric() {
                c as u32
            } else {
                return None;
            }
        }
        _ if key.starts_with('f') => {
            let n: u32 = key[1..].parse().ok()?;
            if (1..=24).contains(&n) {
                0x70 + n - 1
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(k)
}

/// Search engines offered in settings: (name, address).
pub const ENGINES: &[(&str, &str)] = &[
    ("DuckDuckGo", "https://duckduckgo.com/?q={q}"),
    ("Google", "https://www.google.com/search?q={q}"),
    ("Bing", "https://www.bing.com/search?q={q}"),
    ("Brave", "https://search.brave.com/search?q={q}"),
];

impl Config {
    pub fn dock_size_name(&self) -> &'static str {
        if self.dock_size < 0.95 {
            "small"
        } else if self.dock_size > 1.1 {
            "large"
        } else {
            "medium"
        }
    }

    pub fn dock_width_name(&self) -> &'static str {
        if self.dock_width < 1.07 {
            "compact"
        } else if self.dock_width > 1.22 {
            "wide"
        } else {
            "comfortable"
        }
    }

    pub fn clock_layout_name(&self) -> &'static str {
        match self.clock_layout {
            ClockLayout::TimeOnTop => "time",
            ClockLayout::DateOnTop => "date",
            ClockLayout::OneLine => "line",
        }
    }

    pub fn layout_name(&self) -> &'static str {
        match self.layout {
            Layout::Split => "split",
            Layout::Dungaw => "dungaw",
            Layout::Pane => "pane",
            Layout::None => "none",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_parses_cleanly() {
        let c = parse(DEFAULT_FILE);
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        assert_eq!(c.layout, Layout::Split);
        assert_eq!(c.pane_width, 36);
        assert_eq!(c.hotkey_search.as_ref().unwrap().vk, 0x20);
        assert!(c.takeover);
        assert_eq!(c.dock_size_name(), "medium");
        assert!(c.dock_autohide && c.dock_media && c.status_pill);
        assert_eq!(c.pinned, vec!["dungaw", "pane"]);
    }

    #[test]
    fn set_matches_parse() {
        // A quiet save applies one line to the cached settings; it must
        // land where a full re-read would.
        let base = parse(DEFAULT_FILE);
        for (k, v) in [("pinned", "pane | dungaw"), ("dock_size", "large"), ("widget_pos_clock", "10, 20"), ("status_pill", "false"), ("dock_width", "compact"), ("dock_padding", "8"), ("clock_layout", "date")] {
            let mut quiet = base.clone();
            assert_eq!(set(&mut quiet, k, v), Some(true));
            let full = parse(&format!("{DEFAULT_FILE}\n{k} = {v}\n"));
            assert_eq!(quiet, full, "{k}");
        }
        assert_eq!(set(&mut base.clone(), "nonsense", "1"), None);
    }

    #[test]
    fn pinned_list_and_old_names() {
        let c = parse("pinned = dungaw | C:\\Apps\\x.exe |  | pane\nhide_taskbar = false\n");
        assert_eq!(c.pinned, vec!["dungaw", "C:\\Apps\\x.exe", "pane"]);
        assert!(!c.takeover);
        assert!(c.problems.is_empty());
    }

    #[test]
    fn widget_settings() {
        let c = parse("widget_pos_clock = 100, -20\nweather_city = Cebu City, Philippines\nweather_units = f\nwidget_media = off\n");
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        assert_eq!(c.widget_pos, vec![("clock".to_string(), (100, -20))]);
        assert_eq!(c.weather_city, "Cebu City, Philippines");
        assert!(c.weather_fahrenheit && !c.widget_media);
    }

    #[test]
    fn hotkeys() {
        let h = parse_hotkey("Ctrl+Alt+A").unwrap();
        assert_eq!((h.mods, h.vk), (MOD_CONTROL | MOD_ALT, 'A' as u32));
        assert_eq!(parse_hotkey("Win+F2").unwrap().vk, 0x71);
        assert!(parse_hotkey("A").is_none());
        assert!(parse_hotkey("Ctrl+Nope").is_none());
    }

    #[test]
    fn bad_values_are_reported_and_ignored() {
        let c = parse("pane_width = 99\nlayout = sideways\nfoo = 1\n");
        assert_eq!(c.pane_width, 36);
        assert_eq!(c.layout, Layout::Split);
        assert_eq!(c.problems.len(), 3);
    }
}
