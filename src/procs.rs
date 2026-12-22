// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Closing other widget apps when Glint starts (Glint has its own).

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};

use crate::{layout, util};

/// Running processes as (id, exe name lowercase).
fn processes() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                out.push((e.th32ProcessID, util::from_wide(&e.szExeFile).to_lowercase()));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Every running process as id -> (parent id, exe name lowercase).
pub fn tree() -> std::collections::HashMap<u32, (u32, String)> {
    let mut out = std::collections::HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                out.insert(e.th32ProcessID, (e.th32ParentProcessID, util::from_wide(&e.szExeFile).to_lowercase()));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// The process id of a running app, by exe name (any case).
pub fn running(name: &str) -> Option<u32> {
    let name = name.to_lowercase();
    processes().into_iter().find(|(_, n)| *n == name).map(|(pid, _)| pid)
}

/// Ends an app by exe name, if it's running.
pub fn end(name: &str) {
    if let Some(pid) = running(name) {
        terminate(pid);
    }
}

fn terminate(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 0);
            let _ = CloseHandle(h);
        }
    }
}

/// Waits up to `ms` for a process to end; true if it did.
fn wait_exit(pid: u32, ms: u32) -> bool {
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => {
                let r = WaitForSingleObject(h, ms);
                let _ = CloseHandle(h);
                r.0 == 0
            }
            Err(_) => true,
        }
    }
}

/// Closes the named apps (exe names, any case) in the background.
/// Rainmeter is asked to quit properly first, so it saves its layout.
pub fn close(names: &[String]) {
    let wanted: Vec<String> = names.iter().map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect();
    if wanted.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let me = std::process::id();
        for (pid, name) in processes() {
            if pid == me || !wanted.contains(&name) {
                continue;
            }
            if name == "rainmeter.exe" {
                if let Some(path) = layout::process_path(pid) {
                    util::run(std::path::Path::new(&path), Some("!Quit"));
                    if wait_exit(pid, 4000) {
                        util::log("closed Rainmeter");
                        continue;
                    }
                }
            }
            terminate(pid);
            util::log(&format!("closed {name}"));
        }
    });
}
