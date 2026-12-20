// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Bluetooth devices for quick settings' Bluetooth page: the paired ones
//! (connected first) and new ones nearby, found by a scan. Clicking a paired
//! headset or speaker connects or disconnects it; clicking a new device
//! pairs it. All of it runs on background threads (WinRT, async, and
//! Bluetooth radios are slow) and posts back to the panel.
//!
//! Windows has no public "connect this device" call. For audio devices
//! Glint asks the Bluetooth audio driver itself, through its kernel-
//! streaming property set (KSPROPSETID_BtAudio's one-shot reconnect and
//! disconnect), the same way Windows' own Settings page does. Other devices
//! (mice, keyboards) connect by themselves when they're on.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows::core::{Interface, HSTRING};
use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::{DeviceInformation, DevicePairingResultStatus};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::{
    eAll, IDeviceTopology, IMMDeviceEnumerator, IPart, MMDeviceEnumerator, DEVICE_STATEMASK_ALL,
};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, KSIDENTIFIER, KSPROPERTY_ONESHOT_DISCONNECT, KSPROPERTY_ONESHOT_RECONNECT, KSPROPERTY_TYPE_GET,
    KSPROPSETID_BtAudio,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::util;

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub paired: bool,
    /// Headphones or a speaker: Glint can connect and disconnect it.
    pub audio: bool,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    /// None until the first look finishes.
    pub paired: Option<Vec<Device>>,
    pub new: Vec<Device>,
    pub scanning: bool,
    /// What's happening right now ("Connecting to …").
    pub note: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State { paired: None, new: Vec::new(), scanning: false, note: None });
static TARGET: AtomicIsize = AtomicIsize::new(0);
static TARGET_MSG: AtomicU32 = AtomicU32::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn state() -> State {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn update(f: impl FnOnce(&mut State)) {
    f(&mut STATE.lock().unwrap_or_else(|e| e.into_inner()));
    let h = TARGET.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), TARGET_MSG.load(Ordering::Relaxed), WPARAM(0), LPARAM(0));
        }
    }
}

/// Where to say things changed.
pub fn notify_to(hwnd: HWND, msg: u32) {
    TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
    TARGET_MSG.store(msg, Ordering::Relaxed);
}

fn background(job: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        job();
    });
}

/// Looks the paired devices up again (quick).
pub fn refresh() {
    background(|| {
        let list = read_paired();
        update(|s| s.paired = Some(list));
    });
}

/// Looks for new devices nearby (takes several seconds), and refreshes the
/// paired ones too.
pub fn scan() {
    if BUSY.swap(true, Ordering::Relaxed) {
        return;
    }
    update(|s| s.scanning = true);
    background(|| {
        let paired = read_paired();
        update(|s| s.paired = Some(paired.clone()));
        let new = read_new(&paired);
        update(|s| {
            s.new = new;
            s.scanning = false;
        });
        BUSY.store(false, Ordering::Relaxed);
    });
}

/// Connects a paired device, or disconnects it if it's connected.
pub fn toggle(d: Device) {
    let connect = !d.connected;
    let verb = if connect { "Connecting to" } else { "Disconnecting" };
    update(|s| s.note = Some(format!("{verb} {}\u{2026}", d.name)));
    background(move || {
        let ok = set_audio(&d.name, connect);
        if !ok {
            util::log(&format!("bluetooth: couldn't {} {}", if connect { "connect" } else { "disconnect" }, d.name));
            update(|s| s.note = Some(format!("Couldn't reach {}", d.name)));
        }
        // The connection settles over a few seconds: look twice.
        for wait in [2500, 4000] {
            std::thread::sleep(Duration::from_millis(wait));
            let list = read_paired();
            let done = list.iter().any(|x| x.id == d.id && x.connected == connect);
            update(|s| {
                s.paired = Some(list);
                if done && ok {
                    s.note = None;
                }
            });
            if done {
                break;
            }
        }
        if ok {
            update(|s| {
                if s.note.as_deref().is_some_and(|n| n.contains(&d.name)) {
                    s.note = None;
                }
            });
        }
    });
}

