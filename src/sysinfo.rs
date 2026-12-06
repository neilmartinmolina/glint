// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! CPU, memory, disk and network use for the system widget.

use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Clone, Copy, Default, Debug)]
pub struct Stats {
    /// 0–100.
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disk_used: u64,
    pub disk_total: u64,
    /// Bytes per second.
    pub down: f64,
    pub up: f64,
}

/// Keeps the previous readings so rates and CPU use can be worked out.
#[derive(Default)]
pub struct Sampler {
    cpu_prev: Option<(u64, u64)>,
    net_prev: Option<(u64, u64, Instant)>,
    disk: (u64, u64),
    disk_checked: Option<Instant>,
    pub last: Stats,
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

impl Sampler {
    pub fn sample(&mut self) -> Stats {
        let mut s = self.last;
        unsafe {
            // CPU: busy share of the time since the last reading.
            let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
            if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
                let total = ft(kernel) + ft(user);
                let idle = ft(idle);
                if let Some((pt, pi)) = self.cpu_prev {
                    let dt = total.saturating_sub(pt);
                    let di = idle.saturating_sub(pi);
                    if dt > 0 {
                        s.cpu = (100.0 * (1.0 - di as f32 / dt as f32)).clamp(0.0, 100.0);
                    }
                }
                self.cpu_prev = Some((total, idle));
            }
            let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            if GlobalMemoryStatusEx(&mut m).is_ok() {
                s.mem_total = m.ullTotalPhys;
                s.mem_used = m.ullTotalPhys - m.ullAvailPhys;
            }
            // The system drive, every 30 seconds.
            if self.disk_checked.is_none_or(|t| t.elapsed().as_secs() >= 30) {
                let (mut free, mut total) = (0u64, 0u64);
                if GetDiskFreeSpaceExW(w!("C:\\"), None, Some(&mut total), Some(&mut free)).is_ok() {
                    self.disk = (total - free, total);
                }
                self.disk_checked = Some(Instant::now());
            }
            (s.disk_used, s.disk_total) = self.disk;
            // Network: bytes moved on adapters that are up, since last time.
            let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
            if GetIfTable2(&mut table).is_ok() && !table.is_null() {
                let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
                let (mut rx, mut tx) = (0u64, 0u64);
                for r in rows {
                    // Real adapters only: skip loopback (24) and filter/virtual layers.
                    if r.OperStatus == IfOperStatusUp && r.Type != 24 && r.InterfaceAndOperStatusFlags._bitfield & 1 != 0 {
                        rx += r.InOctets;
                        tx += r.OutOctets;
                    }
                }
                FreeMibTable(table.cast());
                let now = Instant::now();
                if let Some((prx, ptx, pt)) = self.net_prev {
                    let secs = now.duration_since(pt).as_secs_f64().max(0.001);
                    s.down = rx.saturating_sub(prx) as f64 / secs;
                    s.up = tx.saturating_sub(ptx) as f64 / secs;
                }
                self.net_prev = Some((rx, tx, now));
            }
        }
        self.last = s;
        s
    }
}

/// "1.2 GB", "340 MB".
pub fn bytes(b: u64) -> String {
    let gb = b as f64 / 1_073_741_824.0;
    if gb >= 100.0 {
        format!("{gb:.0} GB")
    } else if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{:.0} MB", b as f64 / 1_048_576.0)
    }
}

/// "2.4 MB/s", "120 KB/s".
pub fn rate(bps: f64) -> String {
    if bps >= 1_048_576.0 {
        format!("{:.1} MB/s", bps / 1_048_576.0)
    } else {
        format!("{:.0} KB/s", bps / 1024.0)
    }
}
