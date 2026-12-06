// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Updates from Glint's GitHub releases.
//!
//! Glint looks once in the morning and once in the evening (as soon as it
//! runs in each half of the day). When a newer release is out it says so;
//! one click downloads the exe, checks its SHA-256 against the release's
//! .sha256 file, and drops it next to Glint.exe as Glint.new.exe, where
//! Glint's self-update swaps it in and restarts.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::{net, status, text, util};

const LATEST: &str = "https://api.github.com/repos/neilmartinmolina/glint/releases/latest";
const GLINT_KEY: &str = r"Software\Glint";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub exe_url: String,
    pub sha_url: Option<String>,
    /// The SHA-256 GitHub lists for the file.
    pub digest: Option<String>,
}

#[derive(Clone, Debug)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading(String),
    /// Downloaded and checked, waiting: restart now, or at next launch.
    Ready(String),
    Failed(String),
}

/// A downloaded update waiting for the next launch (or "Restart now").
pub const STAGED: &str = "Glint.update.exe";

fn exe_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

/// Downloads the available update in the background and keeps it ready
/// (it doesn't install). `msg` goes to `hwnd` with WPARAM 1 when it's ready.
pub fn download(hwnd: HWND, msg: u32) {
    let State::Available(release) = state() else { return };
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    set(State::Downloading(release.version.clone()));
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let outcome = stage(&release, STAGED);
        match &outcome {
            Ok(()) => {
                util::log(&format!("update: {} downloaded and checked; waiting for the go-ahead", release.version));
                set(State::Ready(release.version.clone()));
            }
            Err(e) => {
                util::log(&format!("update: {e}"));
                // Still available: the tray and Settings can try again.
                set(State::Available(release.clone()));
            }
        }
        BUSY.store(false, Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(outcome.is_ok() as usize), LPARAM(0));
        }
    });
}

/// "Restart now": the waiting update goes in (Glint swaps itself within a
/// couple of seconds).
pub fn apply_now() -> bool {
    let Some(dir) = exe_dir() else { return false };
    let ok = std::fs::rename(dir.join(STAGED), dir.join("Glint.new.exe")).is_ok();
    util::log(if ok { "update: restarting into the new version" } else { "update: the downloaded update is gone" });
    ok
}

/// At launch: a waiting update for a newer version goes in place now
/// (returns true: Glint should swap itself before showing anything).
/// Anything else waiting there is old and goes.
pub fn take_staged() -> bool {
    let Some(dir) = exe_dir() else { return false };
    let staged = dir.join(STAGED);
    if !staged.is_file() {
        return false;
    }
    let v = crate::versions::file_version(&staged).unwrap_or_default();
    let wanted = newer(&v, &util::version()) && crate::versions::bad().as_deref() != Some(v.as_str());
    if wanted && std::fs::rename(&staged, dir.join("Glint.new.exe")).is_ok() {
        util::log(&format!("update: installing Glint {v} at launch"));
        return true;
    }
    let _ = std::fs::remove_file(&staged);
    false
}

static STATE: Mutex<State> = Mutex::new(State::Idle);
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn state() -> State {
    STATE.lock().map(|s| s.clone()).unwrap_or(State::Idle)
}

fn set(s: State) {
    if let Ok(mut slot) = STATE.lock() {
        *slot = s;
    }
}

pub fn last_checked() -> Option<String> {
    util::reg_get_string(GLINT_KEY, "UpdateLastChecked")
}

/// "2026-12-06 AM": one check per half day.
fn slot() -> String {
    let (y, m, d) = status::today();
    let hour = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wHour;
    format!("{y:04}-{m:02}-{d:02} {}", if hour < 12 { "AM" } else { "PM" })
}

/// Checks if this half of the day hasn't been checked yet. `msg` goes to
/// `hwnd` when a check finishes.
pub fn maybe_check(hwnd: HWND, msg: u32) {
    // Once per morning and evening, and right after Glint itself changed.
    let stamp = format!("{} {}", slot(), util::version());
    if util::reg_get_string(GLINT_KEY, "UpdateSlot").as_deref() != Some(stamp.as_str()) {
        check(hwnd, msg);
    }
}

/// Checks now, in the background.
pub fn check(hwnd: HWND, msg: u32) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    // A version already downloaded and waiting stays waiting.
    let waiting = match state() {
        State::Ready(v) => Some(v),
        _ => None,
    };
    set(State::Checking);
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let result = latest();
        util::reg_set_string(GLINT_KEY, "UpdateSlot", &format!("{} {}", slot(), util::version()));
        util::reg_set_string(GLINT_KEY, "UpdateLastChecked", &format!("{}, {}", status::long_date(), status::clock_time()));
        match result {
            // The version that kept crashing here isn't offered again.
            Some(r) if crate::versions::bad().as_deref() == Some(r.version.as_str()) => {
                util::log(&format!("update: {} is the version that crashed here; staying on {}", r.version, util::version()));
                set(State::UpToDate);
            }
            Some(r) if waiting.as_deref() == Some(r.version.as_str()) => set(State::Ready(r.version)),
            Some(r) if newer(&r.version, &util::version()) => {
                util::log(&format!("update: {} is available", r.version));
                set(State::Available(r));
            }
            Some(r) => {
                util::log(&format!("update: up to date (latest release {})", r.version));
                set(State::UpToDate);
            }
            None => {
                util::log("update: couldn't read the latest release from GitHub");
                set(State::Failed("Couldn't reach GitHub, or there's no release yet".into()));
            }
        }
        BUSY.store(false, Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    });
}

