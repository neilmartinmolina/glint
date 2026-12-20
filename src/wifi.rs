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
    /// How it's secured (DOT11_AUTH_ALGORITHM and DOT11_CIPHER_ALGORITHM).
    pub auth: i32,
    pub cipher: i32,
}

impl Network {
    /// Whether Glint can join it with just a password (home networks), as
    /// opposed to a work sign-in (802.1X) that needs Windows' own page.
    pub fn joinable(&self) -> bool {
        profile_security(self).is_some()
    }
}

/// The profile's authentication and encryption names for a network.
fn profile_security(n: &Network) -> Option<(&'static str, &'static str)> {
    let enc = match n.cipher {
        0 => "none",
        2 => "TKIP",
        _ => "AES",
    };
    match n.auth {
        1 if !n.secured => Some(("open", "none")),
        4 => Some(("WPAPSK", enc)),
        7 => Some(("WPA2PSK", enc)),
        // WPA3-Personal (SAE), including WPA2/WPA3 mixed networks.
        9 | 10 => Some(("WPA3SAE", "AES")),
        _ => None,
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// Joins a network Windows hasn't saved: writes a profile for it (with the
/// password, for secured ones) and connects. The profile stays, so next
/// time it's a saved network.
pub fn join(n: &Network, password: Option<&str>) -> Result<(), String> {
    let (auth, enc) = profile_security(n).ok_or_else(|| "This network needs a work sign-in".to_string())?;
    let w = open().ok_or_else(|| "No Wi-Fi adapter".to_string())?;
    let hex: String = n.ssid.as_bytes().iter().map(|b| format!("{b:02X}")).collect();
    let key = match (auth, password) {
        ("open", _) => String::new(),
        (_, Some(p)) if !p.is_empty() => format!(
            "<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>",
            xml_escape(p)
        ),
        _ => return Err("Enter the password".into()),
    };
    let name = xml_escape(&n.ssid);
    let xml = format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name><SSIDConfig><SSID><hex>{hex}</hex><name>{name}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode><MSM><security><authEncryption><authentication>{auth}</authentication><encryption>{enc}</encryption><useOneX>false</useOneX></authEncryption>{key}</security></MSM></WLANProfile>"
    );
    let xml_w: Vec<u16> = xml.encode_utf16().chain(Some(0)).collect();
    let mut reason = 0u32;
    let r = unsafe { WlanSetProfile(w.handle, &w.iface, 0, PCWSTR(xml_w.as_ptr()), None, true, None, &mut reason) };
    if r != 0 {
        crate::util::log(&format!("wifi: couldn't save a profile for {} (error {r}, reason {reason})", n.ssid));
        return Err("Couldn't save the network".into());
    }
    if connect(&n.ssid) {
        Ok(())
    } else {
        Err("Couldn't connect".into())
    }
}

/// Forgets the saved profile (after a wrong password, so it can be retried).
pub fn forget(profile: &str) {
    if let Some(w) = open() {
        let name: Vec<u16> = profile.encode_utf16().chain(Some(0)).collect();
        unsafe {
            WlanDeleteProfile(w.handle, &w.iface, PCWSTR(name.as_ptr()), None);
        }
    }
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
                auth: n.dot11DefaultAuthAlgorithm.0,
                cipher: n.dot11DefaultCipherAlgorithm.0,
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
