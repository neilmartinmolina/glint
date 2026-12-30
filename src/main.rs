// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Glint: a light launcher that puts Dungaw (web) and Pane (files) first.
//!
//! When it starts it takes over the screen: its dock (start button, apps,
//! what's playing) replaces Windows' taskbar, Dungaw and Pane open side by
//! side, and Ctrl+Space (or the start button) searches apps, folders and
//! the web. Quitting gives Windows its own taskbar back.

#![windows_subsystem = "windows"]

mod apps;
mod brightness;
mod bt;
mod config;
mod dock;
mod flyouts;
mod frames;
mod gfx;
mod glyphs;
mod guard;
mod icons;
mod identity;
mod keys;
mod layout;
mod media;
mod bgapps;
mod menu;
mod mixer;
mod net;
mod panels;
mod preview;
mod presence;
mod procs;
mod radios;
mod quick;
mod prompt;
mod recents;
mod search;
mod startup;
mod setup;
mod status;
mod sysicons;
mod sysinfo;
mod text;
mod tray;
mod updater;
mod wifi;
mod util;
mod versions;
mod weather;
mod widgets;

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant, SystemTime};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::{LoadIconMetric, LIM_SMALL};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW, NOTIFY_ICON_INFOTIP_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use config::{Config, Layout};
use search::Act;

const WM_TRAY: u32 = WM_APP + 1;
const WM_SHOW_SEARCH: u32 = WM_APP + 2;
const WM_WIN_TAP: u32 = WM_APP + 3;
const WM_SEARCH_KEY: u32 = WM_APP + 4;
const WM_UPDATE_CHECKED: u32 = WM_APP + 5;
const WM_UPDATE_STAGED: u32 = WM_APP + 6;
const WM_UPDATE_READY: u32 = WM_APP + 7;
const WM_UPDATE_ANSWER: u32 = WM_APP + 8;
/// The tray balloon was clicked.
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;

const HK_SEARCH: i32 = 1;
const HK_ARRANGE: i32 = 2;
const HK_TASKBAR: i32 = 3;

const TIMER_WAIT: usize = 10;
const TIMER_SECOND_PASS: usize = 11;
const TIMER_CONFIG: usize = 12;
const TIMER_UPDATE: usize = 13;
const TIMER_GREET: usize = 14;
const TIMER_PROMPT: usize = 15;
/// Logs Glint's memory and CPU: each minute for the first 10, then hourly.
const TIMER_PERF: usize = 16;
/// Ends background apps marked "End when unused" (every 5 minutes).
const TIMER_BG: usize = 17;

pub(crate) const MAIN_CLASS: PCWSTR = w!("GlintMain");
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const SERIALIZE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize";
const GLINT_KEY: &str = r"Software\Glint";

// Menu commands.
const CMD_SEARCH: u32 = 100;
const CMD_ARRANGE: u32 = 101;
const CMD_TASKBAR: u32 = 102;
const CMD_LOGIN: u32 = 103;
const CMD_DEFAULT_BROWSER: u32 = 104;
const CMD_SETTINGS: u32 = 105;
const CMD_RELOAD: u32 = 106;
const CMD_QUIT: u32 = 107;
const CMD_UPDATE: u32 = 108;

/// Waiting for Dungaw and Pane to open their windows before placing them.
#[derive(Clone, Copy)]
struct Wait {
    layout: Layout,
    deadline: Instant,
    focus: bool,
}

thread_local! {
    static MAIN: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static CONFIG: RefCell<Option<Config>> = const { RefCell::new(None) };
    static TAKEOVER: Cell<bool> = const { Cell::new(false) };
    /// The keyboard hook is in place (it then handles the search shortcut).
    static HOOKED: Cell<bool> = const { Cell::new(false) };
    static CONFIG_STAMP: Cell<Option<SystemTime>> = const { Cell::new(None) };
    /// Until when a TaskbarCreated is Glint's own announcement.
    static OWN_ANNOUNCE_UNTIL: Cell<Option<Instant>> = const { Cell::new(None) };
    static SAVED_WORK_AREA: Cell<Option<RECT>> = const { Cell::new(None) };
    static WAIT: Cell<Option<Wait>> = const { Cell::new(None) };
    static LAST_LAYOUT: Cell<Layout> = const { Cell::new(Layout::None) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    static TRAY_ICON: Cell<HICON> = const { Cell::new(HICON(std::ptr::null_mut())) };
}

pub(crate) fn cfg() -> Config {
    CONFIG.with(|c| c.borrow().clone()).expect("settings are loaded at start")
}

fn main_window() -> HWND {
    MAIN.with(|m| m.get())
}

// --- Updating itself -------------------------------------------------------
//
// A new build dropped next to Glint.exe as Glint.new.exe takes over: the
// running exe renames itself to Glint.old.exe (Windows allows renaming a
// running program), the new one takes its name and starts, and this one quits.

fn sibling(name: &str) -> Option<std::path::PathBuf> {
    std::env::current_exe().ok()?.parent().map(|d| d.join(name))
}

/// The exe an update replaced becomes the fallback (Glint.prev.exe).
fn remove_old_exe() {
    if let Some(old) = sibling("Glint.old.exe") {
        versions::keep_old(&old);
    }
}

fn wait_for_exit(pid: u32) {
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, 10_000);
            let _ = windows::Win32::Foundation::CloseHandle(h);
        }
    }
}

