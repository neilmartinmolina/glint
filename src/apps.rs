// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! The list of installed apps, as the Start menu sees it (shell:AppsFolder),
//! so desktop programs and Store apps (Settings, Calculator…) both show up.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{Result, HSTRING};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IBindCtx, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};

use crate::{text, util};

#[derive(Clone, Debug)]
pub struct App {
    pub name: String,
    lower: String,
    /// `shell:AppsFolder\<id>`: opens desktop and Store apps alike.
    pub target: String,
}

struct Index {
    apps: Vec<App>,
    built: Option<Instant>,
}

static INDEX: Mutex<Index> = Mutex::new(Index { apps: Vec::new(), built: None });
static BUSY: AtomicBool = AtomicBool::new(false);

/// Rebuilds the list on a background thread, unless it's fresh (5 minutes)
/// or already being rebuilt.
pub fn refresh_if_stale() {
    let fresh = INDEX
        .lock()
        .map(|i| i.built.is_some_and(|t| t.elapsed() < Duration::from_secs(300)))
        .unwrap_or(false);
    if !fresh {
        refresh();
    }
}

pub fn refresh() {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let started = Instant::now();
        let result = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let r = enumerate();
            CoUninitialize();
            r
        };
        match result {
            Ok(apps) => {
                util::log(&format!("indexed {} apps in {} ms", apps.len(), started.elapsed().as_millis()));
                if let Ok(mut i) = INDEX.lock() {
                    i.apps = apps;
                    i.built = Some(Instant::now());
                }
            }
            Err(e) => util::log(&format!("couldn't list apps: {e}")),
        }
        BUSY.store(false, Ordering::SeqCst);
        util::trim_memory();
    });
}

unsafe fn enumerate() -> Result<Vec<App>> {
    let folder: IShellItem =
        SHCreateItemFromParsingName(&HSTRING::from("shell:AppsFolder"), None::<&IBindCtx>)?;
    let items: IEnumShellItems = folder.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)?;
    let mut apps: Vec<App> = Vec::new();
    loop {
        let mut batch: [Option<IShellItem>; 32] = Default::default();
        let mut fetched = 0u32;
        let hr = items.Next(&mut batch, Some(&mut fetched));
        if hr.is_err() || fetched == 0 {
            break;
        }
        for item in batch.iter().take(fetched as usize).flatten() {
            let (Some(name), Some(id)) = (display(item, true), display(item, false)) else { continue };
            let lower = name.to_lowercase();
            let id_lower = id.to_lowercase();
            // Uninstallers and help files aren't things people launch.
            // Web links pinned to Start aren't apps.
            if name.is_empty()
                || id_lower.starts_with("http:")
                || id_lower.starts_with("https:")
                || lower.contains("uninstall")
                || [".chm", ".txt", ".rtf", ".pdf", ".htm", ".html"].iter().any(|e| id_lower.ends_with(e))
            {
                continue;
            }
            if apps.iter().any(|a| a.lower == lower) {
                continue;
            }
            apps.push(App { name, lower, target: format!(r"shell:AppsFolder\{id}") });
        }
        if fetched < batch.len() as u32 {
            break;
        }
    }
    apps.sort_by(|a, b| a.lower.cmp(&b.lower));
    Ok(apps)
}

unsafe fn display(item: &IShellItem, normal: bool) -> Option<String> {
    let kind = if normal { SIGDN_NORMALDISPLAY } else { SIGDN_PARENTRELATIVEPARSING };
    let p = item.GetDisplayName(kind).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// The best matches for `query`, best first, with their scores.
pub fn search(query: &str, limit: usize) -> Vec<(i32, App)> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let Ok(index) = INDEX.lock() else { return Vec::new() };
    let mut hits: Vec<(i32, &App)> = index
        .apps
        .iter()
        .filter_map(|a| {
            let s = text::score(&a.lower, &q);
            (s > 0).then_some((s, a))
        })
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.len().cmp(&b.1.name.len())));
    hits.into_iter().take(limit).map(|(s, a)| (s, a.clone())).collect()
}
