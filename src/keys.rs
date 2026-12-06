// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! The Windows key opens Glint's start menu instead of Windows' own.
//!
//! A tap of the Windows key alone is caught; Win+E, Win+L, Win+D and every
//! other combination pass through untouched. To keep Windows' Start menu
//! from opening on the release, an unused key is tapped just before it, the
//! same way Windows itself cancels Start when you press Win+another key.
//!
//! The search shortcut (Ctrl+Space) is caught here too and swallowed, so it
//! reaches Glint even when another app or the input-language switcher
//! would take it first.
//!
//! The hook runs on its own thread: Windows waits for a keyboard hook
//! before delivering every key, so it must never sit behind Glint's other
//! work.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_LWIN, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_QUIT, WM_SYSKEYDOWN,
};

use crate::util;

static ENABLED: AtomicBool = AtomicBool::new(false);
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static COMBO: AtomicBool = AtomicBool::new(false);
static TARGET: AtomicIsize = AtomicIsize::new(0);
static MSG: AtomicIsize = AtomicIsize::new(0);
static HOOK: AtomicIsize = AtomicIsize::new(0);
static THREAD: AtomicU32 = AtomicU32::new(0);
/// The search shortcut: modifiers (config bits) and key; 0 = none.
static SEARCH_MODS: AtomicU32 = AtomicU32::new(0);
static SEARCH_VK: AtomicU32 = AtomicU32::new(0);
static SEARCH_MSG: AtomicIsize = AtomicIsize::new(0);
/// Settings is recording a new shortcut: let every key through.
static PAUSED: AtomicBool = AtomicBool::new(false);

/// An unassigned key code, harmless to tap.
const DUMMY: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

/// Installs the hook on its own thread. A lone Windows-key tap posts
/// `win_msg` to `target`; the search shortcut posts `search_msg`. Returns
/// whether the hook is in place.
pub fn install(target: HWND, win_msg: u32, search_msg: u32) -> bool {
    TARGET.store(target.0 as isize, Ordering::SeqCst);
    MSG.store(win_msg as isize, Ordering::SeqCst);
    SEARCH_MSG.store(search_msg as isize, Ordering::SeqCst);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        let hinst = GetModuleHandleW(None).ok().map(Into::into);
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), hinst, 0) {
            Ok(h) => {
                HOOK.store(h.0 as isize, Ordering::SeqCst);
                let _ = tx.send(true);
            }
            Err(e) => {
                util::log(&format!("couldn't watch the keyboard: {e}"));
                let _ = tx.send(false);
                return;
            }
        }
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        let h = HOOK.swap(0, Ordering::SeqCst);
        if h != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(h as *mut _));
        }
    });
    rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or(false)
}

/// Which shortcut opens search (config modifier bits and key), if any.
pub fn set_search_hotkey(hotkey: Option<(u32, u32)>) {
    let (mods, vk) = hotkey.unwrap_or((0, 0));
    SEARCH_MODS.store(mods, Ordering::SeqCst);
    SEARCH_VK.store(vk, Ordering::SeqCst);
}

pub fn set_paused(paused: bool) {
    PAUSED.store(paused, Ordering::SeqCst);
}

/// Modifiers held right now, as config bits (Alt 1, Ctrl 2, Shift 4, Win 8).
unsafe fn held_mods() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
    let down = |vk: u16| GetAsyncKeyState(vk as i32) < 0;
    let mut m = 0;
    if down(VK_MENU.0) {
        m |= 1;
    }
    if down(VK_CONTROL.0) {
        m |= 2;
    }
    if down(VK_SHIFT.0) {
        m |= 4;
    }
    if down(VK_LWIN.0) || down(VK_RWIN.0) {
        m |= 8;
    }
    m
}

pub fn uninstall() {
    let t = THREAD.swap(0, Ordering::SeqCst);
    if t != 0 {
        unsafe {
            let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Whether a Windows-key tap goes to Glint (true) or Windows (false).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
    WIN_DOWN.store(false, Ordering::SeqCst);
}

unsafe extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // The search shortcut: take it before anyone else does.
    if code >= 0 && !PAUSED.load(Ordering::Relaxed) {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        let vk = SEARCH_VK.load(Ordering::Relaxed);
        let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if vk != 0 && down && k.vkCode == vk && k.flags.0 & LLKHF_INJECTED.0 == 0 && held_mods() == SEARCH_MODS.load(Ordering::Relaxed) {
            COMBO.store(true, Ordering::Relaxed);
            let target = HWND(TARGET.load(Ordering::Relaxed) as *mut _);
            let _ = PostMessageW(Some(target), SEARCH_MSG.load(Ordering::Relaxed) as u32, WPARAM(0), LPARAM(0));
            return LRESULT(1);
        }
    }
    if code >= 0 && ENABLED.load(Ordering::Relaxed) && !PAUSED.load(Ordering::Relaxed) {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        // Keys Glint (or anyone) injects don't count as the user's.
        if k.flags.0 & LLKHF_INJECTED.0 == 0 {
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let is_win = k.vkCode == VK_LWIN.0 as u32 || k.vkCode == VK_RWIN.0 as u32;
            if is_win {
                if down {
                    if !WIN_DOWN.swap(true, Ordering::Relaxed) {
                        COMBO.store(false, Ordering::Relaxed);
                    }
                } else if WIN_DOWN.swap(false, Ordering::Relaxed) && !COMBO.load(Ordering::Relaxed) {
                    tap(DUMMY);
                    let target = HWND(TARGET.load(Ordering::Relaxed) as *mut _);
                    let _ = PostMessageW(Some(target), MSG.load(Ordering::Relaxed) as u32, WPARAM(0), LPARAM(0));
                }
            } else if down && WIN_DOWN.load(Ordering::Relaxed) {
                COMBO.store(true, Ordering::Relaxed);
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe fn tap(vk: VIRTUAL_KEY) {
    let key = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() }, ..Default::default() },
        },
    };
    SendInput(&[key(false), key(true)], std::mem::size_of::<INPUT>() as i32);
}
