// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Which Glint runs: only one at a time, the newest wins, and if a new
//! version keeps crashing, the one before it (kept as Glint.prev.exe next
//! to Glint.exe) takes over until a newer version comes along or you ask
//! to try again.

use std::path::{Path, PathBuf};

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowTextW, GetWindowThreadProcessId};

use crate::util;

const GLINT_KEY: &str = r"Software\Glint";
pub const PREV: &str = "Glint.prev.exe";

/// a is newer than b.
pub fn newer(a: &str, b: &str) -> bool {
    crate::updater::newer(a, b)
}

/// An exe's version, from its version resource ("0.5.7").
pub fn file_version(path: &Path) -> Option<String> {
    unsafe {
        let name = HSTRING::from(path.as_os_str());
        let size = GetFileVersionInfoSizeW(&name, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&name, None, size, data.as_mut_ptr().cast()).ok()?;
        let mut info: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut info, &mut len).as_bool() || info.is_null() {
            return None;
        }
        let f = &*(info as *const VS_FIXEDFILEINFO);
        let (a, b, c) = (f.dwFileVersionMS >> 16, f.dwFileVersionMS & 0xFFFF, f.dwFileVersionLS >> 16);
        Some(format!("{a}.{b}.{c}"))
    }
}

/// The running Glint's window and version (its title is "Glint <version>";
/// Glints before 0.5.7 just say "Glint").
pub fn running() -> Option<(HWND, u32, String)> {
    unsafe {
        let h = FindWindowW(crate::MAIN_CLASS, None).ok()?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut buf = [0u16; 64];
        let n = GetWindowTextW(h, &mut buf) as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        let v = title.strip_prefix("Glint ").unwrap_or("0").trim().to_string();
        Some((h, pid, v))
    }
}

pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// Whether this is the fallback copy (Glint.prev.exe).
pub fn is_fallback() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case(PREV)))
        .unwrap_or(false)
}

/// The version that kept crashing, if one did.
pub fn bad() -> Option<String> {
    util::reg_get_string(GLINT_KEY, "BadVersion").filter(|v| !v.is_empty())
}

pub fn clear_bad() {
    util::reg_delete(GLINT_KEY, "BadVersion");
    util::reg_delete(GLINT_KEY, "Crashes");
}

/// The earlier version kept next to this one, if it really is earlier.
pub fn previous() -> Option<(PathBuf, String)> {
    let path = exe_dir()?.join(PREV);
    let v = file_version(&path)?;
    newer(&util::version(), &v).then_some((path, v))
}

/// After an update: keep the version it replaced as the fallback.
pub fn keep_old(old: &Path) {
    if !old.is_file() {
        return;
    }
    let keep = file_version(old).is_some_and(|v| newer(&util::version(), &v));
    if keep {
        if let Some(dir) = old.parent() {
            let prev = dir.join(PREV);
            let _ = std::fs::remove_file(&prev);
            if std::fs::rename(old, &prev).is_ok() {
                return;
            }
        }
    }
    let _ = std::fs::remove_file(old);
}

/// Starts the earlier version in this one's place.
pub fn fall_back(reason: &str) -> bool {
    let Some((prev, v)) = previous() else { return false };
    util::reg_set_string(GLINT_KEY, "BadVersion", &util::version());
    util::log(&format!("fallback: {reason}; starting Glint {v} instead of {}", util::version()));
    std::process::Command::new(prev).spawn().is_ok()
}

/// At start: if this version is the one that kept crashing, hand over to
/// the earlier one straight away (sign-in starts Glint.exe every time).
/// Returns true when this Glint should quit.
pub fn hand_over_if_bad() -> bool {
    let me = util::version();
    match bad() {
        // A newer version than the bad one: start fresh.
        Some(b) if newer(&me, &b) => {
            clear_bad();
            false
        }
        Some(b) if b == me && !is_fallback() => match previous() {
            Some((prev, v)) => {
                util::log(&format!("fallback: {me} crashed before; starting Glint {v} instead"));
                std::process::Command::new(prev).spawn().is_ok()
            }
            None => false,
        },
        _ => false,
    }
}

/// The guard saw this version crash: remember it, and say whether it's
/// crashed often enough to fall back (twice within ten minutes).
pub fn note_crash() -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let me = util::version();
    let old = util::reg_get_string(GLINT_KEY, "Crashes").unwrap_or_default();
    let mut times: Vec<u64> = match old.split_once(':') {
        Some((v, list)) if v == me => list.split(',').filter_map(|t| t.parse().ok()).filter(|t| now.saturating_sub(*t) < 600).collect(),
        _ => Vec::new(),
    };
    times.push(now);
    let list: Vec<String> = times.iter().map(|t| t.to_string()).collect();
    util::reg_set_string(GLINT_KEY, "Crashes", &format!("{me}:{}", list.join(",")));
    times.len() >= 2
}
