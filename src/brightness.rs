// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Screen brightness for quick settings: a laptop's own screen through WMI,
//! or an external monitor through DDC/CI. Both are slow (a monitor can take
//! a tenth of a second per call), so one worker thread does all of it and
//! only ever applies the latest value asked for.

use std::sync::atomic::{AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

use windows::core::{w, BSTR};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, SetMonitorBrightness, PHYSICAL_MONITOR,
};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, EOAC_NONE,
    RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_GENERIC_FLAG_TYPE, WBEM_INFINITE,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::util;

/// Not read yet.
const UNKNOWN: i32 = -2;
/// Neither WMI nor DDC/CI works on this screen: no slider.
const NONE: i32 = -1;

static LEVEL: AtomicI32 = AtomicI32::new(UNKNOWN);
/// The level asked for and not applied yet (-1: none).
static WANT: AtomicI32 = AtomicI32::new(-1);
static TARGET: AtomicIsize = AtomicIsize::new(0);
static TARGET_MSG: AtomicU32 = AtomicU32::new(0);
static WORKER: OnceLock<Mutex<Sender<()>>> = OnceLock::new();

/// The brightness, 0–100, if Glint can change it.
pub fn level() -> Option<u8> {
    let l = LEVEL.load(Ordering::Relaxed);
    (l >= 0).then_some(l as u8)
}

/// Whether a slider makes sense: it works, or it hasn't been checked yet.
pub fn maybe_supported() -> bool {
    LEVEL.load(Ordering::Relaxed) != NONE
}

/// Reads the brightness again (in the background); `hwnd` gets `msg` when
/// it's known.
pub fn refresh(hwnd: HWND, msg: u32) {
    TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
    TARGET_MSG.store(msg, Ordering::Relaxed);
    wake();
}

/// Sets the brightness (0–100). Shown at once; applied in the background.
pub fn set(percent: u8) {
    let p = percent.min(100) as i32;
    WANT.store(p, Ordering::Relaxed);
    if LEVEL.load(Ordering::Relaxed) >= 0 {
        LEVEL.store(p, Ordering::Relaxed);
    }
    wake();
}

fn wake() {
    let tx = WORKER.get_or_init(|| {
        let (tx, rx) = channel::<()>();
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut way: Option<Way> = None;
            while rx.recv().is_ok() {
                // Several moves of the slider: only the last one counts.
                while rx.try_recv().is_ok() {}
                if way.is_none() {
                    way = Way::find();
                    if way.is_none() {
                        LEVEL.store(NONE, Ordering::Relaxed);
                        util::log("brightness: no way to set it on this screen");
                    }
                }
                let Some(w) = &way else {
                    post();
                    continue;
                };
                let want = WANT.swap(-1, Ordering::Relaxed);
                if want >= 0 {
                    w.set(want as u8);
                }
                if let Some(l) = w.get() {
                    // A newer value may be waiting: don't jump back.
                    if WANT.load(Ordering::Relaxed) < 0 {
                        LEVEL.store(l as i32, Ordering::Relaxed);
                    }
                }
                post();
            }
        });
        Mutex::new(tx)
    });
    if let Ok(tx) = tx.lock() {
        let _ = tx.send(());
    }
}

fn post() {
    let h = TARGET.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), TARGET_MSG.load(Ordering::Relaxed), WPARAM(0), LPARAM(0));
        }
    }
}

enum Way {
    Wmi(IWbemServices),
    Ddc,
}

impl Way {
    fn find() -> Option<Way> {
        if let Some(svc) = wmi_connect() {
            if wmi_get(&svc).is_some() {
                return Some(Way::Wmi(svc));
            }
        }
        ddc_get().map(|_| Way::Ddc)
    }

    fn get(&self) -> Option<u8> {
        match self {
            Way::Wmi(svc) => wmi_get(svc),
            Way::Ddc => ddc_get(),
        }
    }

    fn set(&self, p: u8) {
        let ok = match self {
            // Some laptops' WMI reads but won't set: try DDC/CI too.
            Way::Wmi(svc) => wmi_set(svc, p).is_some() || ddc_set(p),
            Way::Ddc => ddc_set(p),
        };
        if !ok {
            static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !LOGGED.swap(true, Ordering::Relaxed) {
                util::log(&format!("brightness: couldn't set {p}%"));
            }
        }
    }
}

// --- Laptop screens: WMI ------------------------------------------------------

