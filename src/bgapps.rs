// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Background apps: programs running with no window on screen.
//!
//! Each program is grouped with the helpers it started (Steam with its web
//! helpers), so the list shows programs, not hundreds of processes. Windows
//! itself, security software and Glint are never listed. Nothing is ended
//! unless asked: "End" closes a program now, and programs the user marked
//! "End when unused" are closed once they've had no window for a while.
//!
//! Ending asks first: the program's windows get WM_CLOSE (most tray apps
//! quit on it, saving what they need to), and only what's still running a
//! few seconds later is terminated. All of that happens on a worker thread.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};
use windows::core::BOOL;

use crate::{layout, util};

#[derive(Clone, Debug)]
pub struct App {
    /// The program's file name, lowercase: how "End when unused" names it.
    pub file: String,
    pub name: String,
    /// The program and the helpers it started.
    pids: Vec<u32>,
    /// Private memory of all of them, in bytes.
    pub memory: u64,
    /// Minutes since it last had a window (since Glint started, if never).
    pub unused_min: u64,
}

/// Programs Glint never lists or ends: Windows' own and security software.
const PROTECTED: &[&str] = &[
    "explorer.exe", "glint.exe", "msmpeng.exe", "nissrv.exe", "mpdefendercoreservice.exe", "securityhealthsystray.exe",
    "securityhealthservice.exe", "smartscreen.exe", "ctfmon.exe", "sihost.exe", "dwm.exe", "csrss.exe", "winlogon.exe",
    "fontdrvhost.exe", "conhost.exe", "openconsole.exe", "svchost.exe", "runtimebroker.exe", "dllhost.exe", "taskhostw.exe",
    "audiodg.exe", "msedgewebview2.exe", "searchhost.exe", "startmenuexperiencehost.exe", "shellexperiencehost.exe",
    "textinputhost.exe", "widgets.exe", "widgetservice.exe", "phoneexperiencehost.exe", "lockapp.exe", "useroobebroker.exe",
];

/// Processes that start others without owning them: the walk up from a
/// helper to its program stops below these.
const STARTERS: &[&str] = &["explorer.exe", "svchost.exe", "services.exe", "wininit.exe", "winlogon.exe", "userinit.exe", "sihost.exe", "glint.exe", "cmd.exe", "powershell.exe", "pwsh.exe", "windowsterminal.exe", "taskhostw.exe"];

/// When each program (lowercase path) last had a window on screen.
static SEEN: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// From the dock's window list: these programs have windows right now.
pub fn note_windows<'a>(exes: impl Iterator<Item = &'a str>) {
    STARTED.get_or_init(Instant::now);
    let now = Instant::now();
    if let Ok(mut s) = SEEN.lock() {
        let map = s.get_or_insert_with(HashMap::new);
        for e in exes {
            map.insert(e.to_string(), now);
        }
    }
}

fn last_seen(exe: &str) -> Instant {
    let start = *STARTED.get_or_init(Instant::now);
    SEEN.lock().ok().and_then(|s| s.as_ref().and_then(|m| m.get(exe).copied())).unwrap_or(start)
}

