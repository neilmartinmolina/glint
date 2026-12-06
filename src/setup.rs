// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Glint Setup: the same exe, run as "Glint-…-setup.exe" (or with
//! --install), installs Glint for this Windows user; run with --uninstall
//! (from Installed apps) it removes it.
//!
//! Installing copies Glint to %LOCALAPPDATA%\Programs\Glint, adds a Start
//! menu shortcut (and a desktop one if asked), an entry in Installed apps,
//! and starts Glint. No admin rights needed.

use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::search::{ACCENT, BG, DIM, LINE, ROW_SEL, TEXT};
use crate::{gfx, util};

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Glint";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const GLINT_KEY: &str = r"Software\Glint";

/// Where Glint lives once installed.
pub fn install_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join(r"Programs\Glint")
}

fn start_menu_link() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join(r"Microsoft\Windows\Start Menu\Programs\Glint.lnk")
}

fn desktop_link() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join(r"Desktop\Glint.lnk")
}

/// Whether this run is Setup: named like a setup file, or --install.
pub fn is_setup_run(args: &[String]) -> bool {
    let named = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .is_some_and(|n| n.contains("setup"));
    named || args.iter().any(|a| a == "--install")
}

// --- Installing and removing -------------------------------------------------

/// Asks a running Glint to quit (it gives the taskbar back) and waits.
fn stop_running_glint() {
    unsafe {
        let Ok(h) = FindWindowW(w!("GlintMain"), None) else { return };
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == std::process::id() {
            return;
        }
        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        crate::wait_for_exit(pid);
    }
}

fn make_shortcut(link: &Path, target: &Path) -> bool {
    unsafe {
        let Ok(sl) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return false };
        let t = HSTRING::from(target.as_os_str());
        let _ = sl.SetPath(&t);
        let _ = sl.SetIconLocation(&t, 0);
        let _ = sl.SetDescription(w!("Glint: a light launcher for Dungaw and Pane"));
        if let Some(dir) = target.parent() {
            let _ = sl.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()));
        }
        if let Ok(store) = sl.cast::<windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore>() {
            crate::identity::stamp_shortcut(&store);
        }
        let Ok(pf) = sl.cast::<IPersistFile>() else { return false };
        if let Some(parent) = link.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        pf.Save(&HSTRING::from(link.as_os_str()), true).is_ok()
    }
}