/// Swaps in Glint.new.exe if one is there (and fully written). Returns
/// true when the new Glint is starting and this one should quit.
fn try_update(fresh: bool) -> bool {
    let (Some(new), Ok(me)) = (sibling("Glint.new.exe"), std::env::current_exe()) else { return false };
    let Ok(meta) = std::fs::metadata(&new) else { return false };
    let settled = meta.modified().ok().and_then(|m| m.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(2));
    if meta.len() < 100_000 || !settled {
        return false;
    }
    // Running as the fallback (Glint.prev.exe): the update replaces the
    // Glint.exe that crashed, and starts that.
    if versions::is_fallback() {
        let Some(main_exe) = sibling("Glint.exe") else { return false };
        if std::fs::rename(&new, &main_exe).is_err() {
            return false;
        }
        versions::clear_bad();
        util::log("update: new build replaces the one that crashed");
        return std::process::Command::new(&main_exe).args(["--after", &std::process::id().to_string()]).spawn().is_ok();
    }
    let Some(old) = sibling("Glint.old.exe") else { return false };
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(&me, &old) {
        util::log(&format!("update: couldn't move the running exe aside: {e}"));
        return false;
    }
    if let Err(e) = std::fs::rename(&new, &me) {
        util::log(&format!("update: couldn't put the new exe in place: {e}"));
        let _ = std::fs::rename(&old, &me);
        return false;
    }
    let pid = std::process::id().to_string();
    // "Fresh": this is a normal start that installed a waiting update first.
    let args: &[&str] = if fresh { &["--after", &pid, "--fresh"] } else { &["--after", &pid] };
    match std::process::Command::new(&me).args(args).spawn() {
        Ok(_) => {
            util::log("update: new build starting");
            true
        }
        Err(e) => {
            util::log(&format!("update: couldn't start the new build: {e}"));
            let _ = std::fs::rename(&me, &new);
            let _ = std::fs::rename(&old, &me);
            false
        }
    }
}

/// Shows the "update ready" card (not over a game or full-screen video:
/// it waits a minute and looks again).
fn ask_about_update(hwnd: HWND, version: &str) {
    if prompt::is_visible() {
        return;
    }
    let fg = unsafe { GetForegroundWindow() };
    if layout::is_fullscreen(fg) {
        unsafe {
            SetTimer(Some(hwnd), TIMER_PROMPT, 60_000, None);
        }
        return;
    }
    prompt::show(
        hwnd,
        WM_UPDATE_ANSWER,
        &format!("Glint {version} is ready"),
        &format!("It's downloaded and checked. Restart Glint now to switch, or it installs the next time Glint starts. You're on {}.", util::version()),
    );
}

/// Tells every app the taskbar was (re)created, so they add their tray
/// icons again (now to Glint's tray).
fn announce_taskbar_created() {
    OWN_ANNOUNCE_UNTIL.with(|o| o.set(Some(Instant::now() + Duration::from_secs(3))));
    let msg = TASKBAR_CREATED.with(|t| t.get());
    unsafe {
        let _ = PostMessageW(Some(HWND_BROADCAST), msg, WPARAM(0), LPARAM(0));
    }
}

/// Minimizes every app window.
fn minimize_all() {
    let mut n = 0;
    for w in layout::app_windows() {
        unsafe {
            // Async: a frozen app can't hold Glint up.
            let _ = ShowWindowAsync(w.hwnd, SW_MINIMIZE);
        }
        n += 1;
    }
    util::log(&format!("minimized {n} windows"));
}

/// Room kept below windows Glint places, for the dock.
fn dock_reserve() -> i32 {
    if TAKEOVER.with(|t| t.get()) {
        dock::reserve(&cfg())
    } else {
        0
    }
}

/// Room kept free for the dock in the screen's work area, so maximized
/// apps stop just above it (the dock only slides away for full screen).
fn work_area_reserve() -> i32 {
    dock::reserve(&cfg())
}

fn config_stamp() -> Option<SystemTime> {
    std::fs::metadata(config::path()).and_then(|m| m.modified()).ok()
}

