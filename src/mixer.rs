// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Per-app volume and the sound output list.
//!
//! Scrolling over an open app in the dock changes only that app's volume
//! (its audio sessions in Windows' volume mixer, found by process and by
//! program, so a browser's separate audio process counts too). Quick
//! settings lists the speakers and headphones and makes one the default.
//!
//! Everything runs on one worker thread that owns the Core Audio objects:
//! the dock only sends it a request and gets the answer posted back, so it
//! never waits on Windows' audio service.

// The IPolicyConfig methods keep Windows' names.
#![allow(non_snake_case)]

use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;

use windows::core::{interface, IUnknown, IUnknown_Vtbl, Interface, GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::{
    eConsole, eMultimedia, eCommunications, eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE, ERole,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::{layout, util};

/// A speaker or headphones Windows can play through.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub id: String,
    pub name: String,
    pub default: bool,
}

enum Job {
    /// Change an app's volume by `delta` (-1..1); answer to `reply`.
    Adjust { pids: Vec<u32>, exes: Vec<String>, name: String, delta: f32, reply: (isize, u32) },
    /// Read the outputs; answer to `reply`.
    Outputs { reply: (isize, u32) },
    /// Make this output the default for everything.
    SetDefault { id: String, reply: (isize, u32) },
    /// Read one output's volume and the apps playing on it into `DEVICE`
    /// (`full`: names and Play on choices too, not just levels).
    ReadDevice { id: String, full: bool, reply: (isize, u32) },
    /// An output's own volume or mute.
    DeviceVolume { id: String, level: f32 },
    DeviceMute { id: String, mute: bool },
    /// One app's volume or mute on an output (`key`: its program, see AppAudio).
    AppVolume { id: String, key: String, level: f32 },
    AppMute { id: String, key: String, mute: bool },
    /// Send an app's sound to an output (None: back to the default).
    PlayOn { pids: Vec<u32>, device: Option<String>, reply: (isize, u32) },
}

/// An app with sound on an output (all its audio processes together, so a
/// browser's separate audio process counts as the browser).
#[derive(Clone, Debug, PartialEq)]
pub struct AppAudio {
    /// Its program's path (lowercase), or "system" for System sounds.
    pub key: String,
    pub name: String,
    /// Where its icon comes from (the program), if anywhere.
    pub icon: Option<String>,
    pub pids: Vec<u32>,
    pub volume: f32,
    pub muted: bool,
    /// Playing right now (not just holding a session open).
    pub active: bool,
    /// How loud it is this instant, 0..1 (for the level bar).
    pub peak: f32,
    /// The output it was sent to with Play on (None: follows the default).
    pub routed_to: Option<String>,
}

/// One output, as its page shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub default: bool,
    pub volume: Option<f32>,
    pub muted: bool,
    pub apps: Vec<AppAudio>,
}

/// The output page's data, as last read.
pub static DEVICE: Mutex<Option<DeviceView>> = Mutex::new(None);
/// Whether Play on can work on this Windows (None until tried).
pub static PLAY_ON_WORKS: Mutex<Option<bool>> = Mutex::new(None);

/// The last answer: what to show after an app's volume changed.
pub static LAST_ADJUST: Mutex<Option<String>> = Mutex::new(None);
/// The outputs, as last read (None until read once).
pub static OUTPUTS: Mutex<Option<Vec<Output>>> = Mutex::new(None);

static WORKER: Mutex<Option<Sender<Job>>> = Mutex::new(None);

fn send(job: Job) {
    let Ok(mut w) = WORKER.lock() else { return };
    if w.is_none() {
        let (tx, rx) = channel::<Job>();
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            while let Ok(first) = rx.recv() {
                // Take everything waiting, and keep only the latest of each
                // slider's moves: a drag sends dozens, the audio service gets
                // the last one.
                let mut jobs = vec![first];
                while let Ok(j) = rx.try_recv() {
                    jobs.push(j);
                }
                let keep: Vec<bool> = (0..jobs.len())
                    .map(|i| {
                        let later_same = |a: &Job, b: &Job| match (a, b) {
                            (Job::AppVolume { id, key, .. }, Job::AppVolume { id: i2, key: k2, .. }) => id == i2 && key == k2,
                            (Job::DeviceVolume { id, .. }, Job::DeviceVolume { id: i2, .. }) => id == i2,
                            (Job::ReadDevice { id, full: false, .. }, Job::ReadDevice { id: i2, .. }) => id == i2,
                            _ => false,
                        };
                        !jobs[i + 1..].iter().any(|later| later_same(&jobs[i], later))
                    })
                    .collect();
                for (job, k) in jobs.into_iter().zip(keep) {
                    if k {
                        run(job);
                    }
                }
            }
        });
        *w = Some(tx);
    }
    if let Some(tx) = w.as_ref() {
        let _ = tx.send(job);
    }
}

