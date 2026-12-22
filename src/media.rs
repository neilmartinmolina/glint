// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! What's playing, from Windows' media sessions (the same source as the
//! volume flyout): Spotify, Dungaw, YouTube in any browser, Media Player…
//!
//! A background thread checks once a second and tells the dock when
//! something changed; the dock's buttons send commands back to it.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Duration;

use windows::core::Interface;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{DeleteObject, HBITMAP};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::{icons, util};

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Now {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// The playing app, to open it when the art is clicked.
    pub app_id: String,
    /// The cover image file (PNG/JPEG bytes), if the app shares one.
    pub art: Option<Vec<u8>>,
}

pub enum Command {
    Previous,
    PlayPause,
    Next,
}

static NOW: Mutex<Option<Now>> = Mutex::new(None);
static COMMANDS: Mutex<Option<Sender<Command>>> = Mutex::new(None);

/// What's playing now, if anything.
pub fn now() -> Option<Now> {
    NOW.lock().ok().and_then(|n| n.clone())
}

pub fn send(c: Command) {
    if let Ok(guard) = COMMANDS.lock() {
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(c);
        }
    }
}

/// Starts watching; posts `msg` to `hwnd` whenever what's playing changes.
pub fn start(hwnd: HWND, msg: u32) {
    let (tx, rx) = channel();
    if let Ok(mut c) = COMMANDS.lock() {
        *c = Some(tx);
    }
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        if let Err(e) = watch(target, msg, rx) {
            util::log(&format!("media sessions unavailable: {e}"));
        }
    });
}

fn watch(target: isize, msg: u32, rx: Receiver<Command>) -> windows::core::Result<()> {
    let manager = Manager::RequestAsync()?.get()?;
    let mut last: Option<Now> = None;
    let mut art_for = String::new();
    let mut art: Option<Vec<u8>> = None;
    loop {
        let session = manager.GetCurrentSession().ok();
        let mut now = session.as_ref().and_then(|s| read(s).ok());
        if let Some(n) = now.as_mut() {
            // Only fetch the cover again when the song changes.
            let key = format!("{}\u{1}{}\u{1}{}", n.app_id, n.title, n.artist);
            if key != art_for {
                art_for = key;
                art = session.as_ref().and_then(|s| cover(s).ok().flatten());
            }
            n.art = art.clone();
        }
        if now != last {
            if let Ok(mut slot) = NOW.lock() {
                *slot = now.clone();
            }
            last = now;
            unsafe {
                let _ = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0));
            }
        }
        match rx.recv_timeout(Duration::from_millis(1000)) {
            Ok(cmd) => {
                if let Some(s) = &session {
                    let r = match cmd {
                        Command::Previous => s.TrySkipPreviousAsync().and_then(|a| a.get()),
                        Command::PlayPause => s.TryTogglePlayPauseAsync().and_then(|a| a.get()),
                        Command::Next => s.TrySkipNextAsync().and_then(|a| a.get()),
                    };
                    if let Err(e) = r {
                        util::log(&format!("media command failed: {e}"));
                    }
                }
                // Let the app update before reading again.
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

fn read(s: &Session) -> windows::core::Result<Now> {
    let props = s.TryGetMediaPropertiesAsync()?.get()?;
    let playing = s.GetPlaybackInfo()?.PlaybackStatus()? == Status::Playing;
    Ok(Now {
        title: props.Title()?.to_string(),
        artist: props.Artist()?.to_string(),
        playing,
        app_id: s.SourceAppUserModelId()?.to_string(),
        art: None,
    })
}

fn cover(s: &Session) -> windows::core::Result<Option<Vec<u8>>> {
    let props = s.TryGetMediaPropertiesAsync()?.get()?;
    let Ok(thumb) = props.Thumbnail() else { return Ok(None) };
    let stream = thumb.OpenReadAsync()?.get()?;
    let size = stream.Size()? as u32;
    if size == 0 || size > 8 * 1024 * 1024 {
        return Ok(None);
    }
    let reader = DataReader::CreateDataReader(&stream)?;
    reader.LoadAsync(size)?.get()?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes)?;
    Ok(Some(bytes))
}

/// Decodes cover bytes into a `size`×`size` premultiplied bitmap
/// (center-cropped to a square).
pub fn decode_cover(bytes: &[u8], size: i32) -> Option<icons::Icon> {
    decode_cover_tint(bytes, size).map(|(i, _)| i)
}

/// The cover and its colour: the most vivid colours in it, averaged, then
/// lifted to read well on Glint's dark surfaces (as 0x00BBGGRR).
pub fn decode_cover_tint(bytes: &[u8], size: i32) -> Option<(icons::Icon, Option<u32>)> {
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = SHCreateMemStream(Some(bytes))?;
        let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let side = w.min(h);
        let clipper = factory.CreateBitmapClipper().ok()?;
        let rect = WICRect { X: ((w - side) / 2) as i32, Y: ((h - side) / 2) as i32, Width: side as i32, Height: side as i32 };
        clipper.Initialize(&frame, &rect).ok()?;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler.Initialize(&clipper, size as u32, size as u32, WICBitmapInterpolationModeHighQualityCubic).ok()?;
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
            .ok()?;
        let (dib, bits) = icons::new_dib(size, size)?;
        let stride = (size * 4) as u32;
        let buf = std::slice::from_raw_parts_mut(bits, (size * size * 4) as usize);
        if converter.cast::<IWICBitmapSource>().ok()?.CopyPixels(std::ptr::null(), stride, buf).is_err() {
            let _ = DeleteObject(HBITMAP(dib.0).into());
            return None;
        }
        let tint = cover_color(buf);
        Some((icons::Icon { bmp: dib, size }, tint))
    }
}

/// Premultiplied BGRA pixels -> an accent colour, or None for grey covers.
fn cover_color(px: &[u8]) -> Option<u32> {
    let (mut r, mut g, mut b, mut wsum) = (0f32, 0f32, 0f32, 0f32);
    for p in px.chunks_exact(4) {
        let a = p[3] as f32 / 255.0;
        if a < 0.5 {
            continue;
        }
        let (pb, pg, pr) = (p[0] as f32 / a, p[1] as f32 / a, p[2] as f32 / a);
        let max = pr.max(pg).max(pb);
        let min = pr.min(pg).min(pb);
        let sat = if max > 0.0 { (max - min) / max } else { 0.0 };
        // Vivid, not too dark: those carry a cover's colour.
        let w = sat * sat * (max / 255.0);
        r += pr * w;
        g += pg * w;
        b += pb * w;
        wsum += w;
    }
    if wsum < 1.0 {
        return None;
    }
    let (r, g, b) = (r / wsum, g / wsum, b / wsum);
    // To HSL, then fixed lightness and enough saturation to read as a colour.
    let (rf, gf, bf) = (r / 255.0, g / 255.0, b / 255.0);
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let d = max - min;
    if d < 0.06 {
        return None;
    }
    let h = if max == rf {
        ((gf - bf) / d).rem_euclid(6.0)
    } else if max == gf {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    } * 60.0;
    let (sat, light) = (0.62f32, 0.66f32);
    let c = (1.0 - (2.0 * light - 1.0).abs()) * sat;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = light - c / 2.0;
    let (r1, g1, b1) = match h as i32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    Some(to(r1) | (to(g1) << 8) | (to(b1) << 16))
}
