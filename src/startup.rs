// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Startup apps: Windows' own list, plus "start later".
//!
//! Reads the same places Task Manager's Startup tab does (the Run keys and
//! the Startup folders) and switches entries on and off the same way it
//! does (the StartupApproved keys), so both always agree and nothing is
//! deleted. Entries for every user live under HKEY_LOCAL_MACHINE and need
//! an administrator; Settings sends those to Windows' own startup page.
//!
//! "Later" is Glint's addition: Windows doesn't start the app, Glint does,
//! a little while after sign-in and one app at a time, so they don't all
//! fight Glint and each other while the desktop comes up.

use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
    REG_BINARY, RRF_RT_REG_BINARY,
};

use crate::util;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// HKCU Run: this user's, changeable.
    UserRun,
    /// HKLM Run (64- and 32-bit): every user's, needs an administrator.
    MachineRun,
    MachineRun32,
    /// This user's Startup folder.
    UserFolder,
    /// The Startup folder for everyone.
    CommonFolder,
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// "user-run:Name", "folder:Name.lnk", …: stable across reads.
    pub id: String,
    pub name: String,
    /// What it starts: a command line, or the shortcut in a Startup folder.
    command: String,
    pub exe: Option<String>,
    /// Windows starts it at sign-in.
    pub enabled: bool,
    /// Glint can switch it (this user's, not every user's).
    pub changeable: bool,
    place: Place,
    value: String,
}

impl Entry {
    /// "on", "later" or "off", given Glint's later list.
    pub fn state(&self, later: &[String]) -> &'static str {
        if later.iter().any(|l| l.eq_ignore_ascii_case(&self.id)) {
            "later"
        } else if self.enabled {
            "on"
        } else {
            "off"
        }
    }

}

/// Everything that can start at sign-in, sorted by name. Glint's own entry
/// is left out (Settings › General has its switch).
pub fn list() -> Vec<Entry> {
    let mut out = Vec::new();
    for (place, root, key, approved) in [
        (Place::UserRun, HKEY_CURRENT_USER, RUN, "Run"),
        (Place::MachineRun, HKEY_LOCAL_MACHINE, RUN, "Run"),
        (Place::MachineRun32, HKEY_LOCAL_MACHINE, RUN32, "Run32"),
    ] {
        for (value, command) in run_values(root, key) {
            if command.trim().is_empty() {
                continue;
            }
            let exe = command_exe(&command);
            if exe.as_deref().is_some_and(|e| e.ends_with("\\glint.exe")) {
                continue;
            }
            let enabled = approved_state(root, approved, &value);
            // Updaters and launchers name themselves "Update": the entry's own
            // name says which app it is (Discord starts through Update.exe).
            let generic = exe.as_deref().and_then(|e| Path::new(e).file_stem()).is_some_and(|st| {
                let st = st.to_string_lossy();
                ["update", "updater", "launcher", "helper", "run", "start"].contains(&st.as_ref())
            });
            let name = if generic { None } else { exe.as_deref().and_then(crate::dock::file_description) }.unwrap_or_else(|| value.clone());
            out.push(Entry { id: format!("{}:{value}", tag(place)), name, command, exe, enabled, changeable: place == Place::UserRun, place, value });
        }
    }
    for (place, dir, root) in [(Place::UserFolder, user_folder(), HKEY_CURRENT_USER), (Place::CommonFolder, common_folder(), HKEY_LOCAL_MACHINE)] {
        let Some(dir) = dir else { continue };
        let Ok(files) = std::fs::read_dir(&dir) else { continue };
        for f in files.flatten() {
            let path = f.path();
            let file = f.file_name().to_string_lossy().into_owned();
            if file.eq_ignore_ascii_case("desktop.ini") || path.is_dir() {
                continue;
            }
            let enabled = approved_state(root, "StartupFolder", &file);
            let name = Path::new(&file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(file.clone());
            let exe = (path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))).then(|| path.to_string_lossy().to_lowercase());
            out.push(Entry {
                id: format!("{}:{file}", tag(place)),
                name,
                command: path.to_string_lossy().into_owned(),
                exe,
                enabled,
                changeable: place == Place::UserFolder,
                place,
                value: file,
            });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn tag(p: Place) -> &'static str {
    match p {
        Place::UserRun => "user-run",
        Place::MachineRun => "machine-run",
        Place::MachineRun32 => "machine-run32",
        Place::UserFolder => "folder",
        Place::CommonFolder => "common-folder",
    }
}

fn user_folder() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\Startup"))
}

fn common_folder() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\Startup"))
}

/// The program at the start of a command line, lowercase, env expanded.
pub fn command_exe(command: &str) -> Option<String> {
    let c = command.trim();
    let first = if let Some(rest) = c.strip_prefix('"') {
        rest.split('"').next()?.to_string()
    } else {
        let lower = c.to_lowercase();
        match lower.find(".exe") {
            Some(i) => c[..i + 4].to_string(),
            None => c.split_whitespace().next()?.to_string(),
        }
    };
    Some(util::expand(&first).to_lowercase())
}

/// The arguments after the program.
fn command_args(command: &str) -> String {
    let c = command.trim();
    if let Some(rest) = c.strip_prefix('"') {
        return rest.split_once('"').map(|(_, a)| a.trim().to_string()).unwrap_or_default();
    }
    let lower = c.to_lowercase();
    match lower.find(".exe") {
        Some(i) => c[i + 4..].trim().to_string(),
        None => c.split_once(char::is_whitespace).map(|(_, a)| a.trim().to_string()).unwrap_or_default(),
    }
}