fn post((hwnd, msg): (isize, u32)) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

/// Reads output `id` and its apps into `DEVICE`, then posts `reply`.
pub fn read_device(id: String, full: bool, reply: (HWND, u32)) {
    send(Job::ReadDevice { id, full, reply: (reply.0 .0 as isize, reply.1) });
}

pub fn set_device_volume(id: String, level: f32) {
    send(Job::DeviceVolume { id, level });
}

pub fn set_device_mute(id: String, mute: bool) {
    send(Job::DeviceMute { id, mute });
}

pub fn set_app_volume(id: String, key: String, level: f32) {
    send(Job::AppVolume { id, key, level });
}

pub fn set_app_mute(id: String, key: String, mute: bool) {
    send(Job::AppMute { id, key, mute });
}

/// Sends an app's sound to `device` (None: the default again), then posts
/// `reply`.
pub fn play_on(pids: Vec<u32>, device: Option<String>, reply: (HWND, u32)) {
    send(Job::PlayOn { pids, device, reply: (reply.0 .0 as isize, reply.1) });
}

/// Changes one app's volume; `reply` gets a message when `LAST_ADJUST` has
/// the text to show ("Spotify 64%").
pub fn adjust(pids: Vec<u32>, exes: Vec<String>, name: String, delta: f32, reply: (HWND, u32)) {
    send(Job::Adjust { pids, exes, name, delta, reply: (reply.0 .0 as isize, reply.1) });
}

/// Reads the outputs into `OUTPUTS`, then posts `reply`.
pub fn read_outputs(reply: (HWND, u32)) {
    send(Job::Outputs { reply: (reply.0 .0 as isize, reply.1) });
}

/// Makes `id` the default output, then re-reads the list and posts `reply`.
pub fn set_default(id: String, reply: (HWND, u32)) {
    send(Job::SetDefault { id, reply: (reply.0 .0 as isize, reply.1) });
}

fn run(job: Job) {
    match job {
        Job::Adjust { pids, exes, name, delta, reply } => {
            let text = match unsafe { adjust_now(&pids, &exes, delta) } {
                Some(v) => format!("{name} {}%", (v * 100.0).round() as i32),
                None => format!("{name} isn't playing sound"),
            };
            if let Ok(mut l) = LAST_ADJUST.lock() {
                *l = Some(text);
            }
            post(reply);
        }
        Job::Outputs { reply } => {
            let list = unsafe { outputs_now() }.unwrap_or_default();
            if let Ok(mut o) = OUTPUTS.lock() {
                *o = Some(list);
            }
            post(reply);
        }
        Job::ReadDevice { id, full, reply } => {
            let view = unsafe { device_now(&id, full) };
            if let Ok(mut d) = DEVICE.lock() {
                // Between full reads, keep the names and Play on choices.
                if let (false, Some(mut v), Some(old)) = (full, view.clone(), d.as_ref()) {
                    for a in v.apps.iter_mut() {
                        if let Some(o) = old.apps.iter().find(|o| o.key == a.key) {
                            a.routed_to = o.routed_to.clone();
                        }
                    }
                    *d = Some(v);
                } else {
                    *d = view;
                }
            }
            post(reply);
        }
        Job::DeviceVolume { id, level } => unsafe {
            if let Some(v) = endpoint_volume(&id) {
                let _ = v.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null());
                if level > 0.0 {
                    let _ = v.SetMute(false, std::ptr::null());
                }
            }
        },
        Job::DeviceMute { id, mute } => unsafe {
            if let Some(v) = endpoint_volume(&id) {
                let _ = v.SetMute(mute, std::ptr::null());
            }
        },
        Job::AppVolume { id, key, level } => unsafe {
            for_app_sessions(&id, &key, |vol| {
                let _ = vol.SetMasterVolume(level.clamp(0.0, 1.0), std::ptr::null());
                if level > 0.0 {
                    let _ = vol.SetMute(false, std::ptr::null());
                }
            });
        },
        Job::AppMute { id, key, mute } => unsafe {
            for_app_sessions(&id, &key, |vol| {
                let _ = vol.SetMute(mute, std::ptr::null());
            });
        },
        Job::PlayOn { pids, device, reply } => {
            let ok = unsafe { play_on_now(&pids, device.as_deref()) };
            if let Ok(mut w) = PLAY_ON_WORKS.lock() {
                *w = Some(ok);
            }
            util::log(if ok { "sound: an app was sent to another output" } else { "sound: Play on isn't available on this Windows" });
            post(reply);
        }
        Job::SetDefault { id, reply } => {
            match unsafe { set_default_now(&id) } {
                Ok(()) => util::log("sound: default output changed"),
                Err(e) => util::log(&format!("sound: couldn't change the output: {e}")),
            }
            let list = unsafe { outputs_now() }.unwrap_or_default();
            if let Ok(mut o) = OUTPUTS.lock() {
                *o = Some(list);
            }
            post(reply);
        }
    }
}

