// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! The search box: type to find apps, folders and files, or search the web.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{EM_SETCUEBANNER, EM_SETSEL, EM_GETSEL, EM_REPLACESEL};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB, VK_UP};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::glyphs;
use crate::{apps, text};
use crate::config::Config;
use crate::util::{self, wide};

/// What choosing a result does.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    App(String),
    Folder(PathBuf),
    File(PathBuf),
    Url(String),
    Web(String),
    OpenDungaw,
    OpenPane,
    Arrange,
    Taskbar,
    Settings,
    Quit,
    Lock,
    SignOut,
    Restart,
    ShutDown,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub label: String,
    pub kind: &'static str,
    pub act: Act,
    /// What Tab puts in the box.
    pub completion: Option<String>,
    /// Where its icon comes from (an app, exe, file or folder), if anywhere.
    pub icon: Option<String>,
}

impl Item {
    /// A symbol for results without an icon of their own.
    fn glyph(&self) -> &'static str {
        match self.act {
            Act::Url(_) | Act::Web(_) => glyphs::GLOBE,
            Act::Folder(_) => glyphs::FOLDER,
            Act::File(_) => glyphs::FILE,
            Act::Arrange => glyphs::SQUARES_FOUR,
            Act::Taskbar => glyphs::HOUSE,
            Act::Settings => glyphs::GEAR_SIX,
            Act::Quit => glyphs::X,
            Act::Lock => glyphs::LOCK,
            Act::Restart => glyphs::ARROW_CLOCKWISE,
            Act::SignOut | Act::ShutDown => glyphs::POWER,
            _ => glyphs::SQUARES_FOUR,
        }
    }
}

const MAX_ROWS: usize = 8;
/// Result icon size at 100%.
const ICON_PX: f32 = 22.0;

// Sizes at 100% scale.
const WIDTH: f32 = 680.0;
const INPUT_H: f32 = 64.0;
const ROW_H: f32 = 44.0;
const PAD: f32 = 8.0;

// Colors: warm dark with Pane's amber.
pub const BG: COLORREF = rgb(24, 23, 26);
pub const ROW_SEL: COLORREF = rgb(42, 38, 32);
pub const ACCENT: COLORREF = rgb(242, 169, 59);
pub const TEXT: COLORREF = rgb(236, 234, 230);
pub const DIM: COLORREF = rgb(140, 135, 127);
pub const LINE: COLORREF = rgb(46, 44, 48);

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

struct Fonts {
    input: HFONT,
    row: HFONT,
    small: HFONT,
    icon: HFONT,
}

struct Popup {
    hwnd: HWND,
    edit: HWND,
    items: Vec<Item>,
    sel: usize,
    scale: f32,
    fonts: Option<Fonts>,
    bg: HBRUSH,
    /// When opened from the dock: the box's bottom edge stays here and it
    /// grows upward.
    anchor_bottom: Option<i32>,
}

thread_local! {
    /// Result icons by source, at the current size.
    static ICONS: RefCell<(i32, std::collections::HashMap<String, Option<crate::icons::Icon>>)> =
        RefCell::new((0, std::collections::HashMap::new()));
    static POPUP: RefCell<Option<Popup>> = const { RefCell::new(None) };
    /// Set by main: runs a chosen result.
    static RUN: RefCell<Option<Box<dyn Fn(Act)>>> = const { RefCell::new(None) };
    static CONFIG: RefCell<Option<Config>> = const { RefCell::new(None) };
}

fn with_popup<R>(f: impl FnOnce(&mut Popup) -> R) -> Option<R> {
    POPUP.with(|p| p.try_borrow_mut().ok().and_then(|mut p| p.as_mut().map(f)))
}

pub fn set_runner(f: Box<dyn Fn(Act)>) {
    RUN.with(|r| *r.borrow_mut() = Some(f));
}

pub fn set_config(cfg: Config) {
    CONFIG.with(|c| *c.borrow_mut() = Some(cfg));
}

const CLASS: PCWSTR = w!("GlintSearch");

