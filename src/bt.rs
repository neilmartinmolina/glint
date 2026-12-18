// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Paired Bluetooth devices for quick settings' Bluetooth page: names and
//! whether each is connected. Looked up on a background thread (WinRT,
//! async), then posted back.

use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;

use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Clone, Debug)]
pub struct Device {
    pub name: String,
    pub connected: bool,
}

static DEVICES: Mutex<Option<Vec<Device>>> = Mutex::new(None);
static TARGET: AtomicIsize = AtomicIsize::new(0);
static TARGET_MSG: AtomicU32 = AtomicU32::new(0);

/// The devices as last read; None until the first look finishes.
pub fn devices() -> Option<Vec<Device>> {
    DEVICES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Looks the paired devices up again; `hwnd` gets `msg` when done.
pub fn refresh(hwnd: HWND, msg: u32) {
    TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
    TARGET_MSG.store(msg, Ordering::Relaxed);
    std::thread::spawn(|| {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let list = read().unwrap_or_else(|e| {
            crate::util::log(&format!("bluetooth: couldn't list devices: {e}"));
            Vec::new()
        });
        *DEVICES.lock().unwrap_or_else(|e| e.into_inner()) = Some(list);
        let h = TARGET.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut _)), TARGET_MSG.load(Ordering::Relaxed), WPARAM(0), LPARAM(0));
            }
        }
    });
}

fn read() -> windows::core::Result<Vec<Device>> {
    let mut out: Vec<Device> = Vec::new();
    // Classic devices (headphones, speakers, keyboards)…
    let classic = DeviceInformation::FindAllAsyncAqsFilter(&BluetoothDevice::GetDeviceSelectorFromPairingState(true)?)?.get()?;
    for info in classic {
        let name = info.Name()?.to_string();
        let connected = BluetoothDevice::FromIdAsync(&info.Id()?)
            .and_then(|op| op.get())
            .and_then(|d| d.ConnectionStatus())
            .map(|s| s == BluetoothConnectionStatus::Connected)
            .unwrap_or(false);
        out.push(Device { name, connected });
    }
    // …and Bluetooth LE ones (mice, earbuds' LE side), without repeats.
    let le = DeviceInformation::FindAllAsyncAqsFilter(&BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)?)?.get()?;
    for info in le {
        let name = info.Name()?.to_string();
        if out.iter().any(|d| d.name == name) {
            continue;
        }
        let connected = BluetoothLEDevice::FromIdAsync(&info.Id()?)
            .and_then(|op| op.get())
            .and_then(|d| d.ConnectionStatus())
            .map(|s| s == BluetoothConnectionStatus::Connected)
            .unwrap_or(false);
        out.push(Device { name, connected });
    }
    out.retain(|d| !d.name.is_empty());
    // Connected first, then by name.
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(out)
}
