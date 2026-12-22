// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Finding Dungaw's and Pane's windows, placing them, and the taskbar.

use std::collections::HashMap;
use std::path::Path;

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Config, Layout};
use crate::util;

/// The biggest normal window of the program at `exe` (matched by file name).
pub fn find_window(exe: &Path) -> Option<HWND> {
    let name = exe.file_name()?.to_string_lossy().to_lowercase();
    let mut search = Search { name, best: None, names: HashMap::new() };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize));
    }
    search.best.map(|(h, _)| h)
}

struct Search {
    name: String,
    best: Option<(HWND, i64)>,
    names: HashMap<u32, String>,
}

unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = &mut *(lparam.0 as *mut Search);
    if !is_app_window(hwnd) {
        return true.into();
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let name = search.names.entry(pid).or_insert_with(|| process_file_name(pid).unwrap_or_default());
    if *name == search.name {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
        if search.best.is_none_or(|(_, a)| area > a) {
            search.best = Some((hwnd, area));
        }
    }
    true.into()
}

/// A visible, unowned, titled window that isn't a tool window or hidden by DWM.
unsafe fn is_app_window(hwnd: HWND) -> bool {
    if !IsWindowVisible(hwnd).as_bool() {
        return false;
    }
    if GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
        return false;
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TOOLWINDOW.0 != 0 {
        return false;
    }
    if GetWindowTextLengthW(hwnd) == 0 {
        return false;
    }
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
    cloaked == 0
}

/// One open app window, as the dock lists them.
pub struct AppWindow {
    pub hwnd: HWND,
    /// Full path of the program, lowercase.
    pub exe: String,
}

/// Every normal app window, in Windows' order (most recent first), except
/// Glint's own.
pub fn app_windows() -> Vec<AppWindow> {
    let mut list = WindowList { me: std::process::id(), out: Vec::new(), paths: HashMap::new(), tree: None };
    unsafe {
        let _ = EnumWindows(Some(visit_list), LPARAM(&mut list as *mut WindowList as isize));
    }
    list.out
}

struct WindowList {
    me: u32,
    out: Vec<AppWindow>,
    paths: HashMap<u32, String>,
    tree: Option<HashMap<u32, (u32, String)>>,
}

unsafe extern "system" fn visit_list(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = &mut *(lparam.0 as *mut WindowList);
    if !is_app_window(hwnd) {
        return true.into();
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == list.me {
        return true.into();
    }
    // The desktop and the (hidden) taskbar aren't apps.
    let mut buf = [0u16; 64];
    let n = GetClassNameW(hwnd, &mut buf) as usize;
    let class = String::from_utf16_lossy(&buf[..n]);
    if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
        return true.into();
    }
    let exe = match list.paths.get(&pid) {
        Some(e) => e.clone(),
        None => {
            let own = process_path(pid).unwrap_or_default().to_lowercase();
            let e = owner_path(pid, own, &mut list.tree);
            list.paths.insert(pid, e.clone());
            e
        }
    };
    list.out.push(AppWindow { hwnd, exe });
    true.into()
}

/// Helper processes that draw another program's window: Steam's main window
/// belongs to steamwebhelper.exe, Epic's to EpicWebHelper.exe, and so on.
pub fn is_helper(path: &str) -> bool {
    let name = path.rsplit('\\').next().unwrap_or(path);
    name.contains("helper")
        || name.contains("webcore")
        || matches!(name, "cefsharp.browsersubprocess.exe" | "qtwebengineprocess.exe" | "cefprocess.exe")
}

/// For a pinned helper (from before Glint followed helpers to their owner):
/// the program named after a folder above it, like Steam\\steam.exe for
/// Steam\\bin\\cef\\cef.win64\\steamwebhelper.exe.
pub fn helper_owner_on_disk(path: &str) -> Option<String> {
    if !is_helper(&path.to_lowercase()) {
        return None;
    }
    let mut dir = Path::new(path).parent();
    for _ in 0..6 {
        let d = dir?;
        let name = d.file_name()?.to_string_lossy().into_owned();
        let exe = d.join(format!("{name}.exe"));
        if exe.is_file() && !is_helper(&exe.to_string_lossy().to_lowercase()) {
            return Some(exe.to_string_lossy().to_lowercase());
        }
        dir = d.parent();
    }
    None
}