unsafe extern "system" fn on_crash(info: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    let rec = info.as_ref().and_then(|i| i.ExceptionRecord.as_ref());
    let (code, at) = rec.map(|r| (r.ExceptionCode.0 as u32, r.ExceptionAddress as usize)).unwrap_or((0, 0));
    // For a memory error: reading (0) or writing (1), and which address.
    let detail = rec
        .filter(|r| code == 0xC000_0005 && r.NumberParameters >= 2)
        .map(|r| format!(" ({} 0x{:X})", if r.ExceptionInformation[0] == 1 { "writing" } else { "reading" }, r.ExceptionInformation[1]))
        .unwrap_or_default();
    let rsp = info.as_ref().and_then(|i| i.ContextRecord.as_ref()).map(|c| c.Rsp as usize).unwrap_or(0);
    let frames = if rsp != 0 { guard::glint_frames(rsp) } else { Vec::new() };
    let role = if std::env::args().any(|a| a == "--guard") { "guard" } else { "main" };
    util::log(&format!(
        "crashed ({role}): exception 0x{code:08X}{detail} in {}, Glint {}; stack: {}",
        guard::module_of(at),
        util::version(),
        if frames.is_empty() { "?".to_string() } else { frames.join(" ") }
    ));
    layout::emergency_show_taskbar();
    0 // EXCEPTION_CONTINUE_SEARCH
}