fn is_windows_part(path: &str) -> bool {
    let win = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_lowercase();
    path.starts_with(&format!("{win}\\"))
        || path.contains(r"\windowsapps\microsoftwindows.")
        || path.contains(r"\windowsapps\microsoft.windows")
        || path.contains(r"\windows defender\")
        || path.contains(r"\microsoft\edgewebview\")
        || path.contains(r"\windowsapps\microsoft.desktopappinstaller")
        || path.contains(r"\microsoft gameinput\")
}

/// Programs running in this session with no window showing, biggest first.
pub fn scan() -> Vec<App> {
    let me = unsafe { GetCurrentProcessId() };
    let mut session = 0u32;
    unsafe {
        let _ = ProcessIdToSessionId(me, &mut session);
    }
    let tree = crate::procs::tree();
    // Processes with a visible window.
    let mut shown: Vec<u32> = Vec::new();
    unsafe extern "system" fn visit(h: HWND, lp: LPARAM) -> BOOL {
        let out = &mut *(lp.0 as *mut Vec<u32>);
        if IsWindowVisible(h).as_bool() {
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            if r.right - r.left > 1 && r.bottom - r.top > 1 {
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                out.push(pid);
            }
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut shown as *mut Vec<u32> as isize));
    }
    // Paths, for this session's processes only.
    let mut path: HashMap<u32, String> = HashMap::new();
    for (&pid, (_, name)) in &tree {
        if pid <= 4 || pid == me || PROTECTED.contains(&name.as_str()) {
            continue;
        }
        let mut s = 0u32;
        if unsafe { ProcessIdToSessionId(pid, &mut s) }.is_err() || s != session {
            continue;
        }
        if let Some(p) = layout::process_path(pid) {
            path.insert(pid, p.to_lowercase());
        }
    }
    // Each process's program: walk up while the parent is a user process.
    let owner = |pid: u32| -> u32 {
        let mut cur = pid;
        for _ in 0..8 {
            let Some(&(parent, _)) = tree.get(&cur) else { break };
            let Some((_, pname)) = tree.get(&parent) else { break };
            if parent == cur || STARTERS.contains(&pname.as_str()) || !path.contains_key(&parent) {
                break;
            }
            cur = parent;
        }
        cur
    };
    let mut groups: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut any_window: HashMap<u32, bool> = HashMap::new();
    for &pid in path.keys() {
        let o = owner(pid);
        groups.entry(o).or_default().push(pid);
        if shown.contains(&pid) {
            any_window.insert(o, true);
        }
    }
    let mut by_exe: HashMap<String, App> = HashMap::new();
    for (o, pids) in groups {
        if any_window.get(&o).copied().unwrap_or(false) {
            continue;
        }
        let Some(exe) = path.get(&o).cloned() else { continue };
        if is_windows_part(&exe) {
            continue;
        }
        let memory: u64 = pids.iter().map(|&p| private_bytes(p)).sum();
        let file = exe.rsplit('\\').next().unwrap_or(&exe).to_string();
        let e = by_exe.entry(exe.clone()).or_insert_with(|| App {
            name: crate::dock::file_description(&exe).unwrap_or_else(|| file.trim_end_matches(".exe").to_string()),
            file: file.clone(),
            pids: Vec::new(),
            memory: 0,
            unused_min: last_seen(&exe).elapsed().as_secs() / 60,
        });
        e.pids.extend(pids);
        e.memory += memory;
    }
    let mut out: Vec<App> = by_exe.into_values().collect();
    out.sort_by(|a, b| b.memory.cmp(&a.memory));
    out
}

fn private_bytes(pid: u32) -> u64 {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return 0 };
        let mut c = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
        let ok = K32GetProcessMemoryInfo(h, &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb).as_bool();
        let _ = CloseHandle(h);
        if ok { c.PrivateUsage as u64 } else { 0 }
    }
}

static CACHE: Mutex<Option<Vec<App>>> = Mutex::new(None);

/// The list as last scanned (scanned now if never).
pub fn cached() -> Vec<App> {
    if let Some(v) = CACHE.lock().ok().and_then(|c| c.clone()) {
        return v;
    }
    refresh();
    CACHE.lock().ok().and_then(|c| c.clone()).unwrap_or_default()
}

pub fn refresh() {
    let l = scan();
    if let Ok(mut c) = CACHE.lock() {
        *c = Some(l);
    }
}

/// Ends a program and its helpers: asks its windows to close, then
/// terminates whatever is left after a few seconds. On a worker thread.
pub fn end(app: &App, why: &str) {
    let pids = app.pids.clone();
    let name = app.name.clone();
    let why = why.to_string();
    std::thread::spawn(move || {
        // Ask nicely: every window of these processes, hidden ones too
        // (that's where tray apps listen).
        unsafe extern "system" fn visit(h: HWND, lp: LPARAM) -> BOOL {
            let pids = &*(lp.0 as *const Vec<u32>);
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pids.contains(&pid) {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            BOOL(1)
        }
        unsafe {
            let _ = EnumWindows(Some(visit), LPARAM(&pids as *const Vec<u32> as isize));
        }
        let mut forced = 0;
        for &pid in &pids {
            unsafe {
                let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) else { continue };
                if WaitForSingleObject(h, 3000).0 != 0 {
                    let _ = TerminateProcess(h, 0);
                    forced += 1;
                }
                let _ = CloseHandle(h);
            }
        }
        util::log(&format!("background: ended {name} ({why}){}", if forced > 0 { format!(", {forced} process(es) forced") } else { String::new() }));
        refresh();
    });
}

/// Ends programs marked "End when unused" that have had no window for
/// `minutes`. Called every few minutes.
pub fn end_unused(marked: &[String], minutes: i32) {
    if marked.is_empty() {
        return;
    }
    for app in scan() {
        if marked.iter().any(|m| *m == app.file) && app.unused_min >= minutes.max(1) as u64 {
            end(&app, &format!("unused for {} min", app.unused_min));
        }
    }
}

/// Settings picked "leave", "auto" (end when unused) or "end" for a program.
pub fn choose(file: &str, choice: &str) {
    let cfg = crate::cfg();
    if choice == "end" {
        if let Some(app) = cached().into_iter().find(|a| a.file == file) {
            end(&app, "asked in Settings");
        }
        return;
    }
    let mut list: Vec<String> = cfg.bg_end_unused.iter().filter(|f| *f != file).cloned().collect();
    if choice == "auto" {
        list.push(file.to_string());
    }
    crate::save_setting("bg_end_unused", &list.join(" | "));
}

/// "1.2 GB", "340 MB".
pub fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{} MB", mb.round() as u64)
    }
}
