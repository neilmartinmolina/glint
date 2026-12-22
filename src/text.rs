// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Plain text logic with no Windows calls, so it can be tested anywhere:
//! ranking app names, spotting web addresses and paths, quoting arguments.

/// How well `name` (lowercase) matches what was typed (lowercase).
/// 0 means not at all.
pub fn score(name: &str, q: &str) -> i32 {
    if name == q {
        return 1000;
    }
    if name.starts_with(q) {
        return 900 - (name.len() as i32 - q.len() as i32).min(100);
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    // Several typed words: each must start some word of the name ("vis code").
    let typed: Vec<&str> = q.split_whitespace().collect();
    if typed.len() > 1 {
        return if typed.iter().all(|t| words.iter().any(|w| w.starts_with(t))) { 650 } else { 0 };
    }
    if words.iter().skip(1).any(|w| w.starts_with(q)) {
        return 700;
    }
    // Initials: "vsc" for Visual Studio Code.
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if q.len() >= 2 && initials.starts_with(q) {
        return 600;
    }
    if name.contains(q) {
        return 400;
    }
    // Letters in order with gaps ("pwsh" in "PowerShell"), only for 3+ letters.
    if q.chars().count() >= 3 {
        let mut chars = name.chars();
        if q.chars().all(|c| chars.by_ref().any(|n| n == c)) {
            return 150;
        }
    }
    0
}

/// Settings search: whether every typed word is in `hay` (any case), as a
/// word start, inside a word, a close relative ("taskbar" finds the dock),
/// or with one typo for words of four letters or more.
pub fn matches_all(hay: &str, q: &str) -> bool {
    const ALIKE: &[&[&str]] = &[
        &["taskbar", "dock", "bar"],
        &["volume", "sound", "audio"],
        &["colour", "color", "tint"],
        &["hide", "hidden", "show"],
        &["startup", "login", "sign"],
        &["look", "theme", "appearance", "style"],
        &["animation", "motion", "smooth", "animate"],
        &["keys", "shortcut", "hotkey", "keyboard"],
        &["music", "media", "playing", "song"],
        &["icons", "icon", "apps"],
    ];
    let hay = hay.to_lowercase();
    let words: Vec<&str> = hay.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let found = |t: &str| {
        hay.contains(t)
            || (t.chars().count() >= 4 && words.iter().any(|w| close(w, t)))
    };
    q.to_lowercase().split_whitespace().all(|t| {
        found(t) || ALIKE.iter().any(|g| g.iter().any(|a| a.starts_with(t) && t.len() >= 3) && g.iter().any(|a| found(a)))
    })
}

/// One letter wrong, missing, extra or two swapped (the word may go on:
/// "brigtness" finds "brightness", "clok" finds "clock").
fn close(word: &str, typed: &str) -> bool {
    let w: Vec<char> = word.chars().collect();
    let t: Vec<char> = typed.chars().collect();
    // Compare with the start of the word, the typed length give or take one.
    // A shorter piece only when it's the whole word (a letter typed extra).
    (t.len().saturating_sub(1)..=t.len() + 1)
        .any(|n| n <= w.len() && n > 0 && (n >= t.len() || n == w.len()) && within_one(&w[..n], &t))
}

fn within_one(a: &[char], b: &[char]) -> bool {
    if a == b {
        return true;
    }
    let (la, lb) = (a.len(), b.len());
    if la.abs_diff(lb) > 1 {
        return false;
    }
    let (mut i, mut j, mut edits) = (0, 0, 0);
    while i < la && j < lb {
        if a[i] == b[j] {
            i += 1;
            j += 1;
            continue;
        }
        edits += 1;
        if edits > 1 {
            return false;
        }
        if la == lb {
            // A swap of two letters counts as one.
            if i + 1 < la && a[i] == b[j + 1] && a[i + 1] == b[j] {
                i += 2;
                j += 2;
                continue;
            }
            i += 1;
            j += 1;
        } else if la > lb {
            i += 1;
        } else {
            j += 1;
        }
    }
    edits + (la - i) + (lb - j) <= 1
}

/// Typed text that looks like a web address, made into a full URL.
pub fn as_url(q: &str) -> Option<String> {
    if q.contains(char::is_whitespace) {
        return None;
    }
    let lower = q.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(q.replace('"', "%22"));
    }
    if lower.starts_with("localhost") {
        return Some(format!("http://{q}"));
    }
    let host = lower.split(['/', '?', '#']).next()?;
    let host = host.split(':').next()?;
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    if parts.len() == 4 && parts.iter().all(|p| p.parse::<u8>().is_ok()) {
        return Some(format!("http://{q}"));
    }
    let tld = parts.last()?;
    const FILE_ENDINGS: &[&str] = &[
        "exe", "msc", "cpl", "bat", "cmd", "ps1", "lnk", "txt", "dll", "sys", "ini", "log", "json", "toml", "rs",
        "cs", "py", "js", "ts", "md", "zip", "png", "jpg", "pdf", "docx", "xlsx",
    ];
    let looks_like_tld = (2..=24).contains(&tld.len()) && tld.chars().all(|c| c.is_ascii_alphabetic());
    if !looks_like_tld || FILE_ENDINGS.contains(tld) {
        return None;
    }
    Some(format!("https://{}", q.replace('"', "%22")))
}

