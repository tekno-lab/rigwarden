//! The dashboard window: it is an Edge / Chrome "app" window, found again by its title.
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::store::{self, cfg, lock};
use crate::win;

/// Last time a dashboard window polled us (it does so every 2 s while open).
pub static UI_SEEN: Mutex<f64> = Mutex::new(0.0);
static LAST_OPEN: Mutex<f64> = Mutex::new(0.0);

/// Call `f` for every top-level window until it returns false.
pub fn each_window(mut f: impl FnMut(HWND) -> bool) {
    unsafe extern "system" fn callback(h: HWND, p: LPARAM) -> i32 {
        let f = &mut *(p as *mut &mut dyn FnMut(HWND) -> bool);
        f(h) as i32
    }
    let mut dyn_f: &mut dyn FnMut(HWND) -> bool = &mut f;
    unsafe { EnumWindows(Some(callback), &mut dyn_f as *mut _ as LPARAM) };
}

pub fn class_name(h: HWND) -> String {
    let mut b = [0u16; 64];
    unsafe { GetClassNameW(h, b.as_mut_ptr(), b.len() as i32) };
    win::from_wide(&b)
}

/// (handle, pid, title) of visible browser windows.
fn browser_windows() -> Vec<(HWND, u32, String)> {
    let mut out = Vec::new();
    each_window(|h| {
        unsafe {
            if IsWindowVisible(h) != 0 {
                let n = GetWindowTextLengthW(h);
                if n > 0 && n < 200 && class_name(h) == "Chrome_WidgetWin_1" {
                    let mut buf = vec![0u16; n as usize + 1];
                    GetWindowTextW(h, buf.as_mut_ptr(), n + 1);
                    let mut pid = 0;
                    GetWindowThreadProcessId(h, &mut pid);
                    out.push((h, pid, win::from_wide(&buf)));
                }
            }
        }
        true
    });
    out
}

/// "RamCapper" or "... · RamCapper" (a normal browser tab has a " - Edge" suffix, so it does not match).
fn ours(title: &str) -> bool {
    title == "RamCapper" || title.ends_with("\u{b7} RamCapper")
}

/// The browser processes that own a dashboard window, and whether that browser also shows other windows.
pub fn ui_hosts() -> Vec<(u32, bool)> {
    let wins = browser_windows();
    let mut pids: Vec<u32> = wins.iter().filter(|w| ours(&w.2)).map(|w| w.1).collect();
    pids.sort_unstable();
    pids.dedup();
    pids.into_iter().map(|pid| (pid, wins.iter().any(|w| w.1 == pid && !ours(&w.2)))).collect()
}

pub fn find() -> Vec<HWND> {
    browser_windows().into_iter().filter(|w| ours(&w.2)).map(|w| w.0).collect()
}

/// Close the dashboard window (the app keeps running).
pub fn close() -> bool {
    let found = find();
    for &h in &found {
        unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
    }
    *lock(&UI_SEEN) = 0.0;
    !found.is_empty()
}

fn focus() -> bool {
    let Some(&h) = find().first() else { return false };
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        SwitchToThisWindow(h, 1); // the supported way to activate another app's window (no simulated key presses)
    }
    true
}

/// Browsers ignore a maximize flag for app windows, so wait for the new window to appear and maximize it.
fn maximize_when_ready() {
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(250));
        if let Some(&h) = find().first() {
            unsafe { ShowWindow(h, SW_MAXIMIZE) };
            return;
        }
    }
}

fn url() -> String {
    format!("http://127.0.0.1:{}/", store::paths().port)
}

pub fn open() {
    let maximized = cfg()["window_maximized"].as_bool().unwrap_or(true);
    let browsers = [
        win::which("msedge"),
        Some(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".into()),
        Some(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe".into()),
        win::which("chrome"),
        Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()),
    ];
    for exe in browsers.into_iter().flatten().filter(|p| p.exists()) {
        let mut c = std::process::Command::new(exe);
        c.args([format!("--app={}", url()), "--window-size=1320,900".into()]);
        if win::spawn(c, 0) {
            if maximized {
                std::thread::spawn(maximize_when_ready);
            }
            return;
        }
    }
    win::shell_execute("open", &url(), "", SW_SHOWNORMAL);
}

/// Open the dashboard, or focus it if it is already open (never a second window).
pub fn show() {
    let mut last = lock(&LAST_OPEN);
    if focus() || win::now() - *last < 8.0 {
        return; // open already, or launched a moment ago and still loading
    }
    *last = win::now();
    open();
}
