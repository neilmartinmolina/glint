// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Wi-Fi through Windows' WLAN service: the current network, nearby
//! networks, connecting to a saved one, and disconnecting.

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WiFi::*;

/// A nearby network.
#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub ssid: String,
    /// 0–100.
    pub signal: u32,
    pub secured: bool,
    pub connected: bool,
    /// The saved profile to connect with, if this PC has been on it before.
    pub profile: Option<String>,
}

struct Wlan {
    handle: HANDLE,
    iface: GUID,
}

impl Drop for Wlan {
    fn drop(&mut self) {
        unsafe {
            WlanCloseHandle(self.handle, None);
        }
    }
}

fn open() -> Option<Wlan> {
    unsafe {
        let mut version = 0u32;
        let mut handle = HANDLE::default();
        if WlanOpenHandle(2, None, &mut version, &mut handle) != 0 {
            return None;
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, None, &mut list) != 0 || list.is_null() {
            WlanCloseHandle(handle, None);
            return None;
        }
        let count = (*list).dwNumberOfItems as usize;
        let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), count);
        let iface = items.first().map(|i| i.InterfaceGuid);
        WlanFreeMemory(list.cast());
        match iface {
            Some(iface) => Some(Wlan { handle, iface }),
            None => {
                WlanCloseHandle(handle, None);
                None
            }
        }
    }
}

fn ssid_text(s: &DOT11_SSID) -> String {
    let n = (s.uSSIDLength as usize).min(s.ucSSID.len());
    String::from_utf8_lossy(&s.ucSSID[..n]).into_owned()
}

/// Whether this PC has Wi-Fi at all.
pub fn available() -> bool {
    open().is_some()
}

/// Asks the adapter to look for networks (results arrive a few seconds later).
pub fn scan() {
    if let Some(w) = open() {
        unsafe {
            WlanScan(w.handle, &w.iface, None, None, None);
        }
    }
}

/// The network in use now, with its signal.
pub fn current() -> Option<(String, u32)> {
    let w = open()?;
    unsafe {
        let mut size = 0u32;
        let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
        let r = WlanQueryInterface(w.handle, &w.iface, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None);
        if r != 0 || data.is_null() {
            return None;
        }
        let attrs = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
        let out = (attrs.isState == wlan_interface_state_connected).then(|| {
            (ssid_text(&attrs.wlanAssociationAttributes.dot11Ssid), attrs.wlanAssociationAttributes.wlanSignalQuality)
        });
        WlanFreeMemory(data);
        out
    }
}

/// Nearby networks, strongest first, one entry per name.
pub fn networks() -> Vec<Network> {
    let Some(w) = open() else { return Vec::new() };
    let mut out: Vec<Network> = Vec::new();
    unsafe {
        let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
        if WlanGetAvailableNetworkList(w.handle, &w.iface, 0, None, &mut list) != 0 || list.is_null() {
            return out;
        }
        let count = (*list).dwNumberOfItems as usize;
        let items = std::slice::from_raw_parts((*list).Network.as_ptr(), count);
        for n in items {
            let ssid = ssid_text(&n.dot11Ssid);
            if ssid.is_empty() {
                continue;
            }
            let profile_name = String::from_utf16_lossy(&n.strProfileName).trim_end_matches('\0').to_string();
            let entry = Network {
                ssid: ssid.clone(),
                signal: n.wlanSignalQuality,
                secured: n.bSecurityEnabled.as_bool(),
                connected: n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                profile: (!profile_name.is_empty()).then_some(profile_name),
            };
            match out.iter_mut().find(|o| o.ssid == ssid) {
                Some(o) => {
                    o.signal = o.signal.max(entry.signal);
                    o.connected |= entry.connected;
                    if o.profile.is_none() {
                        o.profile = entry.profile;
                    }
                }
                None => out.push(entry),
            }
        }
        WlanFreeMemory(list.cast());
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)));
    out
}

/// Connects with a saved profile. Returns false if Windows refused.
pub fn connect(profile: &str) -> bool {
    let Some(w) = open() else { return false };
    let name: Vec<u16> = profile.encode_utf16().chain(Some(0)).collect();
    let params = WLAN_CONNECTION_PARAMETERS {
        wlanConnectionMode: wlan_connection_mode_profile,
        strProfile: PCWSTR(name.as_ptr()),
        pDot11Ssid: std::ptr::null_mut(),
        pDesiredBssidList: std::ptr::null_mut(),
        dot11BssType: dot11_BSS_type_any,
        dwFlags: 0,
    };
    unsafe { WlanConnect(w.handle, &w.iface, &params, None) == 0 }
}

pub fn disconnect() {
    if let Some(w) = open() {
        unsafe {
            WlanDisconnect(w.handle, &w.iface, None);
        }
    }
}
