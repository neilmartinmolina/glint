// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Glint as a proper Windows app: one app identity (AppUserModelID) for its
//! windows, notifications and Start menu shortcut, its name and icon for
//! Windows to show, "glint" in Win+R, and its Installed apps entry kept up
//! to date when it updates itself.

use std::path::PathBuf;

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

use crate::util;

/// Glint's app identity.
pub const AUMID: &str = "neilmartinmolina.Glint";
const AUMID_KEY: &str = r"Software\Classes\AppUserModelId\neilmartinmolina.Glint";
pub const APP_PATHS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths\Glint.exe";
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Glint";

static ICON: &[u8] = include_bytes!("../assets/glint.ico");

/// Glint's icon as a file (Windows shows it for Glint's notifications).
fn icon_file() -> PathBuf {
    let path = util::data_dir().join("glint.ico");
    if std::fs::metadata(&path).map(|m| m.len() as usize != ICON.len()).unwrap_or(true) {
        let _ = std::fs::write(&path, ICON);
    }
    path
}

/// Whether this copy is the one Glint Setup installed.
pub fn installed() -> bool {
    let Ok(me) = std::env::current_exe() else { return false };
    let dir = crate::setup::install_dir();
    me.parent().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy()))
}

/// Takes on Glint's identity; called once at start.
pub fn adopt() {
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(AUMID));
    }
    util::reg_set_string(AUMID_KEY, "DisplayName", "Glint");
    util::reg_set_string(AUMID_KEY, "IconUri", &icon_file().to_string_lossy());
    util::reg_set_string(AUMID_KEY, "IconBackgroundColor", "FF18171A");
    if installed() {
        // An update replaced the exe: Installed apps shows the new version.
        if util::reg_get_string(UNINSTALL_KEY, "DisplayVersion").as_deref() != Some(util::version().as_str()) {
            util::reg_set_string(UNINSTALL_KEY, "DisplayVersion", &util::version());
            util::log(&format!("installed copy now {}", util::version()));
        }
        if let Ok(me) = std::env::current_exe() {
            register_app_path(&me.to_string_lossy());
        }
    }
}

/// "glint" in Win+R (and Start's search) opens this exe.
pub fn register_app_path(exe: &str) {
    util::reg_set_string(APP_PATHS_KEY, "", exe);
    if let Some(dir) = std::path::Path::new(exe).parent() {
        util::reg_set_string(APP_PATHS_KEY, "Path", &dir.to_string_lossy());
    }
}

/// Removes what `adopt` and Setup registered (uninstalling).
pub fn forget() {
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    unsafe {
        for key in [AUMID_KEY, APP_PATHS_KEY] {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key));
        }
    }
}

/// Stamps a shortcut with Glint's identity, so Start, the taskbar and
/// notifications all know it's the same app.
pub fn stamp_shortcut(store: &IPropertyStore) {
    let mut id: Vec<u16> = AUMID.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut pv = PROPVARIANT::default();
        (*pv.Anonymous.Anonymous).vt = VT_LPWSTR;
        (*pv.Anonymous.Anonymous).Anonymous.pwszVal = PWSTR(id.as_mut_ptr());
        let _ = store.SetValue(&PKEY_AppUserModel_ID, &pv);
        let _ = store.Commit();
        // `id` is ours, not the variant's: forget the pointer before both go.
        (*pv.Anonymous.Anonymous).vt = windows::Win32::System::Variant::VT_EMPTY;
        std::mem::forget(pv);
    }
}