fn main() {
    util::init_log();
    std::panic::set_hook(Box::new(|info| {
        util::log(&format!("crashed: {info}"));
        layout::emergency_show_taskbar();
    }));
    // Crashes Rust can't catch (another program's bad data, a driver):
    // write where it happened, and give the taskbar back.
    unsafe {
        windows::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter(Some(on_crash));
    }

    // After a self-update: wait for the old Glint to finish quitting.
    let args: Vec<String> = std::env::args().collect();
    // The guard that gives the taskbar back if Glint crashes.
    if let Some(pid) = args.iter().position(|a| a == "--guard").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) {
        guard::run(pid);
        return;
    }
    // Glint Setup and uninstalling are this same exe.
    if args.iter().any(|a| a == "--uninstall") {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        setup::uninstall();
        return;
    }
    if setup::is_setup_run(&args) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        gfx::startup();
        setup::run();
        return;
    }
    let after_update = args.iter().any(|a| a == "--after") && !args.iter().any(|a| a == "--fresh");
    identity::adopt();
    if let Some(pid) = args.iter().position(|a| a == "--after").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) {
        wait_for_exit(pid);
    }
    remove_old_exe();
    // An update waiting for "next launch": put it in before anything shows.
    if updater::take_staged() && try_update(true) {
        return;
    }
    // This version kept crashing: the one before runs instead.
    if versions::hand_over_if_bad() {
        return;
    }

    unsafe {
        // One Glint at a time, and the newest wins: an older one running
        // makes way; a newer (or the same) one just opens its search box.
        let mut _mutex = CreateMutexW(None, true, w!("Local\\Glint.Running"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let me = util::version();
            let take_over = match versions::running() {
                Some((h, pid, theirs)) if versions::newer(&me, &theirs) && versions::bad().as_deref() != Some(me.as_str()) => {
                    util::log(&format!("taking over from Glint {theirs}"));
                    let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                    wait_for_exit(pid);
                    true
                }
                Some((h, _, theirs)) => {
                    util::log(&format!("Glint {theirs} is already running; leaving it"));
                    let _ = PostMessageW(Some(h), WM_SHOW_SEARCH, WPARAM(0), LPARAM(0));
                    false
                }
                None => false,
            };
            if !take_over {
                return;
            }
            if let Ok(m) = &_mutex {
                let _ = windows::Win32::Foundation::CloseHandle(*m);
            }
            _mutex = CreateMutexW(None, true, w!("Local\\Glint.Running"));
            if GetLastError() == ERROR_ALREADY_EXISTS {
                // The old one didn't let go in time; try once more shortly.
                std::thread::sleep(Duration::from_secs(2));
            }
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        gfx::startup();
        let hinst: HINSTANCE = GetModuleHandleW(None).map(Into::into).unwrap_or_default();

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(main_proc),
            hInstance: hinst,
            lpszClassName: MAIN_CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = match CreateWindowExW(
            WS_EX_TOOLWINDOW,
            MAIN_CLASS,
            &windows::core::HSTRING::from(format!("Glint {}", util::version())),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                util::log(&format!("couldn't create the main window: {e}"));
                return;
            }
        };
        MAIN.with(|m| m.set(hwnd));
        presence::create(hwnd);
        TASKBAR_CREATED.with(|t| t.set(RegisterWindowMessageW(w!("TaskbarCreated"))));

        let icon = LoadIconMetric(Some(hinst), PCWSTR(1 as _), LIM_SMALL)
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default();
        TRAY_ICON.with(|t| t.set(icon));

        let first_run = !config::path().exists();
        let config = config::load();
        CONFIG.with(|c| *c.borrow_mut() = Some(config.clone()));
        search::set_config(config.clone());
        search::set_runner(Box::new(run));
        search::create(hinst);
        dock::create(hinst);
        tray::create(hinst);
        flyouts::create(hinst);
        quick::create(hinst);
        widgets::create(hinst);
        panels::register(hinst);
        let hooked = keys::install(hwnd, WM_WIN_TAP, WM_SEARCH_KEY);
        HOOKED.with(|h| h.set(hooked));
        dock::set_config(config.clone());
        CONFIG_STAMP.with(|c| c.set(config_stamp()));
        SetTimer(Some(hwnd), TIMER_CONFIG, 2000, None);

        add_tray_icon();
        apply_settings(true);
        apps::refresh();
        if first_run && config.problems.is_empty() && config.dungaw.is_some() && config.pane.is_some() {
            let key = config.hotkey_search.as_ref().map(|h| h.text.clone()).unwrap_or_else(|| "the tray icon".into());
            notify("Glint is running", &format!("Press {key} to search. Right-click the tray icon for settings."), false);
        }

        widgets::set_config(&config);
        // The switch from Windows to Glint: every window steps aside, and
        // other widget apps close (Glint has its own).
        let _ = after_update;
        if config.minimize_on_start {
            minimize_all();
        }
        if config.close_widget_apps {
            procs::close(&config.close_on_start);
        }
        util::log(&format!("dungaw: {:?}, pane: {:?}", config.dungaw, config.pane));
        // Startup apps set to "Later": Glint opens them now, a while after it started.
        startup::start_later(config.startup_later.clone(), config.startup_delay.max(0) as u32);
        panels::open_on_start();
        // Updates: the first look 20 seconds in, then every half hour (it
        // only goes to GitHub once per morning and once per evening).
        SetTimer(Some(hwnd), TIMER_UPDATE, 20_000, None);
        // The greeting: the start menu with "Get Started" and your recents,
        // once the dock is in place (not after an update, nor over the tour).
        if config.start_menu_on_launch && !after_update {
            SetTimer(Some(hwnd), TIMER_GREET, 900, None);
        }
        guard::spawn();
        guard::watch_ui();
        util::trim_memory();
        SetTimer(Some(hwnd), TIMER_PERF, 60_000, None);
        SetTimer(Some(hwnd), TIMER_BG, 5 * 60_000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Applies the settings: hotkeys, start at sign-in, startup delay, taskbar.
fn apply_settings(first: bool) {
    let c = cfg();
    let hwnd = MAIN.with(|m| m.get());
    let _ = hwnd;
    let mut problems = c.problems.clone();
    problems.extend(register_hotkeys(&c));

    // Start at sign-in.
    if c.start_at_login {
        if let Ok(exe) = std::env::current_exe() {
            let value = format!("{} --login", util::quote_arg(&exe.to_string_lossy()));
            if util::reg_get_string(RUN_KEY, "Glint").as_deref() != Some(value.as_str()) {
                util::reg_set_string(RUN_KEY, "Glint", &value);
            }
        }
    } else {
        util::reg_delete(RUN_KEY, "Glint");
    }

    // Windows' startup delay: only undo it if Glint was the one to set it.
    if c.fast_startup {
        if util::reg_get_dword(SERIALIZE_KEY, "StartupDelayInMSec") != Some(0) {
            util::reg_set_dword(SERIALIZE_KEY, "StartupDelayInMSec", 0);
            util::reg_set_dword(GLINT_KEY, "SetStartupDelay", 1);
        }
    } else if util::reg_get_dword(GLINT_KEY, "SetStartupDelay") == Some(1) {
        util::reg_delete(SERIALIZE_KEY, "StartupDelayInMSec");
        util::reg_delete(GLINT_KEY, "SetStartupDelay");
    }

    let on = TAKEOVER.with(|t| t.get());
    keys::set_enabled(on && c.windows_key_glint);
    if on && c.takeover {
        // Dock size or auto-hide may have changed.
        layout::set_work_area_reserve(work_area_reserve());
    }
    if c.takeover != on {
        set_takeover(c.takeover);
    } else if first && !c.takeover {
        // In case an earlier run ended without giving the taskbar back.
        set_takeover(false);
    }

    if c.dungaw.is_none() {
        problems.push("Dungaw isn't installed where Glint looked. Set dungaw = its path in settings.".into());
    }
    if c.pane.is_none() {
        problems.push("Pane isn't installed where Glint looked. Set pane = its path in settings.".into());
    }
    for p in &problems {
        util::log(&format!("settings: {p}"));
    }
    if !problems.is_empty() {
        let more = if problems.len() > 1 { format!(" (+{} more in the log)", problems.len() - 1) } else { String::new() };
        notify("Glint settings", &format!("{}{more}", problems[0]), true);
    }
}

/// Registers the shortcuts; returns the ones another app already has.
fn register_hotkeys(c: &Config) -> Vec<String> {
    let hwnd = main_window();
    let mut taken = Vec::new();
    suspend_hotkeys();
    keys::set_paused(false);
    // With the keyboard hook in place, it catches the search shortcut itself
    // (ahead of other apps); register it with Windows only as a fallback.
    let hooked = HOOKED.with(|h| h.get());
    keys::set_search_hotkey(if hooked { c.hotkey_search.as_ref().map(|h| (h.mods, h.vk)) } else { None });
    keys::set_leave_games(c.search_leave_games);
    for (id, hk) in [(HK_SEARCH, &c.hotkey_search), (HK_ARRANGE, &c.hotkey_arrange), (HK_TASKBAR, &c.hotkey_taskbar)] {
        if id == HK_SEARCH && hooked {
            continue;
        }
        if let Some(hk) = hk {
            let mods = HOT_KEY_MODIFIERS(hk.mods) | MOD_NOREPEAT;
            if unsafe { RegisterHotKey(Some(hwnd), id, mods, hk.vk) }.is_err() {
                taken.push(format!("{} is already used by another app", hk.text));
            }
        }
    }
    taken
}

/// Lets go of the shortcuts (while Settings records a new one).
fn suspend_hotkeys() {
    keys::set_paused(true);
    let hwnd = main_window();
    for id in [HK_SEARCH, HK_ARRANGE, HK_TASKBAR] {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), id);
        }
    }
}

