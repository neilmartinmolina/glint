// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Glint's app window: Windows (Task Manager especially) counts a program
//! as an app when it has a regular window, and Glint's own windows (dock,
//! widgets, menus) are all tool windows. This one is a regular "Glint"
//! window with Glint's icon, kept invisible (DWM-cloaked, so it's not in
//! Alt+Tab or on a taskbar). Ending Glint from Task Manager's Apps closes
//! it, which quits Glint properly (taskbar back, tray handed over).

use windows::core::{w, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Creates the app window; `main` is Glint's main window (closing this
/// one closes that).
pub fn create(main: HWND) {
    unsafe {
        let Ok(hinst) = windows::Win32::System::LibraryLoader::GetModuleHandleW(None) else { return };
        let icon = LoadIconW(Some(hinst.into()), PCWSTR(1 as _)).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: hinst.into(),
            hIcon: icon,
            hIconSm: icon,
            lpszClassName: w!("GlintApp"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_NOACTIVATE,
            w!("GlintApp"),
            &HSTRING::from("Glint"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            return;
        };
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, main.0 as isize);
        // Cloaked before it's shown: never drawn, never in Alt+Tab.
        let cloak = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, (&cloak as *const BOOL).cast(), 4);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            // "End task" in Task Manager: quit Glint the normal way.
            let main = HWND(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut _);
            if !main.is_invalid() {
                let _ = PostMessageW(Some(main), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
