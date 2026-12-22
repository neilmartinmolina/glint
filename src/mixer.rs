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
}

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
            while let Ok(job) = rx.recv() {
                run(job);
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