/// Programs that start other apps without owning them.
const NOT_OWNERS: &[&str] = &[
    "explorer.exe", "svchost.exe", "services.exe", "sihost.exe", "runtimebroker.exe", "cmd.exe", "conhost.exe",
    "powershell.exe", "pwsh.exe", "wininit.exe", "winlogon.exe", "userinit.exe", "taskhostw.exe", "dllhost.exe",
    "windowsterminal.exe", "openconsole.exe", "glint.exe",
];

/// The program a window really belongs to: for a helper process, the program
/// that started it (walking up through nested helpers), so pinning Steam's
/// window pins steam.exe. Anything else is its own owner.
fn owner_path(pid: u32, path: String, tree: &mut Option<HashMap<u32, (u32, String)>>) -> String {
    if !is_helper(&path) {
        return path;
    }
    let tree = tree.get_or_insert_with(crate::procs::tree);
    let mut cur = pid;
    for _ in 0..6 {
        let Some(&(parent, _)) = tree.get(&cur) else { break };
        if parent == 0 || parent == cur {
            break;
        }
        let Some((_, pname)) = tree.get(&parent) else { break };
        if NOT_OWNERS.contains(&pname.as_str()) {
            break;
        }
        // A reused id would belong to a newer process: the real parent is older.
        if !(started(parent) <= started(cur)) {
            break;
        }
        let Some(ppath) = process_path(parent) else { break };
        let ppath = ppath.to_lowercase();
        if is_helper(&ppath) {
            cur = parent;
            continue;
        }
        return ppath;
    }
    path
}

/// When a process started (100 ns ticks), or u64::MAX if unknown.
fn started(pid: u32) -> u64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetProcessTimes;
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return u64::MAX };
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok();
        let _ = CloseHandle(h);
        if ok { ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64 } else { u64::MAX }
    }
}

pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn process_file_name(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full).file_name().map(|n| n.to_string_lossy().to_lowercase())
    }
}

/// The main screen's usable area (without the taskbar, when it shows) and
/// its scale (1.0 at 100%).
fn work_area() -> (RECT, f32) {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut info);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (info.rcWork, dx as f32 / 96.0)
    }
}

/// Puts the windows where the layout says. `focus` brings Dungaw (or the
/// single app) to the front.
/// `reserve_bottom` keeps room for Glint's dock below the windows.
pub fn arrange(cfg: &Config, layout: Layout, pane: Option<HWND>, dungaw: Option<HWND>, focus: bool, reserve_bottom: i32) {
    let (mut area, scale) = work_area();
    area.bottom -= reserve_bottom;
    unsafe {
        match layout {
            Layout::Split => {
                let g = (cfg.gap as f32 * scale).round() as i32;
                let usable = (area.right - area.left) - 3 * g;
                let pane_w = usable * cfg.pane_width as i32 / 100;
                let top = area.top + g;
                let bottom = area.bottom - g;
                let pane_rect = RECT { left: area.left + g, top, right: area.left + g + pane_w, bottom };
                let dungaw_rect = RECT { left: pane_rect.right + g, top, right: area.right - g, bottom };
                match (pane, dungaw) {
                    (Some(p), Some(d)) => {
                        place(p, pane_rect);
                        place(d, dungaw_rect);
                    }
                    // Only one is open: let it have the space.
                    (Some(only), None) | (None, Some(only)) => {
                        let full = RECT { left: area.left + g, top, right: area.right - g, bottom };
                        place(only, full);
                    }
                    (None, None) => {}
                }
                if focus {
                    if let Some(p) = pane {
                        let _ = SetForegroundWindow(p);
                    }
                    if let Some(d) = dungaw {
                        let _ = SetForegroundWindow(d);
                    }
                }
            }
            Layout::Dungaw | Layout::Pane => {
                let h = if layout == Layout::Dungaw { dungaw } else { pane };
                if let Some(h) = h {
                    maximize(h);
                    if focus {
                        let _ = SetForegroundWindow(h);
                    }
                }
            }
            Layout::None => {}
        }
    }
}

