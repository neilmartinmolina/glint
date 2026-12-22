// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! The guard: a tiny second Glint process (`--guard <pid>`) that watches the
//! main one. If Glint ends any way other than quitting (a crash, being
//! ended in Task Manager) or stops responding, the guard gives Windows its
//! taskbar, desktop icons and work area back, and writes why to the log.
//! It costs about a megabyte and sleeps between checks.

use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HWND, RECT, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{layout, util};

/// Starts a guard for this Glint.
pub fn spawn() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    if let Ok(me) = std::env::current_exe() {
        let _ = std::process::Command::new(me)
            .args(["--guard", &std::process::id().to_string()])
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn();
    }
}

/// Glint's main window, if `pid` has one.
fn main_window(pid: u32) -> Option<HWND> {
    unsafe {
        let mut prev: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, prev, w!("GlintMain"), None) {
            prev = Some(h);
            let mut owner = 0u32;
            GetWindowThreadProcessId(h, Some(&mut owner));
            if owner == pid {
                return Some(h);
            }
        }
        None
    }
}

/// Whether some Glint (a new one after an update) is up.
fn any_glint() -> bool {
    unsafe { FindWindowW(w!("GlintMain"), None).is_ok() }
}

/// Windows' taskbar, desktop icons and work area, back as they were.
fn give_back() {
    layout::emergency_show_taskbar();
    unsafe {
        // The work area: the main screen minus the taskbar.
        let m = layout::primary_monitor_rect();
        let mut work = m;
        if let Ok(tb) = FindWindowW(w!("Shell_TrayWnd"), None) {
            let mut r = RECT::default();
            let _ = GetWindowRect(tb, &mut r);
            if r.top > m.top && r.bottom >= m.bottom {
                work.bottom = r.top;
            }
        }
        let _ = SystemParametersInfoW(SPI_SETWORKAREA, 0, Some((&mut work as *mut RECT).cast()), SPIF_SENDCHANGE);
    }
}

/// Runs the guard until Glint is gone.
pub fn run(pid: u32) {
    let Ok(process) = (unsafe {
        OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | windows::Win32::System::Threading::PROCESS_TERMINATE, false, pid)
    }) else {
        return;
    };
    // Ctrl+Alt+Shift+R, the emergency way back: the guard holds it, so it
    // works even when Glint itself is stuck.
    const HK_RESTORE: i32 = 1;
    let register = || unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT};
        RegisterHotKey(None, HK_RESTORE, MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 'R' as u32).is_ok()
    };
    // Right after an update the old guard may still hold it: try again later.
    let mut restore_key = register();
    let started = Instant::now();
    let mut hung_since: Option<Instant> = None;
    let mut gave_back_for_hang = false;
    loop {
        if !restore_key {
            restore_key = register();
        }
        let woke = unsafe { MsgWaitForMultipleObjects(Some(&[process]), false, 2000, QS_HOTKEY) };
        if woke == WAIT_OBJECT_0 {
            break;
        }
        let mut msg = MSG::default();
        let mut restore = false;
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == HK_RESTORE {
                restore = true;
            }
        }
        if restore {
            util::log("guard: Ctrl+Alt+Shift+R: giving Windows its taskbar back and closing Glint");
            give_back();
            match main_window(pid).filter(|h| unsafe { !IsHungAppWindow(*h).as_bool() }) {
                Some(h) => unsafe {
                    let _ = PostMessageW(Some(h), WM_CLOSE, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
                },
                // Stuck: end it (as a normal exit, so it isn't restarted).
                None => unsafe {
                    let _ = windows::Win32::System::Threading::TerminateProcess(process, 0);
                },
            }
            continue;
        }
        // Not responding for a while: the taskbar comes back so the PC stays
        // usable; Glint is left alone in case it recovers.
        let hung = main_window(pid).is_some_and(|h| unsafe { IsHungAppWindow(h).as_bool() });
        match (hung, hung_since) {
            (true, None) => hung_since = Some(Instant::now()),
            (true, Some(t)) if !gave_back_for_hang && t.elapsed() > Duration::from_secs(10) => {
                util::log("guard: Glint stopped responding; showing the Windows taskbar");
                give_back();
                gave_back_for_hang = true;
            }
            (false, _) => {
                if gave_back_for_hang {
                    util::log("guard: Glint is responding again");
                }
                hung_since = None;
                gave_back_for_hang = false;
            }
            _ => {}
        }
    }
    let mut code = 0u32;
    unsafe {
        let _ = GetExitCodeProcess(process, &mut code);
        let _ = CloseHandle(process);
    }
    if code == 0 {
        return; // Quit normally: it put everything back itself.
    }
    // An update starts the new Glint as the old one ends: leave that alone.
    std::thread::sleep(Duration::from_secs(3));
    if any_glint() {
        return;
    }
    util::log(&format!("guard: Glint ended unexpectedly ({}); showing the Windows taskbar", describe(code)));
    give_back();
    // Crashed right at start, or twice in ten minutes: the version before
    // takes over. A one-off crash later on: start this one again.
    let repeated = crate::versions::note_crash();
    let at_start = started.elapsed() < Duration::from_secs(90);
    if at_start || repeated {
        let why = if at_start { "it crashed while starting" } else { "it crashed twice in ten minutes" };
        if crate::versions::fall_back(&format!("Glint {} {why}", util::version())) {
            return;
        }
    }
    if !at_start {
        if let Ok(me) = std::env::current_exe() {
            util::log("guard: starting Glint again");
            let _ = std::process::Command::new(me).spawn();
        }
    }
}