/// Pairs a new device (Windows may ask to confirm, or for a PIN).
pub fn pair(d: Device) {
    update(|s| s.note = Some(format!("Pairing with {}\u{2026}", d.name)));
    background(move || {
        let result = (|| -> windows::core::Result<DevicePairingResultStatus> {
            let info = DeviceInformation::CreateFromIdAsync(&HSTRING::from(d.id.as_str()))?.get()?;
            info.Pairing()?.PairAsync()?.get()?.Status()
        })();
        let note = match result {
            Ok(DevicePairingResultStatus::Paired) | Ok(DevicePairingResultStatus::AlreadyPaired) => None,
            Ok(other) => {
                util::log(&format!("bluetooth: pairing {} ended with status {}", d.name, other.0));
                Some(format!("Couldn't pair with {}", d.name))
            }
            Err(e) => {
                util::log(&format!("bluetooth: pairing {} failed: {e}", d.name));
                Some(format!("Couldn't pair with {}", d.name))
            }
        };
        let paired = read_paired();
        update(|s| {
            s.new.retain(|x| x.id != d.id);
            s.paired = Some(paired);
            s.note = note;
        });
    });
}

/// Names of the audio endpoints Windows knows (connected or not), lowercase.
fn audio_names() -> Vec<String> {
    audio_endpoints().into_iter().map(|(n, _)| n).collect()
}

fn friendly_name(store: &windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore) -> Option<String> {
    unsafe {
        let value = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let p = PropVariantToStringAlloc(&value).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Every audio endpoint (lowercase name) with the kernel-streaming control
/// of the driver behind it, when there is one.
fn audio_endpoints() -> Vec<(String, Option<IKsControl>)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(devices) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let Ok(list) = devices.EnumAudioEndpoints(eAll, windows::Win32::Media::Audio::DEVICE_STATE(DEVICE_STATEMASK_ALL)) else { return out };
        let n = list.GetCount().unwrap_or(0);
        for i in 0..n {
            let Ok(ep) = list.Item(i) else { continue };
            let Some(name) = ep.OpenPropertyStore(STGM_READ).ok().and_then(|s| friendly_name(&s)) else { continue };
            // Endpoint → its connector → the driver's filter → IKsControl.
            let ks = (|| -> windows::core::Result<IKsControl> {
                let topo: IDeviceTopology = ep.Activate(CLSCTX_ALL, None)?;
                let other = topo.GetConnector(0)?.GetConnectedTo()?;
                let part: IPart = other.cast()?;
                let filter_id = part.GetTopologyObject()?.GetDeviceId()?;
                let id = filter_id.to_string().unwrap_or_default();
                CoTaskMemFree(Some(filter_id.0 as *const _));
                let filter = devices.GetDevice(&HSTRING::from(id))?;
                filter.Activate(CLSCTX_ALL, None)
            })()
            .ok();
            out.push((name.to_lowercase(), ks));
        }
    }
    out
}

/// Asks the Bluetooth audio driver for `name` to connect or disconnect.
fn set_audio(name: &str, connect: bool) -> bool {
    let want = name.to_lowercase();
    let id = if connect { KSPROPERTY_ONESHOT_RECONNECT.0 } else { KSPROPERTY_ONESHOT_DISCONNECT.0 } as u32;
    let mut done = false;
    for (ep, ks) in audio_endpoints() {
        let Some(ks) = ks else { continue };
        if !ep.contains(&want) {
            continue;
        }
        let mut prop = KSIDENTIFIER::default();
        prop.Anonymous.Anonymous.Set = KSPROPSETID_BtAudio;
        prop.Anonymous.Anonymous.Id = id;
        prop.Anonymous.Anonymous.Flags = KSPROPERTY_TYPE_GET;
        let mut returned = 0u32;
        let r = unsafe { ks.KsProperty(&prop, std::mem::size_of::<KSIDENTIFIER>() as u32, std::ptr::null_mut(), 0, &mut returned) };
        // Speaker and hands-free endpoints share the driver: once is enough.
        if r.is_ok() {
            done = true;
            break;
        }
    }
    done
}

