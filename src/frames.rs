// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Animation frames in step with the display. Windows' timers tick every
//! 15.6 ms, which doesn't line up with a 60 Hz (16.7 ms) screen, so a timer
//! animation skips or doubles a frame now and then. Here one thread waits for
//! each screen refresh (DwmFlush) and nudges the windows that are animating;
//! when nothing animates it sleeps and costs nothing.
//!
//! A window asks with `start(hwnd, id)` and stops with `stop(hwnd, id)`; on
//! each frame it gets the `message()` message and `due(hwnd)` says which of
//! its animations (by id, like timer ids) to step.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, RegisterWindowMessageW};

/// Windows that want frames, and whether one is already on its way to each.
struct Shared {
    windows: Mutex<HashMap<isize, bool>>,
    wake: Condvar,
}

fn shared() -> &'static Shared {
    static S: OnceLock<Shared> = OnceLock::new();
    S.get_or_init(|| Shared { windows: Mutex::new(HashMap::new()), wake: Condvar::new() })
}

static MSG: AtomicU32 = AtomicU32::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Each window's running animations (ids), on the UI thread.
    static ACTIVE: RefCell<HashMap<isize, Vec<usize>>> = RefCell::new(HashMap::new());
}

/// The message a window gets on each frame.
pub fn message() -> u32 {
    let m = MSG.load(Ordering::Relaxed);
    if m != 0 {
        return m;
    }
    let m = unsafe { RegisterWindowMessageW(w!("Glint.Frame")) };
    MSG.store(m, Ordering::Relaxed);
    m
}

fn ensure_thread() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let msg = message();
    std::thread::spawn(move || loop {
        // Asleep while nothing animates.
        {
            let s = shared();
            let mut wins = s.windows.lock().unwrap_or_else(|e| e.into_inner());
            while wins.is_empty() {
                wins = s.wake.wait(wins).unwrap_or_else(|e| e.into_inner());
            }
        }
        // Wait for the next screen refresh (or ~8 ms if the compositor can't say).
        if unsafe { DwmFlush() }.is_err() {
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        let s = shared();
        let mut wins = s.windows.lock().unwrap_or_else(|e| e.into_inner());
        for (hwnd, pending) in wins.iter_mut() {
            // One frame in flight per window: a busy window isn't flooded.
            if !*pending {
                *pending = true;
                unsafe {
                    let _ = PostMessageW(Some(HWND(*hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    });
}

/// Starts (or keeps) animation `id` on `hwnd`.
pub fn start(hwnd: HWND, id: usize) {
    let key = hwnd.0 as isize;
    ACTIVE.with(|a| {
        let mut a = a.borrow_mut();
        let ids = a.entry(key).or_default();
        if !ids.contains(&id) {
            ids.push(id);
        }
    });
    ensure_thread();
    let s = shared();
    let mut wins = s.windows.lock().unwrap_or_else(|e| e.into_inner());
    wins.entry(key).or_insert(false);
    s.wake.notify_one();
}

/// Stops animation `id` on `hwnd` (the window stops getting frames when it
/// has none left).
pub fn stop(hwnd: HWND, id: usize) {
    let key = hwnd.0 as isize;
    let empty = ACTIVE.with(|a| {
        let mut a = a.borrow_mut();
        if let Some(ids) = a.get_mut(&key) {
            ids.retain(|i| *i != id);
            if ids.is_empty() {
                a.remove(&key);
                return true;
            }
            return false;
        }
        true
    });
    if empty {
        let s = shared();
        let mut wins = s.windows.lock().unwrap_or_else(|e| e.into_inner());
        wins.remove(&key);
    }
}

/// Stops all of `hwnd`'s animations.
pub fn stop_all(hwnd: HWND) {
    let key = hwnd.0 as isize;
    ACTIVE.with(|a| a.borrow_mut().remove(&key));
    let s = shared();
    let mut wins = s.windows.lock().unwrap_or_else(|e| e.into_inner());
    wins.remove(&key);
}

/// On the frame message: the animations to step now (and the next frame
/// may be sent).
pub fn due(hwnd: HWND) -> Vec<usize> {
    let key = hwnd.0 as isize;
    {
        let s = shared();
        let mut wins = s.windows.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = wins.get_mut(&key) {
            *p = false;
        }
    }
    ACTIVE.with(|a| a.borrow().get(&key).cloned().unwrap_or_default())
}