/// Sets every matching session to its own level + `delta`; returns the
/// resulting level (the loudest session's), or None with no session.
unsafe fn adjust_now(pids: &[u32], exes: &[String], delta: f32) -> Option<f32> {
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
    let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
    let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).ok()?;
    let sessions = manager.GetSessionEnumerator().ok()?;
    let n = sessions.GetCount().ok()?;
    let mut paths = std::collections::HashMap::<u32, String>::new();
    let mut result: Option<f32> = None;
    for i in 0..n {
        let Ok(control) = sessions.GetSession(i) else { continue };
        let Ok(c2) = control.cast::<IAudioSessionControl2>() else { continue };
        let Ok(pid) = c2.GetProcessId() else { continue };
        if pid == 0 {
            continue;
        }
        let mine = pids.contains(&pid) || {
            let p = paths.entry(pid).or_insert_with(|| layout::process_path(pid).unwrap_or_default().to_lowercase());
            !p.is_empty() && exes.iter().any(|e| e == p)
        };
        if !mine {
            continue;
        }
        let Ok(vol) = control.cast::<ISimpleAudioVolume>() else { continue };
        let now = vol.GetMasterVolume().unwrap_or(1.0);
        let next = (now + delta).clamp(0.0, 1.0);
        let _ = vol.SetMasterVolume(next, std::ptr::null());
        if next > 0.0 {
            let _ = vol.SetMute(false, std::ptr::null());
        }
        result = Some(result.map_or(next, |r: f32| r.max(next)));
    }
    result
}

unsafe fn outputs_now() -> Option<Vec<Output>> {
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
    let default_id = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok().and_then(|d| take(d.GetId().ok()?));
    let all = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
    let mut out = Vec::new();
    for i in 0..all.GetCount().ok()? {
        let Ok(d) = all.Item(i) else { continue };
        let Some(id) = d.GetId().ok().and_then(|p| take(p)) else { continue };
        let name = d
            .OpenPropertyStore(STGM_READ)
            .ok()
            .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName).ok())
            .map(|v| v.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Speakers".into());
        out.push(Output { default: default_id.as_deref() == Some(id.as_str()), id, name });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Some(out)
}