fn run_values(root: HKEY, key: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(root, &HSTRING::from(key), None, KEY_READ, &mut h) != ERROR_SUCCESS {
            return out;
        }
        for i in 0.. {
            let mut name = vec![0u16; 512];
            let mut name_len = name.len() as u32;
            let mut data = vec![0u8; 4096];
            let mut data_len = data.len() as u32;
            let mut kind = 0u32;
            let r = RegEnumValueW(h, i, Some(PWSTR(name.as_mut_ptr())), &mut name_len, None, Some(&mut kind), Some(data.as_mut_ptr()), Some(&mut data_len));
            if r != ERROR_SUCCESS {
                break;
            }
            // REG_SZ (1) and REG_EXPAND_SZ (2) only.
            if kind != 1 && kind != 2 {
                continue;
            }
            let wide: Vec<u16> = data[..data_len as usize].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            out.push((String::from_utf16_lossy(&name[..name_len as usize]), util::from_wide(&wide)));
        }
        let _ = RegCloseKey(h);
    }
    out
}

/// Enabled unless StartupApproved says otherwise: its first byte is odd
/// when the entry was switched off (Task Manager writes 03 + the time).
fn approved_state(root: HKEY, sub: &str, value: &str) -> bool {
    let mut data = [0u8; 16];
    let mut size = data.len() as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(format!(r"{APPROVED}\{sub}")),
            &HSTRING::from(value),
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    r != ERROR_SUCCESS || size == 0 || data[0] & 1 == 0
}

/// Switches a user entry on or off the way Task Manager does.
fn set_approved(e: &Entry, on: bool) -> bool {
    let sub = match e.place {
        Place::UserRun => "Run",
        Place::UserFolder => "StartupFolder",
        _ => return false,
    };
    let mut data = [0u8; 12];
    if on {
        data[0] = 2;
    } else {
        data[0] = 3;
        let now: FILETIME = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
        data[4..8].copy_from_slice(&now.dwLowDateTime.to_le_bytes());
        data[8..12].copy_from_slice(&now.dwHighDateTime.to_le_bytes());
    }
    let r = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(format!(r"{APPROVED}\{sub}")),
            &HSTRING::from(e.value.as_str()),
            REG_BINARY.0,
            Some(data.as_ptr().cast()),
            data.len() as u32,
        )
    };
    r == ERROR_SUCCESS
}

/// Settings picked "on", "later" or "off" for an entry.
pub fn choose(id: &str, state: &str) {
    let Some(e) = list().into_iter().find(|e| e.id == id) else { return };
    if !e.changeable {
        util::shell_open("ms-settings:startupapps");
        return;
    }
    let ok = set_approved(&e, state == "on");
    util::log(&format!("startup: {} -> {state}{}", e.name, if ok { "" } else { " (couldn't change)" }));
    let cfg = crate::cfg();
    let mut later: Vec<String> = cfg.startup_later.iter().filter(|l| !l.eq_ignore_ascii_case(id)).cloned().collect();
    if state == "later" {
        later.push(id.to_string());
    }
    refresh();
    if later != cfg.startup_later {
        crate::save_setting("startup_later", &later.join(" | "));
    }
    crate::panels::repaint();
}

static CACHE: std::sync::Mutex<Option<Vec<Entry>>> = std::sync::Mutex::new(None);

/// The list as last read (read now if never read): for Settings, which
/// draws often.
pub fn cached() -> Vec<Entry> {
    if let Some(v) = CACHE.lock().ok().and_then(|c| c.clone()) {
        return v;
    }
    refresh();
    CACHE.lock().ok().and_then(|c| c.clone()).unwrap_or_default()
}

/// Reads the list again (Settings opened the Startup section, or a change).
pub fn refresh() {
    let l = list();
    if let Ok(mut c) = CACHE.lock() {
        *c = Some(l);
    }
}

/// After sign-in: starts the "later" apps one by one, `delay` seconds after
/// Glint started and a few seconds apart. Off the UI thread.
pub fn start_later(ids: Vec<String>, delay: u32) {
    std::thread::spawn(move || {
        // One line for the log: what both lists see.
        let all = list();
        let on = all.iter().filter(|e| e.enabled).count();
        let names: Vec<String> = all.iter().map(|e| format!("{}{}", e.name, if e.changeable { "" } else { "*" })).collect();
        util::log(&format!("startup: {} entries, {on} on ({}; * = for everyone)", all.len(), names.join(", ")));
        let bg = crate::bgapps::scan();
        let bg_names: Vec<String> = bg.iter().take(12).map(|a| format!("{} {}", a.name, crate::bgapps::size_text(a.memory))).collect();
        util::log(&format!("background: {} programs with no window ({})", bg.len(), bg_names.join(", ")));
        if ids.is_empty() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(delay as u64));
        for id in ids {
            let Some(e) = all.iter().find(|e| e.id.eq_ignore_ascii_case(&id)) else { continue };
            // Skip apps already running (started some other way).
            if let Some(file) = e.exe.as_deref().and_then(|x| x.rsplit('\\').next()) {
                if crate::procs::running(file).is_some() {
                    continue;
                }
            }
            let ok = match e.place {
                Place::UserFolder | Place::CommonFolder => util::shell_open(&e.command),
                _ => match e.exe.as_deref() {
                    Some(exe) => {
                        let args = command_args(&e.command);
                        util::run(Path::new(exe), (!args.is_empty()).then_some(args.as_str()))
                    }
                    None => false,
                },
            };
            util::log(&format!("startup: started {} later{}", e.name, if ok { "" } else { " (failed)" }));
            std::thread::sleep(std::time::Duration::from_secs(4));
        }
    });
}