pub fn create(hinst: HINSTANCE) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(popup_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS,
            w!("Glint"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            WIDTH as i32,
            INPUT_H as i32,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            util::log("couldn't create the search window");
            return;
        };
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const u32).cast(), 4);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let border = LINE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&border as *const COLORREF).cast(), 4);

        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            0,
            0,
            100,
            20,
            Some(hwnd),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let _ = SetWindowSubclass(edit, Some(edit_proc), 1, 0);
        set_cue(edit, CUE);

        POPUP.with(|p| {
            *p.borrow_mut() = Some(Popup {
                hwnd,
                edit,
                items: Vec::new(),
                sel: 0,
                scale: 0.0,
                fonts: None,
                bg: CreateSolidBrush(BG),
                anchor_bottom: None,
            })
        });
    }
}

const CUE: &str = "Search apps, folders, or the web";

thread_local! {
    /// Opened as the greeting ("Get Started") when Glint started.
    static GREETING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn set_cue(edit: HWND, text: &str) {
    let cue = wide(text);
    unsafe {
        SendMessageW(edit, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize)));
    }
}

/// Opens as Glint's greeting: "Get Started" in the box, recents below.
pub fn show_greeting(anchor: Option<(i32, i32)>) {
    if let Some(edit) = with_popup(|p| p.edit) {
        set_cue(edit, "Get Started");
        GREETING.with(|g| g.set(true));
    }
    show_at(anchor);
}

pub fn is_visible() -> bool {
    with_popup(|p| unsafe { IsWindowVisible(p.hwnd).as_bool() }).unwrap_or(false)
}

/// Shows the box on the screen with the mouse, empty and ready to type.
pub fn show() {
    show_at(None);
}

/// Shows the box; with `anchor` (center x, bottom y) it sits there and
/// grows upward, like a start menu above the dock.
pub fn show_at(anchor: Option<(i32, i32)>) {
    apps::refresh_if_stale();
    let Some((hwnd, edit)) = with_popup(|p| {
        p.anchor_bottom = anchor.map(|a| a.1);
        (p.hwnd, p.edit)
    }) else {
        return;
    };
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        if let Some((x, y)) = anchor {
            pt = POINT { x, y: y - 1 };
        }
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut info);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let scale = dx as f32 / 96.0;
        let changed = with_popup(|p| {
            let changed = p.scale != scale || p.fonts.is_none();
            if changed {
                p.scale = scale;
                if let Some(old) = p.fonts.take() {
                    for f in [old.input, old.row, old.small, old.icon] {
                        let _ = DeleteObject(f.into());
                    }
                }
                p.fonts = Some(make_fonts(scale));
            }
            changed
        })
        .unwrap_or(false);
        if changed {
            let font = with_popup(|p| p.fonts.as_ref().map(|f| f.input)).flatten();
            if let Some(f) = font {
                SendMessageW(edit, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            }
        }
        let w = (WIDTH * scale) as i32;
        let m = info.rcWork;
        let (x, y) = match anchor {
            Some((cx, bottom)) => (cx - w / 2, bottom - (INPUT_H * scale) as i32),
            None => (m.left + ((m.right - m.left) - w) / 2, m.top + (m.bottom - m.top) / 5),
        };
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, (INPUT_H * scale) as i32, SWP_NOACTIVATE);
        place_edit();
        // Clearing the text sends EN_CHANGE, which fills in the results.
        let _ = SetWindowTextW(edit, w!(""));
        refresh();
        let _ = ShowWindow(hwnd, SW_SHOW);
        util::force_foreground(hwnd);
        let _ = SetFocus(Some(edit));
    }
    crate::dock::popups_changed();
}

pub fn hide() {
    if GREETING.with(|g| g.replace(false)) {
        if let Some(edit) = with_popup(|p| p.edit) {
            set_cue(edit, CUE);
        }
    }
    if let Some(hwnd) = with_popup(|p| p.hwnd) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        crate::dock::popups_changed();
        util::trim_memory();
    }
}