/// Installs (or updates) Glint for this user. Returns the installed exe.
fn install(start_at_login: bool, desktop: bool) -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let target = dir.join("Glint.exe");
    stop_running_glint();
    // The version being replaced stays as the fallback, if it's older.
    if let Some(v) = crate::versions::file_version(&target) {
        if crate::versions::newer(&util::version(), &v) {
            let _ = std::fs::copy(&target, dir.join(crate::versions::PREV));
            crate::versions::clear_bad();
        }
    }
    // The old copy may take a moment to let go of its file.
    let mut copied = Err(String::new());
    for _ in 0..20 {
        match std::fs::copy(&me, &target) {
            Ok(_) => {
                copied = Ok(());
                break;
            }
            Err(e) => {
                copied = Err(e.to_string());
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
    }
    copied.map_err(|e| format!("Couldn't copy Glint: {e}"))?;

    make_shortcut(&start_menu_link(), &target);
    if desktop {
        make_shortcut(&desktop_link(), &target);
    }

    // The Installed apps entry.
    let t = target.to_string_lossy().into_owned();
    let size_kb = std::fs::metadata(&target).map(|m| (m.len() / 1024) as u32).unwrap_or(800);
    for (name, value) in [
        ("DisplayName", "Glint".to_string()),
        ("DisplayVersion", util::version()),
        ("Publisher", "neilmartinmolina".to_string()),
        ("DisplayIcon", t.clone()),
        ("InstallLocation", dir.to_string_lossy().into_owned()),
        ("UninstallString", format!("{} --uninstall", util::quote_arg(&t))),
        ("URLInfoAbout", crate::panels::REPO_URL.to_string()),
        ("HelpLink", crate::panels::REPO_URL.to_string()),
    ] {
        util::reg_set_string(UNINSTALL_KEY, name, &value);
    }
    util::reg_set_dword(UNINSTALL_KEY, "NoModify", 1);
    util::reg_set_dword(UNINSTALL_KEY, "NoRepair", 1);
    util::reg_set_dword(UNINSTALL_KEY, "EstimatedSize", size_kb);
    crate::identity::register_app_path(&t);

    // Settings: create the file with its comments, then the sign-in choice.
    let _ = crate::config::load();
    crate::write_setting("start_at_login", if start_at_login { "true" } else { "false" });
    if start_at_login {
        util::reg_set_string(RUN_KEY, "Glint", &format!("{} --login", util::quote_arg(&t)));
    } else {
        util::reg_delete(RUN_KEY, "Glint");
    }
    util::log(&format!("setup: installed {} to {}", util::version(), dir.display()));
    Ok(target)
}

/// Removes Glint (from Installed apps). Settings in %APPDATA%\Glint stay.
pub fn uninstall() {
    unsafe {
        let answer = MessageBoxW(
            None,
            w!("Remove Glint from this PC?\n\nThe Windows taskbar comes back. Your settings stay in %APPDATA%\\Glint in case you reinstall."),
            w!("Uninstall Glint"),
            MB_YESNO | MB_ICONQUESTION,
        );
        if answer != IDYES {
            return;
        }
    }
    stop_running_glint();
    crate::layout::emergency_show_taskbar();
    util::reg_delete(RUN_KEY, "Glint");
    if util::reg_get_dword(GLINT_KEY, "SetStartupDelay") == Some(1) {
        util::reg_delete(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize", "StartupDelayInMSec");
        util::reg_delete(GLINT_KEY, "SetStartupDelay");
    }
    crate::identity::forget();
    let _ = std::fs::remove_file(start_menu_link());
    let _ = std::fs::remove_file(desktop_link());
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY));
    }
    // The folder holds this running exe: remove it a moment after we exit.
    let dir = install_dir();
    if dir.is_dir() {
        let cmd = format!("ping -n 3 127.0.0.1 >nul & rmdir /s /q {}", util::quote_arg(&dir.to_string_lossy()));
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd.exe").args(["/c", &cmd]).creation_flags(CREATE_NO_WINDOW).spawn();
    }
    unsafe {
        MessageBoxW(None, w!("Glint was removed."), w!("Uninstall Glint"), MB_OK | MB_ICONINFORMATION);
    }
}

// --- The Setup window --------------------------------------------------------

#[derive(Clone, PartialEq)]
enum Stage {
    Ready,
    Done(PathBuf),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Login,
    Desktop,
    Primary,
    Secondary,
}

struct Ui {
    stage: Stage,
    login: bool,
    desktop: bool,
    hover: Option<Hit>,
    updating: bool,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui { stage: Stage::Ready, login: true, desktop: false, hover: None, updating: false });
}

/// Runs Setup's window until it closes.
pub fn run() {
    unsafe {
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(hinst), PCWSTR(1 as _)).unwrap_or_default(),
            lpszClassName: w!("GlintSetup"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        UI.with(|u| u.borrow_mut().updating = install_dir().join("Glint.exe").is_file());
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("GlintSetup"), w!("Glint Setup"), style, CW_USEDEFAULT, CW_USEDEFAULT, 100, 100, None, None, Some(hinst), None) else {
            return;
        };
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(20), (&dark as *const u32).cast(), 4);
        let caption = BG;
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(35), (&caption as *const COLORREF).cast(), 4);
        let dpi = GetDpiForWindow(hwnd);
        let s = dpi as f32 / 96.0;
        let mut r = RECT { left: 0, top: 0, right: (520.0 * s) as i32, bottom: (380.0 * s) as i32 };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi);
        let m = crate::layout::primary_monitor_rect();
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let _ = SetWindowPos(hwnd, None, m.left + (m.right - m.left - w) / 2, m.top + (m.bottom - m.top - h) / 2, w, h, SWP_NOZORDER);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

struct Geo {
    s: f32,
    w: i32,
    h: i32,
    login: RECT,
    desktop: RECT,
    primary: RECT,
    secondary: RECT,
}

