// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Recents for the start menu: what you last opened from Glint's search
//! (apps, folders, files, sites), topped up with the files Windows lists as
//! recently used. Glint's own list lives in %APPDATA%\Glint\recents.txt.

use std::path::{Path, PathBuf};

use crate::search::{Act, Item};
use crate::util;

const KEEP: usize = 12;

fn file() -> PathBuf {
    util::data_dir().join("recents.txt")
}

fn encode(act: &Act) -> Option<(&'static str, String)> {
    Some(match act {
        Act::App(t) => ("app", t.clone()),
        Act::Folder(p) => ("folder", p.to_string_lossy().into_owned()),
        Act::File(p) => ("file", p.to_string_lossy().into_owned()),
        Act::Url(u) => ("url", u.clone()),
        _ => return None,
    })
}

fn decode(kind: &str, value: &str) -> Option<Act> {
    Some(match kind {
        "app" => Act::App(value.to_string()),
        "folder" => Act::Folder(PathBuf::from(value)),
        "file" => Act::File(PathBuf::from(value)),
        "url" => Act::Url(value.to_string()),
        _ => return None,
    })
}

/// (kind, label, value, icon) lines, newest first.
fn read() -> Vec<(String, String, String, String)> {
    std::fs::read_to_string(file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            Some((p.next()?.to_string(), p.next()?.to_string(), p.next()?.to_string(), p.next().unwrap_or("").to_string()))
        })
        .collect()
}

/// Remembers something opened from search.
pub fn add(item: &Item) {
    let Some((kind, value)) = encode(&item.act) else { return };
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    let mut list = read();
    list.retain(|(k, _, v, _)| !(k == kind && v.eq_ignore_ascii_case(&value)));
    list.insert(0, (kind.to_string(), clean(&item.label), clean(&value), clean(item.icon.as_deref().unwrap_or(""))));
    list.truncate(KEEP);
    let text: String = list.iter().map(|(k, l, v, i)| format!("{k}\t{l}\t{v}\t{i}\n")).collect();
    let _ = std::fs::write(file(), text);
}

/// Forgets everything (Settings).
pub fn clear() {
    let _ = std::fs::remove_file(file());
}

/// Up to `n` recents, newest first: Glint's own, then Windows' recent files.
pub fn list(n: usize) -> Vec<Item> {
    let mut items: Vec<Item> = read()
        .into_iter()
        .filter_map(|(k, label, value, icon)| {
            let act = decode(&k, &value)?;
            // Skip files and folders that are gone.
            if let Act::File(p) | Act::Folder(p) = &act {
                if !p.exists() {
                    return None;
                }
            }
            Some(Item { label, kind: "Recent", act, completion: None, icon: (!icon.is_empty()).then_some(icon) })
        })
        .take(n)
        .collect();
    if items.len() < n {
        for path in windows_recent(n - items.len() + 4) {
            if items.len() >= n {
                break;
            }
            let label = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if label.is_empty() || items.iter().any(|i| i.label.eq_ignore_ascii_case(&label)) {
                continue;
            }
            items.push(Item {
                label,
                kind: "Recent",
                icon: Some(path.to_string_lossy().into_owned()),
                act: Act::File(path),
                completion: None,
            });
        }
    }
    items
}

/// The shortcuts in Windows' Recent folder, newest first.
fn windows_recent(n: usize) -> Vec<PathBuf> {
    let Some(appdata) = std::env::var_os("APPDATA") else { return Vec::new() };
    let dir = Path::new(&appdata).join(r"Microsoft\Windows\Recent");
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
                .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
                .collect()
        })
        .unwrap_or_default();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().take(n).map(|(_, p)| p).collect()
}

/// Recent files that open in `exe` (lowercase path), newest first, as their
/// shortcuts in Windows' Recent folder: what a taskbar jump list shows.
/// Folders count for File Explorer.
pub fn for_program(exe: &str, n: usize) -> Vec<(String, PathBuf)> {
    let explorer = exe.ends_with("\\explorer.exe");
    let mut assoc: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for lnk in windows_recent(150) {
        let Some(stem) = lnk.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        let ext = Path::new(&stem).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase()));
        let mine = match ext {
            None => explorer,
            Some(ext) => assoc.entry(ext.clone()).or_insert_with(|| handler(&ext)).as_deref() == Some(exe),
        };
        if mine {
            out.push((stem, lnk));
            if out.len() >= n {
                break;
            }
        }
    }
    out
}

/// The program that opens files of this type, lowercase.
fn handler(ext: &str) -> Option<String> {
    use windows::core::{HSTRING, PCWSTR, PWSTR};
    use windows::Win32::UI::Shell::{AssocQueryStringW, ASSOCF_NONE, ASSOCSTR_EXECUTABLE};
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_EXECUTABLE, &HSTRING::from(ext), PCWSTR::null(), Some(PWSTR(buf.as_mut_ptr())), &mut len)
            .ok()
            .ok()?;
    }
    let s = crate::util::from_wide(&buf).to_lowercase();
    (!s.is_empty()).then_some(s)
}