fn describe(code: u32) -> String {
    let what = match code {
        0xC000_0005 => "memory access error",
        0xC000_00FD => "stack overflow",
        0xC000_0409 => "fast fail",
        0xC000_0374 => "heap corruption",
        0xC000_013A => "Ctrl+C",
        1 => "ended by another program",
        _ => "exit code",
    };
    format!("{what}, 0x{code:08X}")
}

// --- The watchdog: where Glint is stuck if it stops responding --------------

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static BEAT: AtomicU64 = AtomicU64::new(0);
static UI_THREAD: AtomicU32 = AtomicU32::new(0);

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Called often from the UI thread (a timer): "still alive".
pub fn beat() {
    BEAT.store(now_secs(), Ordering::Relaxed);
}

/// Starts the watchdog thread for the calling (UI) thread.
pub fn watch_ui() {
    UI_THREAD.store(unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }, Ordering::Relaxed);
    beat();
    std::thread::spawn(|| {
        let mut reported = false;
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let stale = now_secs().saturating_sub(BEAT.load(Ordering::Relaxed));
            if stale >= 8 && !reported {
                reported = true;
                util::log(&format!("hang: Glint's window thread stuck for {stale}s, {}", where_stuck()));
            } else if stale < 8 && reported {
                reported = false;
                util::log("hang: Glint's window thread is running again");
            }
        }
    });
}

/// The stuck thread's position and the Glint code on its stack (return
/// addresses, as glint+offset; the first ones are the innermost calls).
fn where_stuck() -> String {
    use windows::Win32::System::Diagnostics::Debug::{GetThreadContext, CONTEXT, CONTEXT_FLAGS};
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME};
    unsafe {
        let base = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).map(|h| h.0 as usize).unwrap_or(0);
        // The size of Glint's image, to tell its code from Windows'.
        let size = {
            let dos = base as *const u8;
            let pe = base + *(dos.add(0x3C) as *const u32) as usize;
            *((pe + 0x50) as *const u32) as usize
        };
        let ours = |a: usize| a > base && a < base + size;
        let Ok(thread) = OpenThread(THREAD_GET_CONTEXT | THREAD_SUSPEND_RESUME, false, UI_THREAD.load(Ordering::Relaxed)) else {
            return "couldn't look at the thread".into();
        };
        // CONTEXT needs 16-byte alignment.
        #[repr(C, align(16))]
        struct Aligned(CONTEXT);
        let mut ctx: Aligned = std::mem::zeroed();
        ctx.0.ContextFlags = CONTEXT_FLAGS(0x0010_0001 | 0x0010_0002); // CONTROL | INTEGER (AMD64)
        SuspendThread(thread);
        let got = GetThreadContext(thread, &mut ctx.0).is_ok();
        let (rip, rsp) = (ctx.0.Rip as usize, ctx.0.Rsp as usize);
        let frames = if got { glint_frames(rsp) } else { Vec::new() };
        ResumeThread(thread);
        let _ = CloseHandle(thread);
        let at = if ours(rip) { format!("glint+0x{:X}", rip - base) } else { module_of(rip) };
        format!("at {at}; stack: {}", if frames.is_empty() { "?".into() } else { frames.join(" ") })
    }
}

/// Glint's image: where it starts and how big it is.
pub fn image() -> (usize, usize) {
    unsafe {
        let base = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).map(|h| h.0 as usize).unwrap_or(0);
        let dos = base as *const u8;
        let pe = base + *(dos.add(0x3C) as *const u32) as usize;
        (base, *((pe + 0x50) as *const u32) as usize)
    }
}

/// Return addresses into Glint found on a stack, innermost first.
pub fn glint_frames(rsp: usize) -> Vec<String> {
    use windows::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION};
    let (base, size) = image();
    let mut frames = Vec::new();
    unsafe {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        if VirtualQuery(Some(rsp as *const _), &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) == 0 {
            return frames;
        }
        let end = (mbi.BaseAddress as usize + mbi.RegionSize).min(rsp + 256 * 1024);
        let mut p = rsp & !7;
        while p + 8 <= end && frames.len() < 24 {
            let v = *(p as *const usize);
            if v > base && v < base + size {
                frames.push(format!("glint+0x{:X}", v - base));
            }
            p += 8;
        }
    }
    frames
}

/// "user32.dll+0x1234" for an address in a loaded module.
pub fn module_of(addr: usize) -> String {
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
    unsafe {
        let mut h = windows::Win32::Foundation::HMODULE::default();
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            windows::core::PCWSTR(addr as *const u16),
            &mut h,
        )
        .is_err()
        {
            return format!("0x{addr:X}");
        }
        let mut buf = [0u16; 260];
        let n = GetModuleFileNameW(Some(h), &mut buf) as usize;
        let path = String::from_utf16_lossy(&buf[..n]);
        let name = path.rsplit('\\').next().unwrap_or(&path).to_string();
        format!("{name}+0x{:X}", addr - h.0 as usize)
    }
}
