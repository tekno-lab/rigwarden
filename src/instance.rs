//! Talking to a RigWarden that is already running on our port, and the single-instance lock.
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::Value;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Threading::CreateMutexW;

use crate::store::paths;
use crate::win;

/// One HTTP request to the local server; the body of a 200 answer.
fn request(method: &str, path: &str) -> Option<String> {
    let port = paths().port;
    let mut s = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(1)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let body = if method == "POST" { "{}" } else { "" };
    write!(s, "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nX-RigWarden: 1\r\nX-RamCapper: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).ok()?;
    let mut answer = Vec::new();
    let _ = s.read_to_end(&mut answer);
    let text = String::from_utf8_lossy(&answer);
    let (head, body) = text.split_once("\r\n\r\n")?;
    head.lines().next()?.contains(" 200").then(|| body.to_string())
}

pub fn info() -> Option<Value> {
    serde_json::from_str(&request("GET", "/api/info")?).ok()
}

pub fn ask(path: &str) -> bool {
    request("POST", path).is_some()
}

/// Named mutex: None when another copy, even an elevated one, owns it. It keeps the RamCapper name on purpose,
/// so the old program and this one can never run side by side.
/// The handle must stay open for as long as we run.
pub fn lock() -> Option<HANDLE> {
    let name = win::wide(&format!("RamCapper-single-instance-{}", paths().port));
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        let error = GetLastError();
        if h.is_null() {
            return None; // ACCESS_DENIED: owned by a copy running at a higher level
        }
        if error == ERROR_ALREADY_EXISTS {
            CloseHandle(h); // so the old owner's exit frees the name
            return None;
        }
        Some(h)
    }
}

pub fn unlock(h: HANDLE) {
    unsafe { CloseHandle(h) };
}
