// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Volume, network, battery and clock for the dock's status area.

use std::cell::RefCell;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS, DATE_LONGDATE};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Net {
    WiFi,
    Wired,
    Offline,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Status {
    pub volume: Option<f32>,
    pub muted: bool,
    pub net: Net,
    /// Percent and whether it's plugged in; None without a battery.
    pub battery: Option<(u8, bool)>,
}

thread_local! {
    static ENDPOINT: RefCell<Option<IAudioEndpointVolume>> = const { RefCell::new(None) };
}

fn endpoint() -> Option<IAudioEndpointVolume> {
    if let Some(e) = ENDPOINT.with(|e| e.borrow().clone()) {
        return Some(e);
    }
    let e: IAudioEndpointVolume = unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device.Activate(CLSCTX_ALL, None).ok()?
    };
    ENDPOINT.with(|slot| *slot.borrow_mut() = Some(e.clone()));
    Some(e)
}

/// The current readings. Cheap enough to call every couple of seconds.
pub fn read(check_network: bool, last_net: Net) -> Status {
    let (volume, muted) = match endpoint() {
        Some(e) => unsafe {
            match (e.GetMasterVolumeLevelScalar(), e.GetMute()) {
                (Ok(v), Ok(m)) => (Some(v), m.as_bool()),
                _ => {
                    // The output device changed: look it up again next time.
                    ENDPOINT.with(|slot| *slot.borrow_mut() = None);
                    (None, false)
                }
            }
        },
        None => (None, false),
    };
    Status { volume, muted, net: if check_network { network() } else { last_net }, battery: battery() }
}

/// Nudges the volume by `delta` (0.0–1.0 scale), unmuting.
pub fn change_volume(delta: f32) {
    if let Some(e) = endpoint() {
        unsafe {
            if let Ok(v) = e.GetMasterVolumeLevelScalar() {
                let _ = e.SetMute(false, std::ptr::null());
                let _ = e.SetMasterVolumeLevelScalar((v + delta).clamp(0.0, 1.0), std::ptr::null());
            }
        }
    }
}

fn battery() -> Option<(u8, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    // 128: no battery; 255: unknown.
    if s.BatteryFlag & 128 != 0 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
        return None;
    }
    Some((s.BatteryLifePercent, s.ACLineStatus == 1))
}

/// Wi-Fi, wired or offline, from the adapters that are up and have a
/// gateway (the ones actually used to get online).
fn network() -> Net {
    unsafe {
        let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size = 16 * 1024u32;
        let mut buf: Vec<u64> = Vec::new();
        for _ in 0..3 {
            buf = vec![0u64; size as usize / 8 + 1];
            let r = GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr().cast()), &mut size);
            if r == 0 {
                break;
            }
            if r != 111 {
                // Not "buffer too small": give up.
                return Net::Offline;
            }
        }
        let mut best = Net::Offline;
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = &*p;
            if a.OperStatus == IfOperStatusUp && !a.FirstGatewayAddress.is_null() {
                // 71: IEEE 802.11 (Wi-Fi); 24: loopback.
                match a.IfType {
                    71 => best = Net::WiFi,
                    24 => {}
                    _ => {
                        if best == Net::Offline {
                            best = Net::Wired;
                        }
                    }
                }
            }
            p = a.Next;
        }
        best
    }
}

/// "Sat 5 Dec  22:08" in the user's own time format.
pub fn clock_text() -> String {
    let time = format_time(None, TIME_NOSECONDS.0);
    let date = format_date(Some("ddd d MMM"), 0);
    format!("{date}  {time}")
}

/// The time alone ("11:52 AM" or "11:52"), in the user's format.
pub fn clock_time() -> String {
    format_time(None, TIME_NOSECONDS.0)
}

/// The full date, for the clock's hover label.
pub fn long_date() -> String {
    format_date(None, DATE_LONGDATE.0)
}

fn format_time(fmt: Option<&str>, flags: u32) -> String {
    let mut buf = [0u16; 64];
    let f = fmt.map(HSTRING::from);
    let n = unsafe {
        GetTimeFormatEx(
            PCWSTR::null(),
            windows::Win32::Globalization::TIME_FORMAT_FLAGS(flags),
            None,
            f.as_ref().map(|f| PCWSTR(f.as_ptr())).unwrap_or(PCWSTR::null()),
            Some(&mut buf),
        )
    };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}