unsafe fn maximize(h: HWND) {
    let _ = ShowWindowAsync(h, SW_MAXIMIZE);
}

/// Moves a window so its visible edges (not Windows' invisible resize
/// borders) land exactly on `r`.
unsafe fn place(h: HWND, r: RECT) {
    if IsIconic(h).as_bool() || IsZoomed(h).as_bool() {
        let _ = ShowWindowAsync(h, SW_RESTORE);
    }
    let mut outer = RECT::default();
    let _ = GetWindowRect(h, &mut outer);
    let mut visible = outer;
    if DwmGetWindowAttribute(
        h,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut visible as *mut RECT).cast(),
        std::mem::size_of::<RECT>() as u32,
    )
    .is_err()
    {
        visible = outer;
    }
    let l = visible.left - outer.left;
    let t = visible.top - outer.top;
    let rr = outer.right - visible.right;
    let b = outer.bottom - visible.bottom;
    let _ = SetWindowPos(
        h,
        None,
        r.left - l,
        r.top - t,
        (r.right - r.left) + l + rr,
        (r.bottom - r.top) + t + b,
        SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
    );
}

/// Brings an app's window forward, restoring it if minimized.
pub fn bring_forward(h: HWND) {
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_RESTORE);
        }
        util::force_foreground(h);
    }
}

// --- Windows' own interface ------------------------------------------------

/// Hides or shows Windows' taskbar (every screen) and desktop icons. Hiding
/// gives the taskbar's space on the main screen to apps, minus
/// `reserve_bottom` pixels kept free for Glint's dock; `saved` remembers
/// the old work area so showing puts it back.
pub fn set_windows_ui(visible: bool, reserve_bottom: i32, saved: &mut Option<RECT>) {
    unsafe {
        for h in taskbars() {
            let _ = ShowWindowAsync(h, if visible { SW_SHOW } else { SW_HIDE });
        }
        if let Some(icons) = desktop_icons() {
            let _ = ShowWindowAsync(icons, if visible { SW_SHOW } else { SW_HIDE });
        }
        if visible {
            if let Some(r) = saved.take() {
                apply_work_area(r);
            }
        } else {
            let mut current = RECT::default();
            let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&mut current as *mut RECT).cast()), Default::default());
            if saved.is_none() {
                *saved = Some(current);
            }
            let mut area = primary_monitor_rect();
            area.bottom -= reserve_bottom;
            apply_work_area(area);
        }
    }
    util::log(if visible { "Windows taskbar shown" } else { "Windows taskbar hidden" });
}

/// Sets the main screen's work area: the whole screen minus
/// `reserve_bottom` pixels at the bottom (Windows' taskbar stays hidden).
pub fn set_work_area_reserve(reserve_bottom: i32) {
    let mut area = primary_monitor_rect();
    area.bottom -= reserve_bottom;
    let mut current = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&mut current as *mut RECT).cast()), Default::default());
        if current != area {
            apply_work_area(area);
        }
    }
}

/// Windows leaves already-maximized windows at their old size when the work
/// area changes: stretch or shrink each one on the main screen so its
/// bottom meets the new work area (the dock's height can change now).
/// Runs on the work-area helper thread; never waits on the windows.
fn refit_maximized(area: RECT) {
    unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
        (*(lp.0 as *mut Vec<HWND>)).push(h);
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut Vec<HWND> as isize));
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        for h in all {
            if !IsWindowVisible(h).as_bool() || !IsZoomed(h).as_bool() || MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) != primary {
                continue;
            }
            let mut r = RECT::default();
            let mut frame = RECT::default();
            if GetWindowRect(h, &mut r).is_err() {
                continue;
            }
            // The visible frame (the window rect includes invisible borders).
            if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&mut frame as *mut RECT).cast(), std::mem::size_of::<RECT>() as u32).is_err() {
                frame = r;
            }
            if (frame.bottom - area.bottom).abs() <= 1 || frame.top > area.bottom {
                continue;
            }
            let border = r.bottom - frame.bottom;
            let height = area.bottom + border - r.top;
            let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, height, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        }
    }
}