fn read_paired() -> Vec<Device> {
    let audio = audio_names();
    let mut out: Vec<Device> = Vec::new();
    let classic = (|| -> windows::core::Result<Vec<Device>> {
        let mut v = Vec::new();
        let found = DeviceInformation::FindAllAsyncAqsFilter(&BluetoothDevice::GetDeviceSelectorFromPairingState(true)?)?.get()?;
        for info in found {
            let id = info.Id()?.to_string();
            let name = info.Name()?.to_string();
            let connected = BluetoothDevice::FromIdAsync(&info.Id()?)
                .and_then(|op| op.get())
                .and_then(|d| d.ConnectionStatus())
                .map(|s| s == BluetoothConnectionStatus::Connected)
                .unwrap_or(false);
            let is_audio = audio.iter().any(|a| a.contains(&name.to_lowercase()));
            v.push(Device { id, name, connected, paired: true, audio: is_audio });
        }
        Ok(v)
    })();
    match classic {
        Ok(v) => out.extend(v),
        Err(e) => util::log(&format!("bluetooth: couldn't list paired devices: {e}")),
    }
    let le = (|| -> windows::core::Result<Vec<Device>> {
        let mut v = Vec::new();
        let found = DeviceInformation::FindAllAsyncAqsFilter(&BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)?)?.get()?;
        for info in found {
            let id = info.Id()?.to_string();
            let name = info.Name()?.to_string();
            let connected = BluetoothLEDevice::FromIdAsync(&info.Id()?)
                .and_then(|op| op.get())
                .and_then(|d| d.ConnectionStatus())
                .map(|s| s == BluetoothConnectionStatus::Connected)
                .unwrap_or(false);
            v.push(Device { id, name, connected, paired: true, audio: false });
        }
        Ok(v)
    })();
    for d in le.unwrap_or_default() {
        // The same earbuds often show up as classic and LE: keep one.
        match out.iter_mut().find(|o| o.name == d.name) {
            Some(o) => o.connected |= d.connected,
            None => out.push(d),
        }
    }
    out.retain(|d| !d.name.is_empty());
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

/// Whether a found device's name is worth listing.
fn worth_listing(name: &str, paired: &[Device], listed: &[Device]) -> bool {
    // Nameless LE beacons and bare addresses are noise; so are repeats.
    let generic = name.is_empty() || name.starts_with("Bluetooth ") || name.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '-');
    !generic && !paired.iter().any(|p| p.name == name) && !listed.iter().any(|o| o.name == name)
}

/// Unpaired devices nearby. Device watchers make the radio search and
/// report each device as it's found (shown at once), for about 12 seconds.
fn read_new(paired: &[Device]) -> Vec<Device> {
    use windows::Devices::Enumeration::DeviceWatcher;
    use windows::Foundation::TypedEventHandler;
    update(|s| s.new.clear());
    let mut watchers: Vec<DeviceWatcher> = Vec::new();
    for le in [false, true] {
        let w = (|| -> windows::core::Result<DeviceWatcher> {
            let selector = if le {
                BluetoothLEDevice::GetDeviceSelectorFromPairingState(false)?
            } else {
                BluetoothDevice::GetDeviceSelectorFromPairingState(false)?
            };
            let w = DeviceInformation::CreateWatcherAqsFilter(&selector)?;
            let paired = paired.to_vec();
            w.Added(&TypedEventHandler::new(move |_, info: windows::core::Ref<DeviceInformation>| {
                if let Some(info) = info.cloned() {
                    let name = info.Name()?.to_string();
                    let id = info.Id()?.to_string();
                    let mut added = false;
                    {
                        let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
                        if worth_listing(&name, &paired, &st.new) {
                            st.new.push(Device { id, name, connected: false, paired: false, audio: false });
                            st.new.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                            added = true;
                        }
                    }
                    if added {
                        update(|_| {});
                    }
                }
                Ok(())
            }))?;
            w.Start()?;
            Ok(w)
        })();
        match w {
            Ok(w) => watchers.push(w),
            Err(e) => util::log(&format!("bluetooth: couldn't search for new devices: {e}")),
        }
    }
    std::thread::sleep(Duration::from_secs(12));
    for w in watchers {
        let _ = w.Stop();
    }
    state().new
}