fn make_fonts(scale: f32) -> Fonts {
    let font = |px: f32, weight: i32, face: PCWSTR| unsafe {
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
            crate::gfx::pick_face(face, -((px * scale).round() as i32)))
    };
    Fonts {
        input: font(22.0, 400, w!("Segoe UI")),
        row: font(16.0, 400, w!("Segoe UI")),
        small: font(13.0, 400, w!("Segoe UI")),
        icon: crate::gfx::icon_font(-((19.8 * scale).round() as i32), crate::gfx::Weight::Regular),
    }
}

/// Centers the text box vertically in the input strip.
fn place_edit() {
    let Some((hwnd, edit, scale, font)) =
        with_popup(|p| (p.hwnd, p.edit, p.scale, p.fonts.as_ref().map(|f| f.input)))
    else {
        return;
    };
    unsafe {
        let mut line_h = (30.0 * scale) as i32;
        if let Some(f) = font {
            let dc = GetDC(Some(edit));
            let old = SelectObject(dc, f.into());
            let mut tm = TEXTMETRICW::default();
            if GetTextMetricsW(dc, &mut tm).as_bool() {
                line_h = tm.tmHeight + 2;
            }
            SelectObject(dc, old);
            ReleaseDC(Some(edit), dc);
        }
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let left = (52.0 * scale) as i32;
        let right_pad = (18.0 * scale) as i32;
        let top = (((INPUT_H * scale) as i32) - line_h) / 2;
        let _ = MoveWindow(edit, left, top, rc.right - left - right_pad, line_h, true);
    }
}

