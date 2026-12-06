// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! Weather for the desktop widget, from Open-Meteo (free, no account).
//! A background thread looks the city up once, then fetches the forecast
//! every 30 minutes or when the city or units change.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::{text, util};

#[derive(Clone, Debug, Default)]
pub struct Day {
    pub code: u32,
    pub high: f64,
    pub low: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Weather {
    /// The place as Open-Meteo names it.
    pub place: String,
    pub temp: f64,
    pub code: u32,
    /// Today first.
    pub days: Vec<Day>,
}

#[derive(Clone, Debug)]
pub enum State {
    /// No city set yet.
    NoCity,
    Loading,
    Ready(Weather),
    Failed(String),
}

struct Wanted {
    city: String,
    fahrenheit: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static WANTED: Mutex<Option<Wanted>> = Mutex::new(None);
static STARTED: Mutex<bool> = Mutex::new(false);

pub fn state() -> State {
    STATE.lock().ok().and_then(|s| s.clone()).unwrap_or(State::NoCity)
}

/// Sets the city and units; starts the fetcher the first time. `notify`
/// gets `msg` whenever the weather changes.
pub fn configure(city: &str, fahrenheit: bool, notify: HWND, msg: u32) {
    if let Ok(mut w) = WANTED.lock() {
        *w = Some(Wanted { city: city.trim().to_string(), fahrenheit });
    }
    let Ok(mut started) = STARTED.lock() else { return };
    if *started {
        return;
    }
    *started = true;
    let target = notify.0 as isize;
    std::thread::spawn(move || run(target, msg));
}

fn set(s: State, target: isize, msg: u32) {
    if let Ok(mut slot) = STATE.lock() {
        *slot = Some(s);
    }
    unsafe {
        let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

fn run(target: isize, msg: u32) {
    let mut fetched_for = (String::new(), false);
    let mut place: Option<(String, f64, f64)> = None;
    let mut last: Option<Instant> = None;
    loop {
        let (city, fahrenheit) = WANTED
            .lock()
            .ok()
            .and_then(|w| w.as_ref().map(|w| (w.city.clone(), w.fahrenheit)))
            .unwrap_or_default();
        let changed = (city.clone(), fahrenheit) != fetched_for;
        let stale = last.is_none_or(|t| t.elapsed() > Duration::from_secs(30 * 60));
        if city.is_empty() {
            if changed {
                set(State::NoCity, target, msg);
                fetched_for = (city, fahrenheit);
            }
        } else if changed || stale {
            if changed {
                set(State::Loading, target, msg);
                if fetched_for.0 != city {
                    place = None;
                }
            }
            if place.is_none() {
                place = find_city(&city);
            }
            match &place {
                None => set(State::Failed(format!("Couldn't find \u{201C}{city}\u{201D}")), target, msg),
                Some((name, lat, lon)) => match forecast(*lat, *lon, fahrenheit) {
                    Some(mut w) => {
                        w.place = name.clone();
                        set(State::Ready(w), target, msg);
                    }
                    None => set(State::Failed("Weather unavailable \u{2014} retrying".into()), target, msg),
                },
            }
            fetched_for = (city, fahrenheit);
            last = Some(Instant::now());
            // On failure, try again in 5 minutes rather than 30.
            if !matches!(state(), State::Ready(_)) {
                last = Some(Instant::now() - Duration::from_secs(25 * 60));
            }
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}

/// (name, latitude, longitude) for a typed city, e.g. "Cebu City, Philippines".
fn find_city(city: &str) -> Option<(String, f64, f64)> {
    // The geocoder matches a place name; a country after a comma narrows it.
    let mut parts = city.split(',').map(str::trim);
    let name = parts.next().unwrap_or(city);
    let country = parts.next_back().filter(|c| !c.is_empty());
    let body = get("geocoding-api.open-meteo.com", &format!("/v1/search?count=10&language=en&format=json&name={}", util::url_encode(name)))?;
    // Pick the first result in the asked-for country, if one was given.
    let results = body.split("{\"id\":").skip(1);
    let mut first = None;
    for r in results {
        let lat = text::json_number(r, "latitude");
        let lon = text::json_number(r, "longitude");
        let n = text::json_string(r, "name");
        let c = text::json_string(r, "country").unwrap_or_default();
        if let (Some(lat), Some(lon), Some(n)) = (lat, lon, n) {
            let entry = (n, lat, lon);
            match country {
                Some(want) if c.to_lowercase().contains(&want.to_lowercase()) => return Some(entry),
                _ => {
                    if first.is_none() {
                        first = Some(entry);
                    }
                }
            }
        }
    }
    first
}

fn forecast(lat: f64, lon: f64, fahrenheit: bool) -> Option<Weather> {
    let unit = if fahrenheit { "&temperature_unit=fahrenheit" } else { "" };
    let path = format!(
        "/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,weather_code&daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=5{unit}"
    );
    let body = get("api.open-meteo.com", &path)?;
    let current = body.split("\"current\":").nth(1).unwrap_or(&body);
    let temp = text::json_number(current, "temperature_2m")?;
    let code = text::json_number(current, "weather_code").unwrap_or(0.0) as u32;
    let daily = body.split("\"daily\":").nth(1).unwrap_or("");
    let codes = text::json_numbers(daily, "weather_code");
    let highs = text::json_numbers(daily, "temperature_2m_max");
    let lows = text::json_numbers(daily, "temperature_2m_min");
    let days = codes
        .iter()
        .zip(&highs)
        .zip(&lows)
        .map(|((c, h), l)| Day { code: *c as u32, high: *h, low: *l })
        .collect();
    let _ = fahrenheit;
    Some(Weather { place: String::new(), temp, code, days })
}

/// A small HTTPS GET with Windows' own HTTP stack. Returns the body.
fn get(host: &str, path: &str) -> Option<String> {
    unsafe {
        let session = WinHttpOpen(
            &HSTRING::from("Glint"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session, 5000, 5000, 8000, 8000);
        let connect = WinHttpConnect(session, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0);
        let mut out = None;
        if !connect.is_null() {
            let request = WinHttpOpenRequest(
                connect,
                &HSTRING::from("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            );
            if !request.is_null() {
                if WinHttpSendRequest(request, None, None, 0, 0, 0).is_ok() && WinHttpReceiveResponse(request, std::ptr::null_mut()).is_ok() {
                    let mut body = Vec::new();
                    loop {
                        let mut avail = 0u32;
                        if WinHttpQueryDataAvailable(request, &mut avail).is_err() || avail == 0 {
                            break;
                        }
                        let mut chunk = vec![0u8; avail as usize];
                        let mut read = 0u32;
                        if WinHttpReadData(request, chunk.as_mut_ptr().cast(), avail, &mut read).is_err() {
                            break;
                        }
                        body.extend_from_slice(&chunk[..read as usize]);
                        if body.len() > 1 << 20 {
                            break;
                        }
                    }
                    out = Some(String::from_utf8_lossy(&body).into_owned());
                }
                let _ = WinHttpCloseHandle(request);
            }
            let _ = WinHttpCloseHandle(connect);
        }
        let _ = WinHttpCloseHandle(session);
        if out.is_none() {
            util::log(&format!("weather: couldn't reach {host}"));
        }
        out
    }
}