fn geo(hwnd: HWND) -> Geo {
    let s = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    let px = |v: f32| (v * s).round() as i32;
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let (w, h) = (rc.right, rc.bottom);
    let pad = px(32.0);
    let row = |top: f32| RECT { left: pad, top: px(top), right: w - pad, bottom: px(top + 52.0) };
    let primary = RECT { left: w - pad - px(150.0), top: h - pad - px(40.0), right: w - pad, bottom: h - pad };
    let secondary = RECT { left: primary.left - px(12.0) - px(110.0), top: primary.top, right: primary.left - px(12.0), bottom: primary.bottom };
    Geo { s, w, h, login: row(158.0), desktop: row(218.0), primary, secondary }
}

fn hit(hwnd: HWND, x: i32, y: i32) -> Option<Hit> {
    let g = geo(hwnd);
    let stage = UI.with(|u| u.borrow().stage.clone());
    let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    if inside(&g.primary) {
        return Some(Hit::Primary);
    }
    if inside(&g.secondary) && stage != Stage::Ready {
        return Some(Hit::Secondary);
    }
    if stage == Stage::Ready {
        if inside(&g.login) {
            return Some(Hit::Login);
        }
        if inside(&g.desktop) {
            return Some(Hit::Desktop);
        }
    }
    None
}