pub fn is_path_like(q: &str) -> bool {
    let b = q.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        || q.starts_with("\\\\")
        || q.starts_with('~')
        || q.starts_with('%')
}

/// Quotes one command-line argument so Windows' usual parsing gives it back
/// exactly, trailing backslashes (`C:\`) included.
pub fn quote_arg(s: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in s.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(slashes));
                slashes = 0;
                out.push(c);
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

/// Encodes text for a URL query (search terms).
pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Days in a month (1–12).
pub fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap { 29 } else { 28 }
        }
    }
}

/// Day of the week, 0 = Monday … 6 = Sunday.
pub fn weekday(year: i32, month: u32, day: u32) -> u32 {
    // Sakamoto's method (0 = Sunday), shifted to Monday first.
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    let sunday_first = (y + y / 4 - y / 100 + y / 400 + T[(month - 1) as usize] + day as i32).rem_euclid(7);
    ((sunday_first + 6) % 7) as u32
}

/// Moves a (year, month) by `delta` months.
pub fn add_months(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) + delta;
    (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32)
}

/// The first number given for `key` anywhere in a JSON text (skipping
/// places where the same key holds something else, like a unit name).
pub fn json_number(json: &str, key: &str) -> Option<f64> {
    let pat = format!("\"{key}\":");
    let mut from = 0;
    while let Some(i) = json[from..].find(&pat) {
        let rest = json[from + i + pat.len()..].trim_start();
        let num: String = rest.chars().take_while(|c| c.is_ascii_digit() || matches!(c, '-' | '.' | 'e' | 'E' | '+')).collect();
        if let Ok(v) = num.parse::<f64>() {
            return Some(v);
        }
        from += i + pat.len();
    }
    None
}

/// The first array of numbers given for `key`.
pub fn json_numbers(json: &str, key: &str) -> Vec<f64> {
    let pat = format!("\"{key}\":");
    let mut from = 0;
    while let Some(i) = json[from..].find(&pat) {
        let rest = json[from + i + pat.len()..].trim_start();
        if let Some(body) = rest.strip_prefix('[') {
            let end = body.find(']').unwrap_or(body.len());
            return body[..end].split(',').filter_map(|v| v.trim().parse().ok()).collect();
        }
        from += i + pat.len();
    }
    Vec::new()
}

/// The first string given for `key`.
pub fn json_string(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":");
    let mut from = 0;
    while let Some(i) = json[from..].find(&pat) {
        let rest = json[from + i + pat.len()..].trim_start();
        if let Some(body) = rest.strip_prefix('"') {
            let mut out = String::new();
            let mut chars = body.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => return Some(out),
                    '\\' => match chars.next() {
                        Some('n') => out.push(' '),
                        Some('u') => {
                            let hex: String = chars.by_ref().take(4).collect();
                            if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                                out.push(ch);
                            }
                        }
                        Some(other) => out.push(other),
                        None => break,
                    },
                    _ => out.push(c),
                }
            }
            return None;
        }
        from += i + pat.len();
    }
    None
}

/// What a WMO weather code means, and which picture goes with it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sky {
    Clear,
    PartlyCloudy,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
}