/// Sets the work area. Telling every app about it waits on each of them,
/// so it happens off Glint's window thread: a frozen app can't freeze Glint.
fn apply_work_area(r: RECT) {
    let set = move || unsafe {
        let mut r = r;
        let _ = SystemParametersInfoW(SPI_SETWORKAREA, 0, Some((&mut r as *mut RECT).cast()), SPIF_SENDCHANGE);
        refit_maximized(r);
    };
    // Wait a moment so it's normally done before Glint goes on (windows it
    // places right after see the new area), but never for long.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        set();
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(std::time::Duration::from_millis(1500));
}

pub fn primary_monitor_rect() -> RECT {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut info);
        info.rcMonitor
    }
}

pub fn primary_scale() -> f32 {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        dx as f32 / 96.0
    }
}

/// The list view that holds the desktop icons (under Progman, or a
/// WorkerW when a wallpaper slideshow is on).
unsafe fn desktop_icons() -> Option<HWND> {
    let mut view = FindWindowW(windows::core::w!("Progman"), None)
        .ok()
        .and_then(|p| FindWindowExW(Some(p), None, windows::core::w!("SHELLDLL_DefView"), None).ok());
    if view.is_none() {
        let mut found: Option<HWND> = None;
        let _ = EnumWindows(Some(visit_workerw), LPARAM(&mut found as *mut Option<HWND> as isize));
        view = found;
    }
    FindWindowExW(Some(view?), None, windows::core::w!("SysListView32"), None).ok()
}

unsafe extern "system" fn visit_workerw(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let found = &mut *(lparam.0 as *mut Option<HWND>);
    if let Ok(v) = FindWindowExW(Some(hwnd), None, windows::core::w!("SHELLDLL_DefView"), None) {
        *found = Some(v);
        return false.into();
    }
    true.into()
}

/// Whether the window covers its whole screen (a game, a video), so the
/// dock should step aside.
pub fn is_fullscreen(hwnd: HWND) -> bool {
    unsafe {
        if hwnd.is_invalid() {
            return false;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut buf) as usize;
        let class = String::from_utf16_lossy(&buf[..n]);
        if class == "Progman" || class == "WorkerW" {
            return false;
        }
        // Hidden, minimized or cloaked (another desktop): not in the way.
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut cloaked = 0u32;
        let _ = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            4,
        );
        if cloaked != 0 {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut info);
        let m = info.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

/// Last resort (a crash): show the taskbar again, whatever happened.
pub fn emergency_show_taskbar() {
    unsafe {
        for h in taskbars() {
            let _ = ShowWindowAsync(h, SW_SHOW);
        }
        if let Some(icons) = desktop_icons() {
            let _ = ShowWindowAsync(icons, SW_SHOW);
        }
    }
}

unsafe fn taskbars() -> Vec<HWND> {
    let mut found: Vec<HWND> = Vec::new();
    let _ = EnumWindows(Some(visit_taskbar), LPARAM(&mut found as *mut Vec<HWND> as isize));
    found
}

unsafe extern "system" fn visit_taskbar(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let found = &mut *(lparam.0 as *mut Vec<HWND>);
    // Glint's own tray window shares the name; leave it alone.
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == std::process::id() {
        return true.into();
    }
    let mut buf = [0u16; 64];
    let n = GetClassNameW(hwnd, &mut buf) as usize;
    let class = String::from_utf16_lossy(&buf[..n]);
    if class == "Shell_TrayWnd" || class == "Shell_SecondaryTrayWnd" {
        found.push(hwnd);
    }
    true.into()
}