fn click(hwnd: HWND, h: Hit) {
    let stage = UI.with(|u| u.borrow().stage.clone());
    match (h, stage) {
        (Hit::Login, Stage::Ready) => UI.with(|u| {
            let mut u = u.borrow_mut();
            u.login = !u.login;
        }),
        (Hit::Desktop, Stage::Ready) => UI.with(|u| {
            let mut u = u.borrow_mut();
            u.desktop = !u.desktop;
        }),
        (Hit::Primary, Stage::Ready) | (Hit::Primary, Stage::Failed(_)) => {
            let (login, desktop) = UI.with(|u| (u.borrow().login, u.borrow().desktop));
            unsafe {
                SetCursor(LoadCursorW(None, IDC_WAIT).ok());
            }
            let result = install(login, desktop);
            UI.with(|u| {
                u.borrow_mut().stage = match result {
                    Ok(p) => Stage::Done(p),
                    Err(e) => Stage::Failed(e),
                }
            });
        }
        (Hit::Primary, Stage::Done(exe)) => {
            util::run(&exe, None);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }
        (Hit::Secondary, _) => unsafe {
            let _ = DestroyWindow(hwnd);
            return;
        },
        _ => {}
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pos = || ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
    match msg {
        WM_MOUSEMOVE => {
            let (x, y) = pos();
            let h = hit(hwnd, x, y);
            let changed = UI.with(|u| {
                let mut u = u.borrow_mut();
                let c = u.hover != h;
                u.hover = h;
                c
            });
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = pos();
            if let Some(h) = hit(hwnd, x, y) {
                click(hwnd, h);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let g = geo(hwnd);
    let s = g.s;
    let px = |v: f32| (v * s).round() as i32;
    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, g.w.max(1), g.h.max(1));
    let old = SelectObject(mem, bmp.into());
    SetBkMode(mem, TRANSPARENT);
    let bg = CreateSolidBrush(BG);
    FillRect(mem, &RECT { left: 0, top: 0, right: g.w, bottom: g.h }, bg);
    let _ = DeleteObject(bg.into());
    let font = |h: f32, weight: i32| {
        let height = -px(h);
        CreateFontW(height, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, gfx::pick_face(w!("Segoe UI"), height))
    };
    let (title, head, body, small) = (font(26.0, 600), font(14.5, 600), font(13.5, 400), font(12.0, 400));
    let text = |s: &str, mut r: RECT, f: HFONT, color: COLORREF, flags: DRAW_TEXT_FORMAT| {
        SelectObject(mem, f.into());
        SetTextColor(mem, color);
        let mut w: Vec<u16> = s.encode_utf16().collect();
        crate::util::draw_text(mem, &mut w, &mut r, flags | DT_NOPREFIX);
    };
    let ui = UI.with(|u| (u.borrow().stage.clone(), u.borrow().login, u.borrow().desktop, u.borrow().hover, u.borrow().updating));
    let (stage, login, desktop, hover, updating) = ui;
    let pad = px(32.0);

    // The glint star and the title.
    let (cx, cy) = (pad + px(16.0), px(52.0));
    for (long, short, color) in [(20.0f32, 4.5f32, ACCENT), (8.0, 2.2, COLORREF(255 | (226 << 8) | (170 << 16)))] {
        let pts: Vec<(f32, f32)> = (0..8)
            .map(|i| {
                let a = std::f32::consts::FRAC_PI_4 * i as f32 - std::f32::consts::FRAC_PI_2;
                let r = if i % 2 == 0 { long } else { short } * s;
                (cx as f32 + r * a.cos(), cy as f32 + r * a.sin())
            })
            .collect();
        gfx::polygon(mem, &pts, color);
    }
    let left = pad + px(48.0);
    text("Glint", RECT { left, top: px(28.0), right: g.w - pad, bottom: px(64.0) }, title, TEXT, DT_SINGLELINE | DT_VCENTER);
    text(
        &format!("Version {} \u{00B7} by neilmartinmolina", util::version()),
        RECT { left, top: px(64.0), right: g.w - pad, bottom: px(84.0) },
        small,
        DIM,
        DT_SINGLELINE | DT_VCENTER,
    );
    let intro = match &stage {
        Stage::Ready if updating => "Glint is already on this PC. Setup will update it to this version and restart it.",
        Stage::Ready => "A light launcher for Windows 11 that puts Dungaw and Pane first. Glint installs just for you, no admin needed.",
        Stage::Done(_) => "Glint is installed. Find it in the Start menu, and remove it any time from Installed apps.",
        Stage::Failed(_) => "Something went wrong.",
    };
    text(intro, RECT { left: pad, top: px(104.0), right: g.w - pad, bottom: px(146.0) }, body, DIM, DT_WORDBREAK);

    match &stage {
        Stage::Ready => {
            for (r, label, desc, on, h) in [
                (g.login, "Start Glint when I sign in", "Recommended: Glint takes over right after sign-in", login, Hit::Login),
                (g.desktop, "Desktop shortcut", "Also put a Glint shortcut on the desktop", desktop, Hit::Desktop),
            ] {
                gfx::round_rect(mem, r, px(24.0), if hover == Some(h) { COLORREF(30 | (28 << 8) | (32 << 16)) } else { COLORREF(19 | (18 << 8) | (21 << 16)) });
                let mid = (r.top + r.bottom) / 2;
                let tr = RECT { left: r.left + px(16.0), right: r.right - px(70.0), ..r };
                text(label, RECT { top: mid - px(19.0), bottom: mid + px(1.0), ..tr }, head, TEXT, DT_SINGLELINE | DT_VCENTER);
                text(desc, RECT { top: mid + px(1.0), bottom: mid + px(19.0), ..tr }, small, DIM, DT_SINGLELINE | DT_VCENTER);
                let t = RECT { left: r.right - px(16.0) - px(44.0), top: mid - px(12.0), right: r.right - px(16.0), bottom: mid + px(12.0) };
                gfx::round_rect(mem, t, t.bottom - t.top, if on { ACCENT } else { LINE });
                let k = (t.bottom - t.top) - px(6.0);
                let kx = if on { t.right - px(3.0) - k } else { t.left + px(3.0) };
                gfx::ellipse(mem, RECT { left: kx, top: t.top + px(3.0), right: kx + k, bottom: t.top + px(3.0) + k }, if on { BG } else { TEXT });
            }
        }
        Stage::Failed(e) => {
            text(e, RECT { left: pad, top: px(158.0), right: g.w - pad, bottom: px(250.0) }, body, ACCENT, DT_WORDBREAK);
        }
        Stage::Done(_) => {}
    }

    let primary_label = match (&stage, updating) {
        (Stage::Ready, true) => "Update",
        (Stage::Ready, false) => "Install",
        (Stage::Done(_), _) => "Open Glint",
        (Stage::Failed(_), _) => "Try again",
    };
    let hot = hover == Some(Hit::Primary);
    gfx::round_rect(mem, g.primary, px(20.0), if hot { COLORREF(255 | (190 << 8) | (90 << 16)) } else { ACCENT });
    text(primary_label, g.primary, head, BG, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    if stage != Stage::Ready {
        gfx::round_rect(mem, g.secondary, px(20.0), if hover == Some(Hit::Secondary) { COLORREF(56 | (52 << 8) | (46 << 16)) } else { ROW_SEL });
        text("Close", g.secondary, body, TEXT, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }

    for f in [title, head, body, small] {
        let _ = DeleteObject(f.into());
    }
    let _ = BitBlt(hdc, 0, 0, g.w, g.h, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}