/// The latest release and its exe: Glint-Setup.exe (the same program as
/// Glint.exe), else whatever exe it has.
fn latest() -> Option<Release> {
    let json = net::get_text(LATEST)?;
    let tag = text::json_string(&json, "tag_name")?;
    let version = tag.trim_start_matches('v').to_string();
    // Each asset's "digest" comes before its "browser_download_url".
    let parts: Vec<&str> = json.split("\"browser_download_url\":").collect();
    let assets: Vec<(String, Option<String>)> = (1..parts.len())
        .filter_map(|i| {
            let url = text::json_string(&format!("\"u\":{}", parts[i]), "u")?;
            let before = parts[i - 1];
            // "digest": "sha256:…" (with or without a space).
            let digest = before.rfind("\"digest\"").and_then(|at| {
                let rest = &before[at..];
                let hex = &rest[rest.find("sha256:").filter(|i| *i < 24)? + 7..];
                Some(hex.chars().take_while(|c| c.is_ascii_hexdigit()).collect::<String>().to_lowercase())
            });
            Some((url, digest.filter(|d| d.len() == 64)))
        })
        .collect();
    let (exe_url, digest) = assets
        .iter()
        .find(|(u, _)| u.ends_with("/Glint-Setup.exe"))
        .or_else(|| assets.iter().find(|(u, _)| u.ends_with("-x64.exe")))
        .or_else(|| assets.iter().find(|(u, _)| u.ends_with(".exe")))?
        .clone();
    let sha_url = assets.iter().map(|(u, _)| u).find(|u| *u == &format!("{exe_url}.sha256")).cloned();
    Some(Release { version, exe_url, sha_url, digest })
}

/// Whether version `a` is newer than `b` ("0.5.6" vs "0.5.5", "0.4.5.6"…).
pub fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u32> { v.split(['.', '+', '-']).map(|p| p.parse().unwrap_or(0)).collect() };
    let (pa, pb) = (parts(a), parts(b));
    for i in 0..pa.len().max(pb.len()) {
        let (x, y) = (pa.get(i).copied().unwrap_or(0), pb.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// Updates now (the tray, Settings, a notification): a waiting update goes
/// straight in; otherwise it downloads and goes in. Glint restarts a few
/// seconds later; `msg` goes to `hwnd` (WPARAM 1 on success).
pub fn install(hwnd: HWND, msg: u32) {
    if let State::Ready(_) = state() {
        let ok = apply_now();
        unsafe {
            let _ = PostMessageW(Some(hwnd), msg, WPARAM(ok as usize), LPARAM(0));
        }
        return;
    }
    let State::Available(release) = state() else { return };
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    set(State::Downloading(release.version.clone()));
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let outcome = stage(&release, "Glint.new.exe");
        if let Err(e) = &outcome {
            util::log(&format!("update: {e}"));
            set(State::Failed(e.clone()));
        }
        BUSY.store(false, Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(outcome.is_ok() as usize), LPARAM(0));
        }
    });
}

fn stage(r: &Release, name: &str) -> Result<(), String> {
    let exe = net::get(&r.exe_url, 64 << 20).ok_or("Couldn't download the update")?;
    if exe.len() < 100_000 || &exe[..2] != b"MZ" {
        return Err("The download wasn't a program".into());
    }
    // Checked against GitHub's own SHA-256 for the file, or a .sha256 file.
    let expected = match (&r.digest, &r.sha_url) {
        (Some(d), _) => Some(d.clone()),
        (None, Some(url)) => {
            let t = net::get_text(url).ok_or("Couldn't download the checksum")?;
            Some(t.split_whitespace().next().unwrap_or("").to_lowercase())
        }
        (None, None) => None,
    };
    if let Some(expected) = expected {
        let actual = net::sha256_hex(&exe).ok_or("Couldn't check the download")?;
        if expected != actual {
            return Err("The download didn't match its checksum".into());
        }
    }
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).ok_or("No folder")?;
    let part = dir.join(format!("{name}.part"));
    std::fs::write(&part, &exe).map_err(|e| format!("Couldn't save the update: {e}"))?;
    // The self-update waits until the file is a couple of seconds old.
    let _ = std::fs::remove_file(dir.join(name));
    std::fs::rename(&part, dir.join(name)).map_err(|e| format!("Couldn't save the update: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::newer;

    #[test]
    fn versions() {
        assert!(newer("0.5.6", "0.5.5"));
        assert!(newer("0.6.0", "0.5.10"));
        assert!(newer("0.5.5", "0.4.5.6"));
        assert!(!newer("0.5.5", "0.5.5"));
        assert!(!newer("0.4.5.6", "0.5.0"));
        assert!(newer("0.4.5.6", "0.4.5"));
    }
}