fn resume_hotkeys() {
    let _ = register_hotkeys(&cfg());
}

fn reload_settings(announce: bool) {
    let t0 = Instant::now();
    let c = config::load();
    CONFIG_STAMP.with(|s| s.set(config_stamp()));
    apply_config(c);
    util::log(&format!("settings reloaded in {} ms", t0.elapsed().as_millis()));
    if announce {
        notify("Glint", "Settings reloaded.", false);
    }
}

/// Makes `new` the settings, redoing only the parts that changed.
fn apply_config(new: Config) {
    let old = CONFIG.with(|cell| cell.borrow_mut().replace(new.clone()));
    search::set_config(new.clone());
    let changed = |same: fn(&Config, &Config) -> bool| old.as_ref().is_none_or(|o| !same(o, &new));
    if changed(Config::same_widgets) {
        widgets::set_config(&new);
    }
    let system = changed(Config::same_system);
    // The dock compares `pinned` with what it shows and skips the rebuild
    // when they already match (a drag it has drawn already).
    dock::set_config(new);
    if system {
        apply_settings(false);
    }
}
/// Glint's dock in place of Windows' taskbar and desktop icons, or back.
fn set_takeover(on: bool) {
    let mut saved = SAVED_WORK_AREA.with(|s| s.get());
    // Give the space back first, so the new work area is measured cleanly.
    let was_on = TAKEOVER.with(|t| t.get());
    if !on || was_on {
        layout::set_windows_ui(true, 0, &mut saved);
    }
    if on {
        layout::set_windows_ui(false, work_area_reserve(), &mut saved);
    }
    SAVED_WORK_AREA.with(|s| s.set(saved));
    TAKEOVER.with(|t| t.set(on));
    dock::set_enabled(on);
    if on != was_on {
        tray::set_hosting(on);
    }
    keys::set_enabled(on && cfg().windows_key_glint);
    // The screen space changed: re-place the windows if Glint placed them.
    let last = LAST_LAYOUT.with(|l| l.get());
    if last != Layout::None {
        arrange_now(last, false);
    }
}

fn toggle_takeover() {
    set_takeover(!TAKEOVER.with(|t| t.get()));
}

// --- Opening and placing Dungaw and Pane ---------------------------------

/// Opens whatever the layout needs that isn't open yet, then places the
/// windows once they appear.
fn start_layout(layout: Layout, focus: bool) {
    let c = cfg();
    if layout.needs_pane() {
        if let Some(p) = &c.pane {
            if layout::find_window(p).is_none() {
                util::log("starting Pane");
                util::run(p, None);
            }
        }
    }
    if layout.needs_dungaw() {
        if let Some(d) = &c.dungaw {
            if layout::find_window(d).is_none() {
                util::log("starting Dungaw");
                util::run(d, None);
            }
        }
    }
    WAIT.with(|w| w.set(Some(Wait { layout, deadline: Instant::now() + Duration::from_secs(25), focus })));
    let hwnd = MAIN.with(|m| m.get());
    unsafe {
        SetTimer(Some(hwnd), TIMER_WAIT, 250, None);
    }
}

fn windows_for(layout: Layout, c: &Config) -> (Option<HWND>, Option<HWND>) {
    let pane = if layout.needs_pane() { c.pane.as_deref().and_then(layout::find_window) } else { None };
    let dungaw = if layout.needs_dungaw() { c.dungaw.as_deref().and_then(layout::find_window) } else { None };
    (pane, dungaw)
}