unsafe fn take(p: PWSTR) -> Option<String> {
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

// The default output is chosen through the interface Windows' own Sound
// settings use. It has no public documentation but has been the same since
// Windows 7; if it ever goes away, Glint opens Sound settings instead.
const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn GetMixFormat(&self, a: PCWSTR, b: *mut *mut core::ffi::c_void) -> HRESULT;
    fn GetDeviceFormat(&self, a: PCWSTR, b: i32, c: *mut *mut core::ffi::c_void) -> HRESULT;
    fn ResetDeviceFormat(&self, a: PCWSTR) -> HRESULT;
    fn SetDeviceFormat(&self, a: PCWSTR, b: *mut core::ffi::c_void, c: *mut core::ffi::c_void) -> HRESULT;
    fn GetProcessingPeriod(&self, a: PCWSTR, b: i32, c: *mut i64, d: *mut i64) -> HRESULT;
    fn SetProcessingPeriod(&self, a: PCWSTR, b: *mut i64) -> HRESULT;
    fn GetShareMode(&self, a: PCWSTR, b: *mut core::ffi::c_void) -> HRESULT;
    fn SetShareMode(&self, a: PCWSTR, b: *mut core::ffi::c_void) -> HRESULT;
    fn GetPropertyValue(&self, a: PCWSTR, b: *const core::ffi::c_void, c: *mut core::ffi::c_void) -> HRESULT;
    fn SetPropertyValue(&self, a: PCWSTR, b: *const core::ffi::c_void, c: *mut core::ffi::c_void) -> HRESULT;
    fn SetDefaultEndpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
    fn SetEndpointVisibility(&self, a: PCWSTR, b: i32) -> HRESULT;
}

unsafe fn set_default_now(id: &str) -> windows::core::Result<()> {
    let policy: IPolicyConfig = CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)?;
    let w = util::wide(id);
    for role in [eConsole, eMultimedia, eCommunications] {
        policy.SetDefaultEndpoint(PCWSTR(w.as_ptr()), role).ok()?;
    }
    Ok(())
}

// --- One output's page ---------------------------------------------------------

use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl, IMMDevice};

unsafe fn device_by_id(id: &str) -> Option<IMMDevice> {
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
    let w = util::wide(id);
    devices.GetDevice(PCWSTR(w.as_ptr())).ok()
}

unsafe fn endpoint_volume(id: &str) -> Option<IAudioEndpointVolume> {
    device_by_id(id)?.Activate(CLSCTX_ALL, None).ok()
}

/// What a session belongs to: (key, name, icon source).
unsafe fn session_app(c2: &IAudioSessionControl2, pid: u32) -> (String, String, Option<String>) {
    if c2.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK {
        return ("system".into(), "System sounds".into(), None);
    }
    let path = layout::process_path(pid).unwrap_or_default();
    if path.is_empty() {
        return (format!("pid:{pid}"), format!("App {pid}"), None);
    }
    let shown = c2
        .GetDisplayName()
        .ok()
        .and_then(|p| take(p))
        .filter(|n| !n.is_empty() && !n.starts_with('@'));
    let name = shown
        .or_else(|| crate::dock::file_description(&path))
        .unwrap_or_else(|| std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    (path.to_lowercase(), name, Some(path))
}

/// The output, its volume, and the apps with sound on it (grouped by program).
unsafe fn device_now(id: &str, full: bool) -> Option<DeviceView> {
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
    let w = util::wide(id);
    let device = devices.GetDevice(PCWSTR(w.as_ptr())).ok()?;
    let default_id = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok().and_then(|d| take(d.GetId().ok()?));
    let name = device
        .OpenPropertyStore(STGM_READ)
        .ok()
        .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName).ok())
        .map(|v| v.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Speakers".into());
    let ep: Option<IAudioEndpointVolume> = device.Activate(CLSCTX_ALL, None).ok();
    let (volume, muted) = match &ep {
        Some(e) => (e.GetMasterVolumeLevelScalar().ok(), e.GetMute().map(|m| m.as_bool()).unwrap_or(false)),
        None => (None, false),
    };
    let mut apps: Vec<AppAudio> = Vec::new();
    if let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) {
        if let Ok(sessions) = manager.GetSessionEnumerator() {
            for i in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control): Result<IAudioSessionControl, _> = sessions.GetSession(i) else { continue };
                let state = control.GetState().unwrap_or(AudioSessionStateExpired);
                if state == AudioSessionStateExpired {
                    continue;
                }
                let Ok(c2) = control.cast::<IAudioSessionControl2>() else { continue };
                let pid = c2.GetProcessId().unwrap_or(0);
                let (key, name, icon) = session_app(&c2, pid);
                let Ok(vol) = control.cast::<ISimpleAudioVolume>() else { continue };
                let level = vol.GetMasterVolume().unwrap_or(1.0);
                let mute = vol.GetMute().map(|m| m.as_bool()).unwrap_or(false);
                let peak = control.cast::<IAudioMeterInformation>().ok().and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.0);
                let active = state == AudioSessionStateActive;
                match apps.iter_mut().find(|a| a.key == key) {
                    Some(a) => {
                        if pid != 0 && !a.pids.contains(&pid) {
                            a.pids.push(pid);
                        }
                        a.volume = a.volume.max(level);
                        a.muted &= mute;
                        a.active |= active;
                        a.peak = a.peak.max(peak);
                    }
                    None => apps.push(AppAudio {
                        key,
                        name,
                        icon,
                        pids: if pid != 0 { vec![pid] } else { Vec::new() },
                        volume: level,
                        muted: mute,
                        active,
                        peak,
                        routed_to: None,
                    }),
                }
            }
        }
    }
    if full {
        for a in apps.iter_mut() {
            if let Some(pid) = a.pids.first() {
                a.routed_to = persisted_output(*pid);
            }
        }
    }
    // Playing now first, then by name; System sounds last.
    apps.sort_by(|a, b| {
        (a.key == "system").cmp(&(b.key == "system")).then(b.active.cmp(&a.active)).then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Some(DeviceView { id: id.to_string(), name, default: default_id.as_deref() == Some(id), volume, muted, apps })
}

/// Runs `f` on every session of app `key` on output `id`.
unsafe fn for_app_sessions(id: &str, key: &str, mut f: impl FnMut(&ISimpleAudioVolume)) {
    let Some(device) = device_by_id(id) else { return };
    let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return };
    let Ok(sessions) = manager.GetSessionEnumerator() else { return };
    for i in 0..sessions.GetCount().unwrap_or(0) {
        let Ok(control) = sessions.GetSession(i) else { continue };
        let Ok(c2) = control.cast::<IAudioSessionControl2>() else { continue };
        let pid = c2.GetProcessId().unwrap_or(0);
        if session_app(&c2, pid).0 != key {
            continue;
        }
        if let Ok(vol) = control.cast::<ISimpleAudioVolume>() {
            f(&vol);
        }
    }
}