/// Re-reads the text and rebuilds the results.
fn refresh() {
    let Some(edit) = with_popup(|p| p.edit) else { return };
    let text = unsafe {
        let mut buf = vec![0u16; 1024];
        let n = GetWindowTextW(edit, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..n])
    };
    let cfg = CONFIG.with(|c| c.borrow().clone());
    let items = match cfg {
        Some(cfg) => build(&text, &cfg),
        None => Vec::new(),
    };
    // Load icons not seen yet (the shell may run other messages meanwhile,
    // so no popup state is held).
    let size = ((ICON_PX * with_popup(|p| p.scale).unwrap_or(1.0)).round() as i32).max(16);
    let missing: Vec<String> = ICONS.with(|c| {
        let mut c = c.borrow_mut();
        if c.0 != size {
            c.0 = size;
            c.1.clear();
        }
        items.iter().filter_map(|i| i.icon.clone()).filter(|t| !c.1.contains_key(t)).collect()
    });
    for t in missing {
        let icon = crate::icons::load(&t, size);
        ICONS.with(|c| c.borrow_mut().1.insert(t, icon));
    }
    let Some((hwnd, scale, anchor)) = with_popup(|p| {
        p.items = items;
        p.sel = 0;
        (p.hwnd, p.scale, p.anchor_bottom)
    }) else {
        return;
    };
    let n = with_popup(|p| p.items.len()).unwrap_or(0);
    unsafe {
        let h = INPUT_H + if n > 0 { 2.0 * PAD + n as f32 * ROW_H } else { 0.0 };
        let h = (h * scale).round() as i32;
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let y = anchor.map(|b| b - h).unwrap_or(r.top);
        let _ = SetWindowPos(hwnd, None, r.left, y, r.right - r.left, h, SWP_NOZORDER | SWP_NOACTIVATE);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

// --- Building results ----------------------------------------------------

pub fn build(text: &str, cfg: &Config) -> Vec<Item> {
    let q = text.trim();
    let mut items = Vec::new();
    if q.is_empty() {
        if let Some(d) = &cfg.dungaw {
            items.push(Item { icon: Some(d.to_string_lossy().into_owned()), ..item("Dungaw", "Browser", Act::OpenDungaw) });
        }
        if let Some(p) = &cfg.pane {
            items.push(Item { icon: Some(p.to_string_lossy().into_owned()), ..item("Pane", "Files", Act::OpenPane) });
        }
        if cfg.dungaw.is_some() && cfg.pane.is_some() {
            items.push(item("Arrange Pane and Dungaw side by side", "Glint", Act::Arrange));
        }
        // Your recents along the bottom.
        let room = MAX_ROWS.saturating_sub(items.len());
        items.extend(crate::recents::list(room));
        return items;
    }

    if let Some(paths) = path_items(q) {
        if paths.is_empty() {
            return vec![item(&format!("Search the web for \u{201C}{q}\u{201D}"), "Web", Act::Web(q.to_string()))];
        }
        return paths;
    }

    let url = text::as_url(q);
    let found = apps::search(q, 6);
    let strong = found.first().is_some_and(|(s, _)| *s >= 600);
    if let (Some(u), false) = (&url, strong) {
        items.push(item(&format!("Open {q}"), "Web", Act::Url(u.clone())));
    }
    let ql = q.to_lowercase();
    let mut commands: Vec<(i32, Item)> = [
        ("Arrange Pane and Dungaw side by side", "arrange layout split windows", Act::Arrange),
        ("Show or hide the taskbar", "taskbar hide show", Act::Taskbar),
        ("Glint settings", "glint settings preferences options", Act::Settings),
        ("Quit Glint", "glint quit exit close", Act::Quit),
        ("Lock", "lock screen", Act::Lock),
        ("Sign out", "sign out log off logout", Act::SignOut),
        ("Restart", "restart reboot", Act::Restart),
        ("Shut down", "shut down shutdown power off", Act::ShutDown),
    ]
    .into_iter()
    .filter_map(|(label, words, act)| {
        let s = text::score(&label.to_lowercase(), &ql).max(text::score(words, &ql));
        (s >= 400).then(|| (s, item(label, "Glint", act)))
    })
    .collect();
    for (_, app) in found {
        items.push(Item {
            label: app.name.clone(),
            kind: "App",
            icon: Some(app.target.clone()),
            act: Act::App(app.target),
            completion: Some(app.name),
        });
    }
    commands.sort_by(|a, b| b.0.cmp(&a.0));
    items.extend(commands.into_iter().map(|(_, i)| i));
    if let (Some(u), true) = (&url, strong) {
        items.push(item(&format!("Open {q}"), "Web", Act::Url(u.clone())));
    }
    items.truncate(MAX_ROWS - 1);
    items.push(item(&format!("Search the web for \u{201C}{q}\u{201D}"), "Web", Act::Web(q.to_string())));
    items
}

fn item(label: &str, kind: &'static str, act: Act) -> Item {
    Item { label: label.to_string(), kind, act, completion: None, icon: None }
}

/// Results for a typed path: the folder or file itself, or what's inside
/// the folder that starts with the last part typed. `None` when the text
/// isn't a path at all.
pub fn path_items(q: &str) -> Option<Vec<Item>> {
    let raw = q.trim_matches('"');
    if !text::is_path_like(raw) {
        return None;
    }
    let expanded = util::expand(raw).replace('/', "\\");
    // "C:" alone means the drive.
    let expanded = if expanded.len() == 2 { format!("{expanded}\\") } else { expanded };
    let p = PathBuf::from(&expanded);
    let mut items = Vec::new();
    if p.is_dir() {
        let shown = expanded.trim_end_matches('\\');
        let shown = if shown.len() == 2 { format!("{shown}\\") } else { shown.to_string() };
        items.push(Item {
            label: format!("Open {shown}"),
            kind: "Folder",
            act: Act::Folder(p.clone()),
            completion: Some(with_slash(&shown)),
            icon: Some(p.to_string_lossy().into_owned()),
        });
        if expanded.ends_with('\\') {
            items.extend(children(&p, "", MAX_ROWS - 1));
        }
    } else if p.is_file() {
        items.push(Item {
            label: format!("Open {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            kind: "File",
            act: Act::File(p.clone()),
            completion: None,
            icon: Some(p.to_string_lossy().into_owned()),
        });
    } else if let Some(cut) = expanded.rfind('\\') {
        let (parent, prefix) = expanded.split_at(cut + 1);
        let parent = Path::new(parent);
        if parent.is_dir() {
            items.extend(children(parent, &prefix.to_lowercase(), MAX_ROWS));
        }
    }
    Some(items)
}

fn with_slash(s: &str) -> String {
    if s.ends_with('\\') { s.to_string() } else { format!("{s}\\") }
}

/// Up to `limit` entries of `dir` starting with `prefix`, folders first.
fn children(dir: &Path, prefix: &str, limit: usize) -> Vec<Item> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in read.flatten().take(5000) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().starts_with(prefix) {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let path = entry.path();
        let full = path.to_string_lossy().into_owned();
        if is_dir {
            dirs.push(Item { label: name, kind: "Folder", act: Act::Folder(path), completion: Some(with_slash(&full)), icon: Some(full) });
        } else {
            files.push(Item { label: name, kind: "File", act: Act::File(path), completion: Some(full.clone()), icon: Some(full) });
        }
    }
    dirs.sort_by_key(|i| i.label.to_lowercase());
    files.sort_by_key(|i| i.label.to_lowercase());
    dirs.into_iter().chain(files).take(limit).collect()
}

// --- Window procedures ---------------------------------------------------

fn row_at(y: i32) -> Option<usize> {
    with_popup(|p| {
        let top = ((INPUT_H + PAD) * p.scale) as i32;
        if y < top {
            return None;
        }
        let i = ((y - top) as f32 / (ROW_H * p.scale)) as usize;
        (i < p.items.len()).then_some(i)
    })
    .flatten()
}

fn move_selection(delta: i32) {
    with_popup(|p| {
        let n = p.items.len() as i32;
        if n == 0 {
            return;
        }
        p.sel = ((p.sel as i32 + delta).rem_euclid(n)) as usize;
        unsafe {
            let _ = InvalidateRect(Some(p.hwnd), None, false);
        }
    });
}

fn choose(index: Option<usize>) {
    let chosen = with_popup(|p| {
        let i = index.unwrap_or(p.sel);
        p.items.get(i).cloned()
    })
    .flatten();
    hide();
    if let Some(it) = &chosen {
        crate::recents::add(it);
    }
    if let Some(act) = chosen.map(|it| it.act) {
        RUN.with(|r| {
            if let Ok(r) = r.try_borrow() {
                if let Some(run) = r.as_ref() {
                    run(act);
                }
            }
        });
    }
}

fn complete() {
    let Some((edit, text)) = with_popup(|p| (p.edit, p.items.get(p.sel).and_then(|i| i.completion.clone()))) else {
        return;
    };
    if let Some(text) = text {
        unsafe {
            let w = HSTRING::from(text.as_str());
            let _ = SetWindowTextW(edit, &w);
            let end = text.encode_utf16().count();
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(end)), Some(LPARAM(end as isize)));
        }
    }
}

