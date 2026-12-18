// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Volume, network, battery and clock for the dock's status area.
//!
//! The readings are taken when Windows says something changed (`watch`),
//! not on a timer: volume and output device through Core Audio callbacks,
//! the network through IP Helper and WLAN notifications, battery and power
//! through the dock window's WM_POWERBROADCAST.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::core::{implement, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, PROPERTYKEY, WPARAM};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    eConsole, eRender, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
    MMDeviceEnumerator, AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, NotifyIpInterfaceChange, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
    GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH, MIB_IPINTERFACE_ROW,
    MIB_NOTIFICATION_TYPE,
};
use windows::Win32::NetworkManagement::WiFi::{
    WlanOpenHandle, WlanRegisterNotification, L2_NOTIFICATION_DATA, WLAN_NOTIFICATION_SOURCES,
    WLAN_NOTIFICATION_SOURCE_ACM, WLAN_NOTIFICATION_SOURCE_MSM,
};
use windows::Win32::System::Power::RegisterPowerSettingNotification;
use windows::Win32::System::SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING, GUID_POWER_SAVING_STATUS};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, DEVICE_NOTIFY_WINDOW_HANDLE};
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
    /// Wi-Fi signal, 0–100, and the network's name, while on Wi-Fi.
    pub signal: Option<u32>,
    pub ssid: Option<String>,
    /// Energy saver is on.
    pub saver: bool,
}

impl Status {
    pub fn empty() -> Status {
        Status { volume: None, muted: false, net: Net::Offline, battery: None, signal: None, ssid: None, saver: false }
    }
}

thread_local! {
    static ENDPOINT: RefCell<Option<IAudioEndpointVolume>> = const { RefCell::new(None) };
    /// The volume callback registered on ENDPOINT, to unregister with it.
    static VOLUME_CB: RefCell<Option<IAudioEndpointVolumeCallback>> = const { RefCell::new(None) };
    /// Kept alive so the default-device callback keeps coming.
    static DEVICES: RefCell<Option<(IMMDeviceEnumerator, IMMNotificationClient)>> = const { RefCell::new(None) };
}

// Where change notices go (they arrive on Windows' own threads).
static TARGET: AtomicIsize = AtomicIsize::new(0);
static TARGET_MSG: AtomicU32 = AtomicU32::new(0);
/// The default output device changed: look the endpoint up again.
static DEVICE_CHANGED: AtomicBool = AtomicBool::new(false);
/// The network changed: re-read it.
static NET_CHANGED: AtomicBool = AtomicBool::new(true);

fn ping() {
    let h = TARGET.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), TARGET_MSG.load(Ordering::Relaxed), WPARAM(0), LPARAM(0));
        }
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeWatch;

impl IAudioEndpointVolumeCallback_Impl for VolumeWatch_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        ping();
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceWatch;

impl IMMNotificationClient_Impl for DeviceWatch_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> windows::core::Result<()> {
        if flow == eRender && role == eConsole {
            DEVICE_CHANGED.store(true, Ordering::Relaxed);
            ping();
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

unsafe extern "system" fn on_ip_change(_: *const std::ffi::c_void, _: *const MIB_IPINTERFACE_ROW, _: MIB_NOTIFICATION_TYPE) {
    NET_CHANGED.store(true, Ordering::Relaxed);
    ping();
}

unsafe extern "system" fn on_wlan(data: *mut L2_NOTIFICATION_DATA, _: *mut std::ffi::c_void) {
    let Some(d) = data.as_ref() else { return };
    // 7 and 8: scans finishing, which happen on their own all the time.
    if d.NotificationSource == WLAN_NOTIFICATION_SOURCE_ACM && matches!(d.NotificationCode, 7 | 8) {
        return;
    }
    NET_CHANGED.store(true, Ordering::Relaxed);
    ping();
}

/// Starts watching for changes; each one posts `msg` to `hwnd` (the dock
/// coalesces them and calls `read`). Battery and power arrive as
/// WM_POWERBROADCAST on `hwnd` itself.
pub fn watch(hwnd: HWND, msg: u32) {
    TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
    TARGET_MSG.store(msg, Ordering::Relaxed);
    unsafe {
        if let Ok(devices) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) {
            let client: IMMNotificationClient = DeviceWatch.into();
            if devices.RegisterEndpointNotificationCallback(&client).is_ok() {
                DEVICES.with(|d| *d.borrow_mut() = Some((devices, client)));
            }
        }
        let _ = endpoint();
        let mut h = HANDLE::default();
        let _ = NotifyIpInterfaceChange(AF_UNSPEC, Some(on_ip_change), None, false, &mut h);
        // A WLAN handle of its own, kept for Glint's life.
        let mut version = 0u32;
        let mut wlan = HANDLE::default();
        if WlanOpenHandle(2, None, &mut version, &mut wlan) == 0 {
            let src = WLAN_NOTIFICATION_SOURCES(WLAN_NOTIFICATION_SOURCE_ACM.0 | WLAN_NOTIFICATION_SOURCE_MSM.0);
            let _ = WlanRegisterNotification(wlan, src, true, Some(on_wlan), None, None, None);
        }
        for guid in [&GUID_BATTERY_PERCENTAGE_REMAINING, &GUID_ACDC_POWER_SOURCE, &GUID_POWER_SAVING_STATUS] {
            let _ = RegisterPowerSettingNotification(HANDLE(hwnd.0), guid, DEVICE_NOTIFY_WINDOW_HANDLE);
        }
    }
}

fn forget_endpoint() {
    let old = ENDPOINT.with(|slot| slot.borrow_mut().take());
    let cb = VOLUME_CB.with(|c| c.borrow_mut().take());
    if let (Some(e), Some(cb)) = (old, cb) {
        unsafe {
            let _ = e.UnregisterControlChangeNotify(&cb);
        }
    }
}

fn endpoint() -> Option<IAudioEndpointVolume> {
    if DEVICE_CHANGED.swap(false, Ordering::Relaxed) {
        forget_endpoint();
    }
    if let Some(e) = ENDPOINT.with(|e| e.borrow().clone()) {
        return Some(e);
    }
    let e: IAudioEndpointVolume = unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device.Activate(CLSCTX_ALL, None).ok()?
    };
    if TARGET.load(Ordering::Relaxed) != 0 {
        let cb: IAudioEndpointVolumeCallback = VolumeWatch.into();
        if unsafe { e.RegisterControlChangeNotify(&cb) }.is_ok() {
            VOLUME_CB.with(|c| *c.borrow_mut() = Some(cb));
        }
    }
    ENDPOINT.with(|slot| *slot.borrow_mut() = Some(e.clone()));
    Some(e)
}