// --- Play on another output -----------------------------------------------------
//
// Windows' own Settings (System › Sound › Volume mixer › an app's output)
// uses an interface Microsoft hasn't documented. EarTrumpet and others use
// it too. Its layout changed once (Windows 10 21H2), so both are tried; if
// neither is there, Play on says it can't, and nothing else is affected.

use windows::core::HSTRING;

#[interface("ab3d4648-e242-459f-b02f-541c70306324")]
unsafe trait IAudioPolicyConfigFactory: IUnknown {
    // IInspectable's three methods, then the factory's own.
    fn get_iids(&self) -> HRESULT;
    fn get_runtime_class_name(&self) -> HRESULT;
    fn get_trust_level(&self) -> HRESULT;
    fn u0(&self) -> HRESULT;
    fn u1(&self) -> HRESULT;
    fn u2(&self) -> HRESULT;
    fn u3(&self) -> HRESULT;
    fn u4(&self) -> HRESULT;
    fn u5(&self) -> HRESULT;
    fn u6(&self) -> HRESULT;
    fn u7(&self) -> HRESULT;
    fn u8(&self) -> HRESULT;
    fn u9(&self) -> HRESULT;
    fn u10(&self) -> HRESULT;
    fn u11(&self) -> HRESULT;
    fn u12(&self) -> HRESULT;
    fn u13(&self) -> HRESULT;
    fn u14(&self) -> HRESULT;
    fn u15(&self) -> HRESULT;
    fn u16(&self) -> HRESULT;
    fn u17(&self) -> HRESULT;
    fn u18(&self) -> HRESULT;
    fn SetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: i32, role: i32, device: *mut core::ffi::c_void) -> HRESULT;
    fn GetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: i32, role: i32, device: *mut *mut core::ffi::c_void) -> HRESULT;
    fn ClearAllPersistedApplicationDefaultEndpoints(&self) -> HRESULT;
}