/// Ctrl+Backspace: delete the word before the caret.
fn delete_word(edit: HWND) {
    unsafe {
        let mut buf = vec![0u16; 1024];
        let n = GetWindowTextW(edit, &mut buf) as usize;
        let text: Vec<u16> = buf[..n].to_vec();
        let sel = SendMessageW(edit, EM_GETSEL, None, None).0 as u32;
        let caret = ((sel >> 16) & 0xFFFF) as usize;
        let caret = caret.min(text.len());
        let is_sep = |c: u16| c == ' ' as u16 || c == '\\' as u16 || c == '/' as u16 || c == '.' as u16;
        let mut start = caret;
        while start > 0 && is_sep(text[start - 1]) {
            start -= 1;
        }
        while start > 0 && !is_sep(text[start - 1]) {
            start -= 1;
        }
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(start)), Some(LPARAM(caret as isize)));
        let empty = wide("");
        SendMessageW(edit, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(empty.as_ptr() as isize)));
    }
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            let key = wp.0 as u16;
            if key == VK_DOWN.0 {
                move_selection(1);
                return LRESULT(0);
            }
            if key == VK_UP.0 {
                move_selection(-1);
                return LRESULT(0);
            }
            if key == VK_RETURN.0 {
                choose(None);
                return LRESULT(0);
            }
            if key == VK_ESCAPE.0 {
                hide();
                return LRESULT(0);
            }
            if key == VK_TAB.0 {
                complete();
                return LRESULT(0);
            }
        }
        WM_CHAR => match wp.0 {
            // Enter, Esc, Tab: handled above; don't let the box beep.
            0x0D | 0x1B | 0x09 => return LRESULT(0),
            // Ctrl+Backspace arrives as DEL.
            0x7F => {
                delete_word(hwnd);
                return LRESULT(0);
            }
            _ => {}
        },
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            // EN_CHANGE from the text box.
            if (wp.0 >> 16) as u32 == EN_CHANGE {
                refresh();
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                hide();
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wp.0 as *mut _);
            SetTextColor(dc, TEXT);
            SetBkColor(dc, BG);
            let brush = with_popup(|p| p.bg).unwrap_or_default();
            LRESULT(brush.0 as isize)
        }
        WM_MOUSEMOVE => {
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Some(i) = row_at(y) {
                with_popup(|p| {
                    if p.sel != i {
                        p.sel = i;
                        let _ = InvalidateRect(Some(p.hwnd), None, false);
                    }
                });
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Some(i) = row_at(y) {
                choose(Some(i));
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

unsafe fn fill(dc: HDC, r: RECT, color: COLORREF) {
    let b = CreateSolidBrush(color);
    FillRect(dc, &r, b);
    let _ = DeleteObject(b.into());
}

unsafe fn text(dc: HDC, s: &str, mut r: RECT, font: HFONT, color: COLORREF, flags: DRAW_TEXT_FORMAT) {
    SelectObject(dc, font.into());
    SetTextColor(dc, color);
    let mut w: Vec<u16> = s.encode_utf16().collect();
    crate::util::draw_text(dc, &mut w, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old = SelectObject(mem, bmp.into());
    SetBkMode(mem, TRANSPARENT);
    fill(mem, rc, BG);

    POPUP.with(|p| {
        let Ok(p) = p.try_borrow() else { return };
        let Some(p) = p.as_ref() else { return };
        let Some(f) = p.fonts.as_ref() else { return };
        let s = p.scale;
        let px = |v: f32| (v * s).round() as i32;
        text(mem, glyphs::MAGNIFYING_GLASS, RECT { left: px(20.0), top: 0, right: px(50.0), bottom: px(INPUT_H) }, f.icon, DIM, DT_LEFT);
        if p.items.is_empty() {
            return;
        }
        fill(mem, RECT { left: 0, top: px(INPUT_H), right: w, bottom: px(INPUT_H) + px(1.0).max(1) }, LINE);
        for (i, it) in p.items.iter().enumerate() {
            let top = px(INPUT_H + PAD + i as f32 * ROW_H);
            let row = RECT { left: px(PAD), top, right: w - px(PAD), bottom: top + px(ROW_H) };
            let selected = i == p.sel;
            if selected {
                crate::gfx::round_rect(mem, row, px(12.0), ROW_SEL);
                fill(
                    mem,
                    RECT { left: row.left, top: row.top + px(12.0), right: row.left + px(3.0), bottom: row.bottom - px(12.0) },
                    ACCENT,
                );
            }
            // The icon, or a symbol when there's none.
            let isz = px(ICON_PX);
            let ix = row.left + px(14.0);
            let iy = (row.top + row.bottom) / 2 - isz / 2;
            let drawn = it.icon.as_ref().is_some_and(|t| {
                ICONS.with(|c| match c.borrow().1.get(t) {
                    Some(Some(icon)) => {
                        crate::icons::draw(mem, icon.bmp, icon.size, ix, iy, isz);
                        true
                    }
                    _ => false,
                })
            });
            if !drawn {
                let r = RECT { left: ix, top: iy, right: ix + isz, bottom: iy + isz };
                text(mem, it.glyph(), r, f.icon, if selected { ACCENT } else { DIM }, DT_CENTER);
            }
            let label = RECT { left: ix + isz + px(12.0), top: row.top, right: row.right - px(96.0), bottom: row.bottom };
            text(mem, &it.label, label, f.row, TEXT, DT_LEFT);
            let kind = RECT { left: row.right - px(96.0), top: row.top, right: row.right - px(14.0), bottom: row.bottom };
            text(mem, it.kind, kind, f.small, if selected { ACCENT } else { DIM }, DT_RIGHT);
        }
    });

    let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}