/// The current readings. The network is re-read when it changed since the
/// last call (or `check_network`); otherwise it's carried over from `last`.
pub fn read(check_network: bool, last: Option<&Status>) -> Status {
    let (volume, muted) = match endpoint() {
        Some(e) => unsafe {
            match (e.GetMasterVolumeLevelScalar(), e.GetMute()) {
                (Ok(v), Ok(m)) => (Some(v), m.as_bool()),
                _ => {
                    // The output device changed: look it up again next time.
                    forget_endpoint();
                    (None, false)
                }
            }
        },
        None => (None, false),
    };
    let fresh = NET_CHANGED.swap(false, Ordering::Relaxed) || check_network || last.is_none();
    let (net, signal, ssid) = match last {
        Some(l) if !fresh => (l.net, l.signal, l.ssid.clone()),
        _ => {
            let net = network();
            let cur = if net == Net::WiFi { crate::wifi::current() } else { None };
            (net, cur.as_ref().map(|(_, s)| *s), cur.map(|(n, _)| n))
        }
    };
    let (battery, saver) = power();
    Status { volume, muted, net, battery, signal, ssid, saver }
}

/// The speaker glyph for a volume level.
pub fn volume_glyph(volume: Option<f32>, muted: bool) -> &'static str {
    match volume {
        None => crate::glyphs::SPEAKER_SLASH,
        Some(_) if muted => crate::glyphs::SPEAKER_SLASH,
        Some(v) if v < 0.01 => crate::glyphs::SPEAKER_SLASH,
        Some(v) if v < 0.2 => crate::glyphs::SPEAKER_NONE,
        Some(v) if v < 0.6 => crate::glyphs::SPEAKER_LOW,
        _ => crate::glyphs::SPEAKER_HIGH,
    }
}

/// The Wi-Fi glyph lit for `level` (0–4, `icons::wifi_level`). Draw it over
/// `glyphs::WIFI_HIGH` in a dim colour to show the unlit bars, as Windows does.
pub fn wifi_glyph(level: u32) -> &'static str {
    match level {
        0 | 1 => crate::glyphs::WIFI_NONE,
        2 => crate::glyphs::WIFI_LOW,
        3 => crate::glyphs::WIFI_MEDIUM,
        _ => crate::glyphs::WIFI_HIGH,
    }
}

/// The battery glyph for a charge, or the plug-in one while charging.
pub fn battery_glyph(percent: u8, plugged: bool) -> &'static str {
    match percent {
        _ if plugged && percent < 100 => crate::glyphs::BATTERY_CHARGING,
        90.. => crate::glyphs::BATTERY_FULL,
        60..=89 => crate::glyphs::BATTERY_HIGH,
        30..=59 => crate::glyphs::BATTERY_MEDIUM,
        10..=29 => crate::glyphs::BATTERY_LOW,
        _ => crate::glyphs::BATTERY_EMPTY,
    }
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

/// The battery (percent, plugged in), if there is one, and energy saver.
fn power() -> (Option<(u8, bool)>, bool) {
    let mut s = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut s) }.is_err() {
        return (None, false);
    }
    // 128: no battery; 255: unknown.
    let battery = if s.BatteryFlag & 128 != 0 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
        None
    } else {
        Some((s.BatteryLifePercent, s.ACLineStatus == 1))
    };
    (battery, s.SystemStatusFlag == 1)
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

/// The short date ("Fri 18 Dec"), for the dock's stacked clock.
pub fn short_date() -> String {
    format_date(Some("ddd d MMM"), 0)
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