fn format_date(fmt: Option<&str>, flags: u32) -> String {
    let mut buf = [0u16; 128];
    let f = fmt.map(HSTRING::from);
    let n = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            windows::Win32::Globalization::ENUM_DATE_FORMATS_FLAGS(flags),
            None,
            f.as_ref().map(|f| PCWSTR(f.as_ptr())).unwrap_or(PCWSTR::null()),
            Some(&mut buf),
            PCWSTR::null(),
        )
    };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}

/// Sets the volume (0.0–1.0), unmuting.
pub fn set_volume(level: f32) {
    if let Some(e) = endpoint() {
        unsafe {
            let _ = e.SetMute(false, std::ptr::null());
            let _ = e.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null());
        }
    }
}

pub fn toggle_mute() {
    if let Some(e) = endpoint() {
        unsafe {
            if let Ok(m) = e.GetMute() {
                let _ = e.SetMute(!m.as_bool(), std::ptr::null());
            }
        }
    }
}

/// The name of the speakers or headphones in use ("Speakers (Realtek…)").
pub fn output_name() -> Option<String> {
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
    use windows::Win32::System::Com::{CoTaskMemFree, STGM_READ};
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let props = device.OpenPropertyStore(STGM_READ).ok()?;
        let value = props.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let p = PropVariantToStringAlloc(&value).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Battery details for its panel.
pub struct BatteryInfo {
    pub percent: u8,
    pub plugged: bool,
    /// Seconds of battery left, when Windows knows.
    pub seconds_left: Option<u32>,
    pub saver: bool,
}

pub fn battery_info() -> Option<BatteryInfo> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    if s.BatteryFlag & 128 != 0 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
        return None;
    }
    Some(BatteryInfo {
        percent: s.BatteryLifePercent,
        plugged: s.ACLineStatus == 1,
        seconds_left: (s.BatteryLifeTime != u32::MAX && s.ACLineStatus != 1).then_some(s.BatteryLifeTime),
        saver: s.SystemStatusFlag == 1,
    })
}

/// The time with seconds, for the calendar's header.
pub fn time_with_seconds() -> String {
    format_time(None, 0)
}

/// The user's first day of the week: 0 = Monday … 6 = Sunday.
pub fn first_weekday() -> u32 {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK};
    let mut buf = [0u16; 4];
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(&mut buf)) };
    if n > 0 {
        (buf[0].saturating_sub('0' as u16) as u32).min(6)
    } else {
        0
    }
}

/// Today's (year, month 1–12, day).
pub fn today() -> (i32, u32, u32) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (t.wYear as i32, t.wMonth as u32, t.wDay as u32)
}

/// A month's name and year in the user's language ("December 2026").
pub fn month_title(year: i32, month: u32) -> String {
    use windows::Win32::Foundation::SYSTEMTIME;
    let st = SYSTEMTIME { wYear: year as u16, wMonth: month as u16, wDay: 1, ..Default::default() };
    let mut buf = [0u16; 64];
    let fmt = HSTRING::from("MMMM yyyy");
    let n = unsafe {
        GetDateFormatEx(PCWSTR::null(), windows::Win32::Globalization::ENUM_DATE_FORMATS_FLAGS(0), Some(&st), PCWSTR(fmt.as_ptr()), Some(&mut buf), PCWSTR::null())
    };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}

/// Short weekday names, Monday first ("Mo", "Tu", …) in the user's language.
pub fn weekday_names() -> Vec<String> {
    use windows::Win32::Foundation::SYSTEMTIME;
    // 7 Dec 2026 is a Monday.
    (0..7)
        .map(|i| {
            let st = SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 7 + i, ..Default::default() };
            let mut buf = [0u16; 16];
            let fmt = HSTRING::from("ddd");
            let n = unsafe {
                GetDateFormatEx(PCWSTR::null(), windows::Win32::Globalization::ENUM_DATE_FORMATS_FLAGS(0), Some(&st), PCWSTR(fmt.as_ptr()), Some(&mut buf), PCWSTR::null())
            };
            let s = String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize]);
            s.chars().take(2).collect()
        })
        .collect()
}
