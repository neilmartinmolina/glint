// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

//! HTTPS downloads with Windows' own HTTP stack (WinHTTP), for the weather
//! and for updates. Redirects (GitHub's downloads use them) are followed.

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

use crate::util;

/// GETs an https:// address. Returns the body when the answer is 200 OK.
pub fn get(url: &str, limit: usize) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    unsafe {
        let agent = HSTRING::from(format!("Glint/{}", util::version()));
        let session = WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session, 8000, 8000, 15000, 30000);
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
                    let mut status = 0u32;
                    let mut size = 4u32;
                    let _ = WinHttpQueryHeaders(
                        request,
                        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                        PCWSTR::null(),
                        Some((&mut status as *mut u32).cast()),
                        &mut size,
                        std::ptr::null_mut(),
                    );
                    if status == 200 {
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
                            if body.len() > limit {
                                body.clear();
                                break;
                            }
                        }
                        if !body.is_empty() {
                            out = Some(body);
                        }
                    } else {
                        util::log(&format!("net: {host} answered {status}"));
                    }
                }
                let _ = WinHttpCloseHandle(request);
            }
            let _ = WinHttpCloseHandle(connect);
        }
        let _ = WinHttpCloseHandle(session);
        if out.is_none() {
            util::log(&format!("net: couldn't get {host}{path}"));
        }
        out
    }
}

pub fn get_text(url: &str) -> Option<String> {
    get(url, 2 << 20).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// SHA-256 of `data`, as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> Option<String> {
    let mut out = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    status.is_ok().then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}