fn wait_tick() {
    let hwnd = MAIN.with(|m| m.get());
    let Some(wait) = WAIT.with(|w| w.get()) else {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_WAIT);
        }
        return;
    };
    let c = cfg();
    let (pane, dungaw) = windows_for(wait.layout, &c);
    let ready = (!wait.layout.needs_pane() || pane.is_some() || c.pane.is_none())
        && (!wait.layout.needs_dungaw() || dungaw.is_some() || c.dungaw.is_none());
    let late = Instant::now() > wait.deadline;
    if !ready && !late {
        return;
    }
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_WAIT);
    }
    WAIT.with(|w| w.set(None));
    if late && !ready {
        util::log("gave up waiting for windows; placing what's open");
    }
    // Don't bury the welcome tour or What's new behind Dungaw.
    let focus = wait.focus && !panels::is_open();
    layout::arrange(&c, wait.layout, pane, dungaw, focus, dock_reserve());
    LAST_LAYOUT.with(|l| l.set(wait.layout));
    // Apps sometimes restore their own saved size just after opening:
    // place them once more a moment later.
    unsafe {
        SetTimer(Some(hwnd), TIMER_SECOND_PASS, 1500, None);
    }
}

fn arrange_now(layout: Layout, focus: bool) {
    let c = cfg();
    let (pane, dungaw) = windows_for(layout, &c);
    layout::arrange(&c, layout, pane, dungaw, focus, dock_reserve());
}

fn arrange_command() {
    let layout = match cfg().layout {
        Layout::None => Layout::Split,
        l => l,
    };
    start_layout(layout, true);
}

/// Focuses the app if it's open, else starts it (with an argument).
fn open_app(exe: Option<&std::path::Path>, arg: Option<String>, name: &str) {
    let Some(exe) = exe else {
        notify("Glint", &format!("{name} isn't installed where Glint looked. Set its path in Glint settings."), true);
        return;
    };
    match (&arg, layout::find_window(exe)) {
        (None, Some(h)) => layout::bring_forward(h),
        _ => {
            util::run(exe, arg.as_deref());
        }
    }
}

fn open_url(url: &str) {
    let c = cfg();
    match &c.dungaw {
        // Dungaw passes the address to its open window when it's running.
        Some(d) => {
            util::run(d, Some(&util::quote_arg(url)));
        }
        None => {
            util::shell_open(url);
        }
    }
}

/// Runs a result chosen in the search box.
fn run(act: Act) {
    let c = cfg();
    match act {
        Act::App(target) => {
            util::shell_open(&target);
        }
        Act::Folder(p) => match &c.pane {
            Some(pane) => {
                util::run(pane, Some(&util::quote_arg(&p.to_string_lossy())));
            }
            None => {
                util::shell_open(&p.to_string_lossy());
            }
        },
        Act::File(p) => {
            util::shell_open(&p.to_string_lossy());
        }
        Act::Url(u) => open_url(&u),
        Act::Web(q) => open_url(&c.search_url.replace("{q}", &util::url_encode(&q))),
        Act::OpenDungaw => open_app(c.dungaw.as_deref(), None, "Dungaw"),
        Act::OpenPane => open_app(c.pane.as_deref(), None, "Pane"),
        Act::Arrange => arrange_command(),
        Act::Taskbar => toggle_takeover(),
        Act::Settings => panels::open(panels::Mode::Settings),
        Act::Quit => unsafe {
            let _ = DestroyWindow(MAIN.with(|m| m.get()));
        },
        Act::Lock => unsafe {
            let _ = windows::Win32::System::Shutdown::LockWorkStation();
        },
        Act::SignOut => unsafe {
            use windows::Win32::System::Shutdown::{ExitWindowsEx, EWX_LOGOFF, SHTDN_REASON_FLAG_PLANNED};
            quit_cleanup();
            let _ = ExitWindowsEx(EWX_LOGOFF, SHTDN_REASON_FLAG_PLANNED);
        },
        Act::Restart => shut_down(true),
        Act::ShutDown => shut_down(false),
    }
}

fn shut_down(restart: bool) {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    quit_cleanup();
    let exe = std::path::Path::new(&root).join(r"System32\shutdown.exe");
    util::run(&exe, Some(if restart { "/r /t 0" } else { "/s /t 0" }));
}

// --- Tray icon -----------------------------------------------------------

fn tray_data() -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: MAIN.with(|m| m.get()),
        uID: 1,
        ..Default::default()
    };
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = TRAY_ICON.with(|t| t.get());
    util::copy_into(&mut nid.szTip, "Glint");
    nid
}

fn add_tray_icon() {
    let nid = tray_data();
    unsafe {
        // Already there (re-added after a tray restart): update it instead.
        if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() && !Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
            util::log("couldn't add the tray icon");
        }
    }
}

