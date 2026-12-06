// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! App icons as ready-to-draw bitmaps, and drawing helpers shared by the
//! dock and the search box.

use windows::core::{Interface, HSTRING, PWSTR};
use windows::Win32::Foundation::{HWND, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY};

/// A 32-bit bitmap with premultiplied alpha, for AlphaBlend.
pub struct Icon {
    pub bmp: HBITMAP,
    pub size: i32,
}

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.bmp.into());
        }
    }
}

/// The icon for a file path, an exe, or a `shell:AppsFolder\…` target.
pub fn load(target: &str, size: i32) -> Option<Icon> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(target), None::<&IBindCtx>).ok()?;
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let bmp = factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let fixed = premultiply(bmp, size);
        let _ = DeleteObject(bmp.into());
        fixed.map(|bmp| Icon { bmp, size })
    }
}

/// The app id Windows groups a window under (Store apps, and desktop apps
/// that set one), if any.
pub fn window_app_id(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let p: PWSTR = PropVariantToStringAlloc(&value).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

/// Copies any bitmap into a fresh top-down 32-bit DIB of `size`×`size`
/// with premultiplied alpha. Bitmaps without any alpha get it set opaque.
unsafe fn premultiply(src: HBITMAP, size: i32) -> Option<HBITMAP> {
    let mut info = BITMAP::default();
    if GetObjectW(src.into(), std::mem::size_of::<BITMAP>() as i32, Some((&mut info as *mut BITMAP).cast())) == 0 {
        return None;
    }
    let (w, h) = (info.bmWidth, info.bmHeight.abs());
    let screen = GetDC(None);
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; (w * h * 4) as usize];
    let got = GetDIBits(screen, src, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(None, screen);
    if got == 0 {
        return None;
    }
    let has_alpha = px.chunks(4).any(|p| p[3] != 0);
    for p in px.chunks_mut(4) {
        if has_alpha {
            let a = p[3] as u32;
            p[0] = (p[0] as u32 * a / 255) as u8;
            p[1] = (p[1] as u32 * a / 255) as u8;
            p[2] = (p[2] as u32 * a / 255) as u8;
        } else {
            p[3] = 255;
        }
    }
    let (dib, bits) = new_dib(size, size)?;
    // Center (and crop, if bigger) into the square.
    let dst = std::slice::from_raw_parts_mut(bits, (size * size * 4) as usize);
    let (ox, oy) = ((size - w) / 2, (size - h) / 2);
    for y in 0..h {
        let ty = y + oy;
        if ty < 0 || ty >= size {
            continue;
        }
        for x in 0..w {
            let tx = x + ox;
            if tx < 0 || tx >= size {
                continue;
            }
            let s = ((y * w + x) * 4) as usize;
            let d = ((ty * size + tx) * 4) as usize;
            dst[d..d + 4].copy_from_slice(&px[s..s + 4]);
        }
    }
    Some(dib)
}

/// A zeroed top-down 32-bit DIB section and a pointer to its pixels.
pub unsafe fn new_dib(w: i32, h: i32) -> Option<(HBITMAP, *mut u8)> {
    let bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if bits.is_null() {
        let _ = DeleteObject(dib.into());
        return None;
    }
    Some((dib, bits.cast()))
}

/// Draws a premultiplied bitmap at (x, y), scaled to `size`.
pub unsafe fn draw(dc: HDC, bmp: HBITMAP, src_size: i32, x: i32, y: i32, size: i32) {
    let mem = CreateCompatibleDC(Some(dc));
    let old = SelectObject(mem, bmp.into());
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
    let _ = SetStretchBltMode(dc, HALFTONE);
    let _ = AlphaBlend(dc, x, y, size, size, mem, 0, 0, src_size, src_size, blend);
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
}

/// Like `draw`, with smoothly rounded corners (album art); `bg` is what's
/// behind it.
pub unsafe fn draw_rounded(dc: HDC, bmp: HBITMAP, src_size: i32, r: RECT, radius: i32, bg: windows::Win32::Foundation::COLORREF) {
    draw(dc, bmp, src_size, r.left, r.top, r.right - r.left);
    crate::gfx::round_corners(dc, r, radius, bg);
}

/// Wi-Fi strength as Windows shows it, 0–4, from the 0–100 signal quality
/// (0 is -100 dBm, 100 is -50 dBm or better).
pub fn wifi_level(quality: u32) -> u32 {
    match quality {
        80.. => 4,
        60..=79 => 3,
        40..=59 => 2,
        1..=39 => 1,
        _ => 0,
    }
}

/// The Wi-Fi fan: a dot and three arcs, `level` (0–4) of them lit.
/// (`cx`, `bottom`) is the dot's center.
pub unsafe fn draw_wifi(dc: HDC, cx: i32, bottom: i32, scale: f32, level: u32, on: windows::Win32::Foundation::COLORREF, off: windows::Win32::Foundation::COLORREF) {
    let width = (2.0 * scale).max(1.2);
    let (x, y) = (cx as f32, bottom as f32);
    for i in 0..3u32 {
        let r = (5.0 + 4.5 * i as f32) * scale;
        // From 45° left of straight up to 45° right of it.
        crate::gfx::arc(dc, x, y, r, 225.0, 90.0, width, if level >= i + 2 { on } else { off });
    }
    let dot = (1.9 * scale).max(1.0);
    crate::gfx::ellipse(
        dc,
        RECT { left: (x - dot).round() as i32, top: (y - dot).round() as i32, right: (x + dot).round() as i32, bottom: (y + dot).round() as i32 },
        if level >= 1 { on } else { off },
    );
}
