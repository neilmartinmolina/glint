// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Wi-Fi and Bluetooth radios on and off, and airplane mode, for quick
//! settings. Windows.Devices.Radios calls are async and can take a second,
//! so each runs on a short-lived thread and posts the result back.

use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;

use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::util;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radios {
    /// None: no such radio.
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    /// Every radio is off.
    pub airplane: bool,
    /// Read at least once.
    pub known: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Which {
    WiFi,
    Bluetooth,
}

static STATE: Mutex<Radios> = Mutex::new(Radios { wifi: None, bluetooth: None, airplane: false, known: false });
/// Radios that were on when Glint turned airplane mode on, to turn back on.
static BEFORE_AIRPLANE: Mutex<Vec<i32>> = Mutex::new(Vec::new());
static TARGET: AtomicIsize = AtomicIsize::new(0);
static TARGET_MSG: AtomicU32 = AtomicU32::new(0);

/// Where to say the radios changed (a window and its message).
pub fn notify_to(hwnd: HWND, msg: u32) {
    TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
    TARGET_MSG.store(msg, Ordering::Relaxed);
}

pub fn state() -> Radios {
    *STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn post() {
    let h = TARGET.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), TARGET_MSG.load(Ordering::Relaxed), WPARAM(0), LPARAM(0));
        }
    }
}

fn radios() -> windows::core::Result<Vec<Radio>> {
    // Desktop apps are normally allowed; asking first makes sure.
    let _ = Radio::RequestAccessAsync()?.get();
    let list = Radio::GetRadiosAsync()?.get()?;
    Ok(list.into_iter().collect())
}

fn read() -> windows::core::Result<Radios> {
    let mut r = Radios { known: true, ..Default::default() };
    let mut any = false;
    let mut all_off = true;
    for radio in radios()? {
        let on = radio.State()? == RadioState::On;
        match radio.Kind()? {
            RadioKind::WiFi => r.wifi = Some(r.wifi.unwrap_or(false) || on),
            RadioKind::Bluetooth => r.bluetooth = Some(r.bluetooth.unwrap_or(false) || on),
            _ => {}
        }
        any = true;
        all_off &= !on;
    }
    r.airplane = any && all_off;
    Ok(r)
}

/// Runs `job` on its own thread (with COM), then re-reads and posts.
fn background(job: impl FnOnce() -> windows::core::Result<()> + Send + 'static) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        if let Err(e) = job() {
            util::log(&format!("radios: {e}"));
        }
        match read() {
            Ok(r) => *STATE.lock().unwrap_or_else(|e| e.into_inner()) = r,
            Err(e) => util::log(&format!("radios: couldn't read them: {e}")),
        }
        post();
    });
}

/// Reads the radios again.
pub fn refresh() {
    background(|| Ok(()));
}

pub fn set(which: Which, on: bool) {
    let kind = match which {
        Which::WiFi => RadioKind::WiFi,
        Which::Bluetooth => RadioKind::Bluetooth,
    };
    background(move || {
        let state = if on { RadioState::On } else { RadioState::Off };
        for radio in radios()? {
            if radio.Kind()? == kind {
                radio.SetStateAsync(state)?.get()?;
            }
        }
        Ok(())
    });
}

/// Windows has no public airplane-mode switch: turn every radio off (and
/// remember which were on), or turn those back on.
pub fn set_airplane(on: bool) {
    background(move || {
        let list = radios()?;
        if on {
            let mut was_on = Vec::new();
            for radio in &list {
                if radio.State()? == RadioState::On {
                    was_on.push(radio.Kind()?.0);
                    radio.SetStateAsync(RadioState::Off)?.get()?;
                }
            }
            *BEFORE_AIRPLANE.lock().unwrap_or_else(|e| e.into_inner()) = was_on;
        } else {
            let before = std::mem::take(&mut *BEFORE_AIRPLANE.lock().unwrap_or_else(|e| e.into_inner()));
            for radio in &list {
                let kind = radio.Kind()?;
                // Nothing remembered (airplane mode came from Windows): Wi-Fi
                // and Bluetooth back on, as Windows does.
                let back = if before.is_empty() { kind == RadioKind::WiFi || kind == RadioKind::Bluetooth } else { before.contains(&kind.0) };
                if back {
                    radio.SetStateAsync(RadioState::On)?.get()?;
                }
            }
        }
        Ok(())
    });
}