fn notify(title: &str, body: &str, warning: bool) {
    let mut nid = tray_data();
    nid.uFlags = NIF_INFO;
    util::copy_into(&mut nid.szInfoTitle, title);
    util::copy_into(&mut nid.szInfo, body);
    nid.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO } | NOTIFY_ICON_INFOTIP_FLAGS(0);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn tray_menu(hwnd: HWND) {
    use crate::menu::Item;
    let c = cfg();
    let takeover = TAKEOVER.with(|t| t.get());
    let act = |id: u32, label: String, h: &Option<config::Hotkey>| Item::Action {
        id,
        label,
        shortcut: h.as_ref().map(|h| h.text.clone()),
        checked: false,
    };
    let mut items = Vec::new();
    match updater::state() {
        updater::State::Available(r) => {
            items.push(Item::action(CMD_UPDATE, format!("Update to Glint {}", r.version)));
            items.push(Item::Separator);
        }
        updater::State::Ready(v) => {
            items.push(Item::action(CMD_UPDATE, format!("Restart to update to Glint {v}")));
            items.push(Item::Separator);
        }
        _ => {}
    }
    items.push(act(CMD_SEARCH, "Search".into(), &c.hotkey_search));
    items.push(act(CMD_ARRANGE, "Arrange Pane and Dungaw".into(), &c.hotkey_arrange));
    items.push(act(CMD_TASKBAR, if takeover { "Use the Windows taskbar" } else { "Use Glint's dock" }.into(), &c.hotkey_taskbar));
    items.push(Item::Separator);
    items.push(Item::Action { id: CMD_LOGIN, label: "Start Glint when I sign in".into(), shortcut: None, checked: c.start_at_login });
    items.push(Item::action(CMD_DEFAULT_BROWSER, "Make Dungaw my default browser…"));
    items.push(Item::action(CMD_SETTINGS, "Glint settings"));
    items.push(Item::Separator);
    items.push(Item::action(CMD_QUIT, "Quit Glint"));
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let cmd = menu::show(items, menu::above_dock(pt)).unwrap_or(0);
    unsafe {
        match cmd {
            CMD_UPDATE => updater::install(hwnd, WM_UPDATE_STAGED),
            CMD_SEARCH => search::show(),
            CMD_ARRANGE => arrange_command(),
            CMD_TASKBAR => toggle_takeover(),
            CMD_LOGIN => {
                save_setting("start_at_login", if c.start_at_login { "false" } else { "true" });
            }
            CMD_DEFAULT_BROWSER => {
                util::shell_open("ms-settings:defaultapps");
            }
            CMD_SETTINGS => panels::open(panels::Mode::Settings),
            CMD_RELOAD => reload_settings(true),
            CMD_QUIT => {
                let _ = DestroyWindow(hwnd);
            }
            _ => {}
        }
    }
}

/// Changes one `key = value` line in the settings file, keeping the rest,
/// and applies just that change: no re-read of the file, no rebuild of the
/// parts it doesn't touch. (Edits made by hand still get a full reload.)
pub(crate) fn save_setting(key: &str, value: &str) {
    let t0 = Instant::now();
    write_setting(key, value);
    let mut c = cfg();
    let key = key.to_ascii_lowercase();
    match config::set(&mut c, &key, value) {
        Some(true) => {
            // The watcher would see the new file time: it's ours.
            CONFIG_STAMP.with(|s| s.set(config_stamp()));
            apply_config(c);
        }
        _ => reload_settings(false),
    }
    util::log(&format!("saved {key} in {} ms", t0.elapsed().as_millis()));
}

pub(crate) fn write_setting(key: &str, value: &str) {
    let path = config::path();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut found = false;
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| {
            let t = line.trim_start();
            if !t.starts_with('#') && t.split('=').next().is_some_and(|k| k.trim().eq_ignore_ascii_case(key)) {
                found = true;
                format!("{key} = {value}")
            } else {
                line.to_string()
            }
        })
        .collect();
    if !found {
        lines.push(format!("{key} = {value}"));
    }
    let _ = std::fs::write(&path, lines.join("\r\n") + "\r\n");
}

// --- Main window: tray, hotkeys, timers ----------------------------------