fn wmi_connect() -> Option<IWbemServices> {
    unsafe {
        let loc: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
        let empty = BSTR::new();
        let svc = loc.ConnectServer(&BSTR::from("ROOT\\WMI"), &empty, &empty, &empty, 0, &empty, None).ok()?;
        CoSetProxyBlanket(&svc, RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, None, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE).ok()?;
        Some(svc)
    }
}

fn wmi_first(svc: &IWbemServices, query: &str) -> Option<IWbemClassObject> {
    unsafe {
        let flags = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
        let list = svc.ExecQuery(&BSTR::from("WQL"), &BSTR::from(query), flags, None).ok()?;
        let mut objs = [None];
        let mut n = 0u32;
        let _ = list.Next(WBEM_INFINITE, &mut objs, &mut n);
        if n == 0 {
            return None;
        }
        objs[0].take()
    }
}

fn wmi_get(svc: &IWbemServices) -> Option<u8> {
    let obj = wmi_first(svc, "SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active=TRUE")?;
    let mut v = VARIANT::default();
    unsafe { obj.Get(w!("CurrentBrightness"), 0, &mut v, None, None).ok()? };
    u32::try_from(&v).ok().map(|b| b.min(100) as u8)
}

fn wmi_set(svc: &IWbemServices, p: u8) -> Option<()> {
    // Each step logs where it failed, so a screen that refuses is findable.
    let fail = |step: &str, e: windows::core::Error| {
        util::log(&format!("brightness: WMI {step} failed: {e}"));
    };
    let Some(inst) = wmi_first(svc, "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active=TRUE") else {
        util::log("brightness: WMI has no brightness methods for this screen");
        return None;
    };
    let mut path = VARIANT::default();
    unsafe {
        inst.Get(w!("__PATH"), 0, &mut path, None, None).map_err(|e| fail("path", e)).ok()?;
        let path = BSTR::try_from(&path).ok()?;
        let mut class: Option<IWbemClassObject> = None;
        svc.GetObject(&BSTR::from("WmiMonitorBrightnessMethods"), WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut class), None)
            .map_err(|e| fail("class", e))
            .ok()?;
        let mut sig: Option<IWbemClassObject> = None;
        class?.GetMethod(w!("WmiSetBrightness"), 0, &mut sig, std::ptr::null_mut()).map_err(|e| fail("method", e)).ok()?;
        let args = sig?.SpawnInstance(0).map_err(|e| fail("arguments", e)).ok()?;
        // WMI passes uint32 as a signed 32-bit VARIANT (VT_I4), and uint8 as VT_UI1.
        args.Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0).map_err(|e| fail("timeout", e)).ok()?;
        args.Put(w!("Brightness"), 0, &VARIANT::from(p), 0).map_err(|e| fail("level", e)).ok()?;
        svc.ExecMethod(&path, &BSTR::from("WmiSetBrightness"), WBEM_GENERIC_FLAG_TYPE(0), None, &args, None, None)
            .map_err(|e| fail("call", e))
            .ok()?;
    }
    Some(())
}

// --- External monitors: DDC/CI ----------------------------------------------

/// Runs `f` on the main screen's first physical monitor.
fn with_monitor<R>(f: impl FnOnce(PHYSICAL_MONITOR) -> Option<R>) -> Option<R> {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut n = 0u32;
        GetNumberOfPhysicalMonitorsFromHMONITOR(mon, &mut n).ok()?;
        if n == 0 {
            return None;
        }
        let mut list = vec![PHYSICAL_MONITOR::default(); n as usize];
        GetPhysicalMonitorsFromHMONITOR(mon, &mut list).ok()?;
        let r = f(list[0]);
        let _ = DestroyPhysicalMonitors(&list);
        r
    }
}

fn ddc_get() -> Option<u8> {
    with_monitor(|m| unsafe {
        let (mut lo, mut cur, mut hi) = (0u32, 0u32, 0u32);
        if GetMonitorBrightness(m.hPhysicalMonitor, &mut lo, &mut cur, &mut hi) == 0 || hi <= lo {
            return None;
        }
        Some(((cur.saturating_sub(lo)) * 100 / (hi - lo)).min(100) as u8)
    })
}

fn ddc_set(p: u8) -> bool {
    with_monitor(|m| unsafe {
        let (mut lo, mut cur, mut hi) = (0u32, 0u32, 0u32);
        if GetMonitorBrightness(m.hPhysicalMonitor, &mut lo, &mut cur, &mut hi) == 0 || hi <= lo {
            return None;
        }
        let v = lo + (hi - lo) * p as u32 / 100;
        (SetMonitorBrightness(m.hPhysicalMonitor, v) != 0).then_some(())
    })
    .is_some()
}