#[interface("2a59116d-6c4f-45e0-a74f-707e3fef9258")]
unsafe trait IAudioPolicyConfigFactoryOld: IUnknown {
    // IInspectable's three methods, then the factory's own.
    fn get_iids(&self) -> HRESULT;
    fn get_runtime_class_name(&self) -> HRESULT;
    fn get_trust_level(&self) -> HRESULT;
    fn u0(&self) -> HRESULT;
    fn u1(&self) -> HRESULT;
    fn u2(&self) -> HRESULT;
    fn u3(&self) -> HRESULT;
    fn u4(&self) -> HRESULT;
    fn u5(&self) -> HRESULT;
    fn u6(&self) -> HRESULT;
    fn u7(&self) -> HRESULT;
    fn u8(&self) -> HRESULT;
    fn u9(&self) -> HRESULT;
    fn u10(&self) -> HRESULT;
    fn u11(&self) -> HRESULT;
    fn u12(&self) -> HRESULT;
    fn u13(&self) -> HRESULT;
    fn u14(&self) -> HRESULT;
    fn u15(&self) -> HRESULT;
    fn u16(&self) -> HRESULT;
    fn u17(&self) -> HRESULT;
    fn u18(&self) -> HRESULT;
    fn SetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: i32, role: i32, device: *mut core::ffi::c_void) -> HRESULT;
    fn GetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: i32, role: i32, device: *mut *mut core::ffi::c_void) -> HRESULT;
    fn ClearAllPersistedApplicationDefaultEndpoints(&self) -> HRESULT;
}

const POLICY_CLASS: &str = "Windows.Media.Internal.AudioPolicyConfig";
const MMDEVAPI: &str = "\\\\?\\SWD#MMDEVAPI#";
const RENDER_INTERFACE: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";

enum Policy {
    New(IAudioPolicyConfigFactory),
    Old(IAudioPolicyConfigFactoryOld),
}

unsafe fn policy() -> Option<Policy> {
    let class = HSTRING::from(POLICY_CLASS);
    if let Ok(f) = windows::Win32::System::WinRT::RoGetActivationFactory::<IAudioPolicyConfigFactory>(&class) {
        return Some(Policy::New(f));
    }
    windows::Win32::System::WinRT::RoGetActivationFactory::<IAudioPolicyConfigFactoryOld>(&class).ok().map(Policy::Old)
}

/// The raw handle inside an HSTRING (null for an empty one).
fn raw(h: &HSTRING) -> *mut core::ffi::c_void {
    unsafe { *(h as *const HSTRING as *const *mut core::ffi::c_void) }
}

unsafe fn play_on_now(pids: &[u32], device: Option<&str>) -> bool {
    let Some(p) = policy() else { return false };
    // An empty id puts the app back on the default output.
    let target = HSTRING::from(device.map(|d| format!("{MMDEVAPI}{d}{RENDER_INTERFACE}")).unwrap_or_default());
    let mut ok = !pids.is_empty();
    for pid in pids {
        for role in [eConsole, eMultimedia] {
            let hr = match &p {
                Policy::New(f) => f.SetPersistedDefaultAudioEndpoint(*pid, eRender.0, role.0, raw(&target)),
                Policy::Old(f) => f.SetPersistedDefaultAudioEndpoint(*pid, eRender.0, role.0, raw(&target)),
            };
            ok &= hr.is_ok();
        }
    }
    ok
}

/// The output an app was sent to (its device id), if it was.
unsafe fn persisted_output(pid: u32) -> Option<String> {
    let p = policy()?;
    let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
    let hr = match &p {
        Policy::New(f) => f.GetPersistedDefaultAudioEndpoint(pid, eRender.0, eMultimedia.0, &mut out),
        Policy::Old(f) => f.GetPersistedDefaultAudioEndpoint(pid, eRender.0, eMultimedia.0, &mut out),
    };
    if hr.is_err() || out.is_null() {
        return None;
    }
    let h: HSTRING = std::mem::transmute(out);
    let s = h.to_string();
    let id = s.strip_prefix(MMDEVAPI).unwrap_or(&s);
    let id = id.strip_suffix(RENDER_INTERFACE).unwrap_or(id);
    (!id.is_empty()).then(|| id.to_string())
}
