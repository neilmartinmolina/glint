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
    /// The id after `shell:AppsFolder\`, lowercase.
    pub id: String,
    /// The program the entry starts, lowercase, when it's a desktop program.
    pub exe: Option<String>,
}

struct Index {
    apps: Vec<App>,
    built: Option<Instant>,
}

static INDEX: Mutex<Index> = Mutex::new(Index { apps: Vec::new(), built: None });
static BUSY: AtomicBool = AtomicBool::new(false);
/// Called (on the indexing thread) when the list is first ready.
static ON_FIRST: Mutex<Option<fn()>> = Mutex::new(None);

pub fn on_first_ready(f: fn()) {
    if let Ok(mut g) = ON_FIRST.lock() {
        *g = Some(f);
    }
}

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
                let first = !ready();
                if let Ok(mut i) = INDEX.lock() {
                    i.apps = apps;
                    i.built = Some(Instant::now());
                }
                if first {
                    if let Some(f) = ON_FIRST.lock().ok().and_then(|f| *f) {
                        f();
                    }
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
            let exe = target_exe(item, &id);
            apps.push(App { name, lower, target: format!(r"shell:AppsFolder\{id}"), id: id_lower, exe });
        }
        if fetched < batch.len() as u32 {
            break;
        }
    }
    apps.sort_by(|a, b| a.lower.cmp(&b.lower));
    Ok(apps)
}

/// The program behind an apps-folder entry: the shortcut's target, or the
/// path in its id ("{known folder}\\Steam\\steam.exe").
unsafe fn target_exe(item: &IShellItem, id: &str) -> Option<String> {
    use windows::core::{Interface, GUID};
    use windows::Win32::Storage::EnhancedStorage::PKEY_Link_TargetParsingPath;
    use windows::Win32::UI::Shell::{IShellItem2, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    let from_link = item.cast::<IShellItem2>().ok().and_then(|i2| {
        let p = i2.GetString(&PKEY_Link_TargetParsingPath).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    });
    let path = from_link.filter(|s| !s.is_empty()).or_else(|| {
        if id.len() > 2 && id.as_bytes().get(1) == Some(&b':') {
            return Some(id.to_string());
        }
        let rest = id.strip_prefix('{')?;
        let (guid, tail) = rest.split_once("}\\")?;
        let g = GUID::try_from(guid).ok()?;
        let base = SHGetKnownFolderPath(&g, KF_FLAG_DEFAULT, None).ok()?;
        let b = base.to_string().ok();
        CoTaskMemFree(Some(base.0 as *const _));
        Some(format!("{}\\{tail}", b?))
    })?;
    let lower = path.to_lowercase();
    lower.ends_with(".exe").then_some(lower)
}

/// A version folder like "app-1.0.9024" or "1.2.3": apps that update
/// themselves move their program into a new one each time.
fn is_version_dir(name: &str) -> bool {
    let n = name.strip_prefix("app-").unwrap_or(name);
    let n = n.trim_start_matches('v');
    n.contains('.') && n.chars().all(|c| c.is_ascii_digit() || c == '.') && n.starts_with(|c: char| c.is_ascii_digit())
}

/// The Start menu entry with this app id (any case).
pub fn by_id(id: &str) -> Option<App> {
    let id = id.to_lowercase();
    INDEX.lock().ok()?.apps.iter().find(|a| a.id == id).cloned()
}

/// The Start menu entry that starts this program, and whether the match goes
/// through an updater (the entry starts e.g. Discord\\Update.exe while the
/// window comes from Discord\\app-1.0.9\\Discord.exe): such apps are
/// pinned by their entry, since the program's own path changes every update.
pub fn for_exe(exe: &str) -> Option<(App, bool)> {
    let exe = exe.to_lowercase();
    let index = INDEX.lock().ok()?;
    if let Some(a) = index.apps.iter().find(|a| a.exe.as_deref() == Some(exe.as_str())) {
        return Some((a.clone(), false));
    }
    // Discord\\app-1.0.9\\Discord.exe: the folder above the version folder.
    let p = std::path::Path::new(&exe);
    let ver = p.ancestors().skip(1).find(|d| d.file_name().is_some_and(|n| is_version_dir(&n.to_string_lossy())))?;
    let root = ver.parent()?.to_string_lossy().into_owned();
    if root.matches('\\').count() < 2 {
        return None;
    }
    let stem = p.file_stem()?.to_string_lossy().into_owned();
    index
        .apps
        .iter()
        .filter(|a| a.exe.as_deref().is_some_and(|e| std::path::Path::new(e).parent().is_some_and(|d| d.to_string_lossy() == root)))
        // Prefer the entry named like the program ("Discord" for Discord.exe).
        .max_by_key(|a| a.lower.contains(&stem))
        .map(|a| (a.clone(), true))
}

/// Whether the index has been built at least once.
pub fn ready() -> bool {
    INDEX.lock().map(|i| i.built.is_some()).unwrap_or(false)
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
