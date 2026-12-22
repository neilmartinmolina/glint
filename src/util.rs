// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Small helpers: wide strings, the data folder, the log, the registry.

use std::io::Write;
use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_SZ,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, SetProcessWorkingSetSize};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow, SW_SHOWNORMAL,
};

pub use crate::text::{quote_arg, url_encode};

/// Glint's version as people see it ("0.4.5.6" for Cargo's "0.4.5+6").
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").replace('+', ".")
}

/// A UTF-16 string with its terminating zero, for Win32.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// UTF-16 up to the first zero.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Copies `s` into a fixed Win32 text field, cut to fit, zero-terminated.
pub fn copy_into(dst: &mut [u16], s: &str) {
    let mut n = 0;
    for c in s.encode_utf16() {
        if n + 1 >= dst.len() {
            break;
        }
        dst[n] = c;
        n += 1;
    }
    dst[n] = 0;
}

/// %APPDATA%\Glint: settings and the log.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Glint");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn log_path() -> PathBuf {
    data_dir().join("glint.log")
}

/// Starts a fresh log when the old one has grown past 256 KB.
pub fn init_log() {
    let path = log_path();
    if std::fs::metadata(&path).map(|m| m.len() > 256 * 1024).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if !std::env::args().any(|a| a == "--guard") {
        log(&format!("Glint {} starting", version()));
    }
}

pub fn log(msg: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{secs}] {msg}");
    }
}

/// Expands %VARIABLES% and a leading ~ (the user's folder).
pub fn expand(s: &str) -> String {
    let mut s = s.to_string();
    if let Some(rest) = s.strip_prefix('~') {
        if let Some(home) = std::env::var_os("USERPROFILE") {
            s = format!("{}{}", home.to_string_lossy(), rest);
        }
    }
    if !s.contains('%') {
        return s;
    }
    let src = wide(&s);
    let mut buf = vec![0u16; 4096];
    let n = unsafe { ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), Some(&mut buf)) } as usize;
    if n == 0 || n > buf.len() {
        return s;
    }
    from_wide(&buf)
}

/// Opens a file, folder, address or `shell:` target the way Windows would.
pub fn shell_open(target: &str) -> bool {
    let t = HSTRING::from(target);
    let r = unsafe { ShellExecuteW(None::<HWND>, &HSTRING::from("open"), &t, None, None, SW_SHOWNORMAL) };
    let ok = r.0 as isize > 32;
    if !ok {
        log(&format!("could not open {target}"));
    }
    ok
}

/// Starts a program with an optional (already quoted) argument string.
pub fn run(exe: &Path, args: Option<&str>) -> bool {
    let file = HSTRING::from(exe.as_os_str());
    let dir = exe.parent().map(|p| HSTRING::from(p.as_os_str()));
    let params = args.map(HSTRING::from);
    let r = unsafe {
        ShellExecuteW(
            None::<HWND>,
            &HSTRING::from("open"),
            &file,
            params.as_ref().map(|p| PCWSTR(p.as_ptr())).unwrap_or(PCWSTR::null()),
            dir.as_ref().map(|d| PCWSTR(d.as_ptr())).unwrap_or(PCWSTR::null()),
            SW_SHOWNORMAL,
        )
    };
    let ok = r.0 as isize > 32;
    if !ok {
        log(&format!("could not start {}", exe.display()));
    }
    ok
}

/// Gives back memory pages Glint isn't using right now. Windows pages them
/// back in on demand, so this only makes the resting footprint honest.
/// One line on Glint's footprint for the log: memory in use, CPU time so
/// far, and GDI/USER objects (to spot leaks over hours).
pub fn perf_line() -> String {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetProcessTimes;
    use windows::Win32::System::Threading::{GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS};
    unsafe {
        let p = GetCurrentProcess();
        let mut m = PROCESS_MEMORY_COUNTERS { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
        let _ = GetProcessMemoryInfo(p, &mut m, m.cb);
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let _ = GetProcessTimes(p, &mut c, &mut e, &mut k, &mut u);
        let ticks = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) / 10_000;
        format!(
            "perf: {:.1} MB in use (peak {:.1}), CPU {} ms, GDI {}, USER {}",
            m.WorkingSetSize as f64 / 1048576.0,
            m.PeakWorkingSetSize as f64 / 1048576.0,
            ticks(k) + ticks(u),
            GetGuiResources(p, GR_GDIOBJECTS),
            GetGuiResources(p, GR_USEROBJECTS),
        )
    }
}

pub fn trim_memory() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

// --- HKEY_CURRENT_USER helpers -------------------------------------------

pub fn reg_get_string(key: &str, name: &str) -> Option<String> {
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    (r == ERROR_SUCCESS).then(|| from_wide(&buf))
}

pub fn reg_get_dword(key: &str, name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    (r == ERROR_SUCCESS).then_some(value)
}

pub fn reg_set_string(key: &str, name: &str, value: &str) -> bool {
    let data = wide(value);
    let r = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    };
    r == ERROR_SUCCESS
}

pub fn reg_set_dword(key: &str, name: &str, value: u32) -> bool {
    let r = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_DWORD.0,
            Some((&value as *const u32).cast()),
            4,
        )
    };
    r == ERROR_SUCCESS
}

pub fn reg_delete(key: &str, name: &str) {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name));
    }
}

/// Brings a window to the front even when Windows would rather flash its
/// taskbar button (Glint isn't the active app when the dock is clicked).
pub fn force_foreground(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        // Tying input to a frozen app's thread can freeze Glint too.
        let frozen = !fg.is_invalid() && windows::Win32::UI::WindowsAndMessaging::IsHungAppWindow(fg).as_bool();
        if fg_thread != 0 && fg_thread != me && !frozen {
            let _ = AttachThreadInput(fg_thread, me, true);
            let _ = SetForegroundWindow(hwnd);
            let _ = BringWindowToTop(hwnd);
            let _ = AttachThreadInput(fg_thread, me, false);
        } else {
            let _ = SetForegroundWindow(hwnd);
            let _ = BringWindowToTop(hwnd);
        }
    }
}

/// DrawTextW that's safe with empty text: Windows may read the text even
/// when told it's zero long, and empty text in Rust has no real address.
pub unsafe fn draw_text(
    dc: windows::Win32::Graphics::Gdi::HDC,
    w: &mut [u16],
    r: &mut windows::Win32::Foundation::RECT,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) -> i32 {
    use windows::Win32::Graphics::Gdi::{DrawTextW, DT_CALCRECT};
    if w.is_empty() {
        if flags.0 & DT_CALCRECT.0 != 0 {
            r.right = r.left;
            r.bottom = r.top;
        }
        return 0;
    }
    DrawTextW(dc, w, r, flags)
}

/// Windows' Accessibility › Visual effects › Animation effects is off:
/// Glint skips its own animations too. Read at most every 2 seconds.
pub fn reduced_motion() -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    // Bit 63: value, low bits: when it was read (ms since an epoch of our own).
    static CACHE: AtomicU64 = AtomicU64::new(0);
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let now = START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1;
    let c = CACHE.load(Ordering::Relaxed);
    let at = c & !(1 << 63);
    if at != 0 && now.saturating_sub(at) < 2000 {
        return c >> 63 == 1;
    }
    let mut on = windows::core::BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    let reduced = !on.as_bool();
    CACHE.store(now | ((reduced as u64) << 63), Ordering::Relaxed);
    reduced
}