pub fn weather_code(code: u32) -> (&'static str, Sky) {
    match code {
        0 => ("Clear", Sky::Clear),
        1 => ("Mainly clear", Sky::PartlyCloudy),
        2 => ("Partly cloudy", Sky::PartlyCloudy),
        3 => ("Cloudy", Sky::Cloudy),
        45 | 48 => ("Fog", Sky::Fog),
        51..=57 => ("Drizzle", Sky::Rain),
        61..=67 => ("Rain", Sky::Rain),
        71..=77 => ("Snow", Sky::Snow),
        80..=82 => ("Showers", Sky::Rain),
        85 | 86 => ("Snow showers", Sky::Snow),
        95..=99 => ("Thunderstorm", Sky::Storm),
        _ => ("\u{2014}", Sky::Cloudy),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_search() {
        let row = "Dock size How big the dock and its icons are";
        assert!(matches_all(row, "dock"));
        assert!(matches_all(row, "big icons"));
        assert!(matches_all(row, "taskbar"));
        assert!(matches_all("Brightness slider", "brigtness"));
        assert!(matches_all("Clock layout", "clokc"));
        assert!(matches_all("Colour from the album", "color"));
        assert!(!matches_all(row, "weather"));
        assert!(!matches_all("Clock", "zzz"));
        assert!(!matches_all("Put every widget back in the top-right corner", "colr"));
        assert!(matches_all("Colour", "colr"));
        assert!(matches_all("Smooth resizing", "animation"));
    }

    #[test]
    fn ranking() {
        assert!(score("notepad", "note") > score("onenote", "note"));
        assert!(score("visual studio code", "vsc") > 0);
        assert!(score("visual studio code", "vis code") > 0);
        assert!(score("windows powershell", "power") > score("windows powershell", "wpl"));
        assert_eq!(score("calculator", "xyz"), 0);
        assert!(score("powershell", "pwsh") > 0);
        assert_eq!(score("dungaw", "dungaw"), 1000);
    }

    #[test]
    fn urls() {
        assert_eq!(as_url("github.com").as_deref(), Some("https://github.com"));
        assert_eq!(as_url("dungaw.co/docs").as_deref(), Some("https://dungaw.co/docs"));
        assert_eq!(as_url("http://x.test").as_deref(), Some("http://x.test"));
        assert_eq!(as_url("localhost:3000").as_deref(), Some("http://localhost:3000"));
        assert_eq!(as_url("192.168.1.1").as_deref(), Some("http://192.168.1.1"));
        assert_eq!(as_url("notepad.exe"), None);
        assert_eq!(as_url("main.rs"), None);
        assert_eq!(as_url("hello world"), None);
        assert_eq!(as_url("pane"), None);
    }

    #[test]
    fn path_detection() {
        assert!(is_path_like(r"C:\Users"));
        assert!(is_path_like("~/Downloads"));
        assert!(is_path_like("%APPDATA%"));
        assert!(!is_path_like("chrome"));
    }

    #[test]
    fn quoting_follows_windows_rules() {
        assert_eq!(quote_arg(r"C:\"), r#""C:\\""#);
        assert_eq!(quote_arg(r"C:\Users\me"), r#""C:\Users\me""#);
        assert_eq!(quote_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote_arg("https://example.com/?q=a b"), "\"https://example.com/?q=a b\"");
    }

    #[test]
    fn calendar_math() {
        assert_eq!(weekday(2026, 12, 7), 0); // a Monday
        assert_eq!(weekday(2026, 12, 6), 6); // a Sunday
        assert_eq!(weekday(2000, 1, 1), 5); // a Saturday
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2100, 2), 28);
        assert_eq!(add_months(2026, 12, 1), (2027, 1));
        assert_eq!(add_months(2026, 1, -1), (2025, 12));
    }

    #[test]
    fn reads_open_meteo_json() {
        let j = r#"{"current_units":{"temperature_2m":"°C","weather_code":"wmo code"},"current":{"time":"2026-12-06T12:00","temperature_2m":30.4,"weather_code":3},"daily":{"weather_code":[3,61,95],"temperature_2m_max":[31.2,30.0,29.5],"temperature_2m_min":[25.1,24.9,24.0]}}"#;
        assert_eq!(json_number(j, "temperature_2m"), Some(30.4));
        assert_eq!(json_number(j, "weather_code"), Some(3.0));
        assert_eq!(json_numbers(j, "weather_code"), vec![3.0, 61.0, 95.0]);
        assert_eq!(json_numbers(j, "temperature_2m_min").len(), 3);
        let g = r#"{"results":[{"id":1,"name":"Cebu City","latitude":10.31672,"longitude":123.89071,"country":"Philippines","admin1":"Central Visayas"}]}"#;
        assert_eq!(json_string(g, "name").as_deref(), Some("Cebu City"));
        assert_eq!(json_number(g, "longitude"), Some(123.89071));
        assert_eq!(weather_code(95).1, Sky::Storm);
    }

    #[test]
    fn encodes_search_terms() {
        assert_eq!(url_encode("rust & win32"), "rust+%26+win32");
        assert_eq!(url_encode("café"), "caf%C3%A9");
    }
}