fn quit_cleanup() {
    tray::set_hosting(false);
    if TAKEOVER.with(|t| t.get()) {
        let mut saved = SAVED_WORK_AREA.with(|s| s.get());
        layout::set_windows_ui(true, 0, &mut saved);
        SAVED_WORK_AREA.with(|s| s.set(saved));
        TAKEOVER.with(|t| t.set(false));
        dock::set_enabled(false);
    }
    keys::uninstall();
    let nid = tray_data();
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != 0 && msg == TASKBAR_CREATED.with(|t| t.get()) {
        // Explorer restarted: put the icon back, and keep the taskbar hidden
        // if it was.
        add_tray_icon();
        let own = OWN_ANNOUNCE_UNTIL.with(|o| o.get()).is_some_and(|t| Instant::now() < t);
        if !own && TAKEOVER.with(|t| t.get()) {
            // Explorer restarted: hide its taskbar again and win the tray back.
            let mut saved = None;
            layout::set_windows_ui(false, work_area_reserve(), &mut saved);
            SAVED_WORK_AREA.with(|s| s.set(saved));
            tray::keep_on_top();
            announce_taskbar_created();
            dock::refresh();
        }
        return LRESULT(0);
    }
    match msg {
        WM_TRAY => {
            match lp.0 as u32 {
                WM_LBUTTONUP => {
                    if search::is_visible() {
                        search::hide();
                    } else {
                        search::show();
                    }
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(hwnd),
                NIN_BALLOONUSERCLICK => updater::install(hwnd, WM_UPDATE_STAGED),
                _ => {}
            }
            LRESULT(0)
        }
        WM_SHOW_SEARCH => {
            search::show();
            LRESULT(0)
        }
        WM_WIN_TAP => {
            dock::toggle_start();
            LRESULT(0)
        }
        WM_UPDATE_CHECKED => {
            // A new version: fetch it quietly, then ask when to install it.
            if let updater::State::Available(_) = updater::state() {
                updater::download(hwnd, WM_UPDATE_READY);
            }
            panels::repaint();
            LRESULT(0)
        }
        WM_UPDATE_READY => {
            match updater::state() {
                updater::State::Ready(v) => ask_about_update(hwnd, &v),
                updater::State::Available(r) => {
                    // Couldn't download it: say it's there, once.
                    if util::reg_get_string(r"Software\Glint", "UpdateNotified").as_deref() != Some(r.version.as_str()) {
                        util::reg_set_string(r"Software\Glint", "UpdateNotified", &r.version);
                        notify(&format!("Glint {} is available", r.version), "Click here to update, or use the tray menu or Settings \u{203A} Updates.", false);
                    }
                }
                _ => {}
            }
            panels::repaint();
            LRESULT(0)
        }
        WM_UPDATE_ANSWER => {
            if wp.0 == 1 {
                // Restart now: the swap happens on the next settings tick.
                updater::apply_now();
            } else {
                util::log("update: will install at the next launch");
            }
            panels::repaint();
            LRESULT(0)
        }
        WM_UPDATE_STAGED => {
            if wp.0 == 1 {
                notify("Updating Glint", "Glint restarts with the new version in a few seconds.", false);
            } else if let updater::State::Failed(e) = updater::state() {
                notify("Glint couldn't update", &e, true);
            }
            panels::repaint();
            LRESULT(0)
        }
        WM_SEARCH_KEY => {
            if search::is_visible() {
                search::hide();
            } else {
                search::show();
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            match wp.0 as i32 {
                // (Without the hook a game can't get the shortcut back, but
                // at least search doesn't open over it.)
                HK_SEARCH if !search::is_visible() && keys::leave_to_app() => {}
                HK_SEARCH => {
                    if search::is_visible() {
                        search::hide();
                    } else {
                        search::show();
                    }
                }
                HK_ARRANGE => arrange_command(),
                HK_TASKBAR => toggle_takeover(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wp.0 {
                TIMER_WAIT => wait_tick(),
                TIMER_BG => {
                    let c = cfg();
                    if !c.bg_end_unused.is_empty() {
                        // Scanning reads every process: off the UI thread.
                        let (list, min) = (c.bg_end_unused.clone(), c.bg_idle_minutes);
                        std::thread::spawn(move || bgapps::end_unused(&list, min));
                    }
                }
                TIMER_PERF => {
                    static ROUNDS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                    let n = ROUNDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    util::log(&util::perf_line());
                    if n == 10 {
                        SetTimer(Some(hwnd), TIMER_PERF, 60 * 60_000, None);
                    }
                }
                TIMER_PROMPT => {
                    let _ = KillTimer(Some(hwnd), TIMER_PROMPT);
                    if let updater::State::Ready(v) = updater::state() {
                        ask_about_update(hwnd, &v);
                    }
                }
                TIMER_GREET => {
                    let _ = KillTimer(Some(hwnd), TIMER_GREET);
                    if !panels::is_open() {
                        dock::greet();
                    }
                }
                TIMER_UPDATE => {
                    SetTimer(Some(hwnd), TIMER_UPDATE, 30 * 60 * 1000, None);
                    if cfg().check_updates {
                        updater::maybe_check(hwnd, WM_UPDATE_CHECKED);
                    }
                }
                TIMER_CONFIG => {
                    guard::beat();
                    if try_update(false) {
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                    // Settings file saved in an editor: apply it.
                    let stamp = config_stamp();
                    if stamp.is_some() && stamp != CONFIG_STAMP.with(|s| s.get()) {
                        util::log("settings file changed; reloading");
                        reload_settings(true);
                    }
                }
                TIMER_SECOND_PASS => {
                    let _ = KillTimer(Some(hwnd), TIMER_SECOND_PASS);
                    let last = LAST_LAYOUT.with(|l| l.get());
                    arrange_now(last, false);
                    util::trim_memory();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            // Screens or scaling changed: re-reserve the dock's space.
            if TAKEOVER.with(|t| t.get()) {
                set_takeover(true);
            }
            dock::refresh();
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wp.0 != 0 {
                quit_cleanup();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            quit_cleanup();
            util::log("quit");
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
