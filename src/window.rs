//! The dashboard window: our own window with the page drawn inside it by Windows' WebView2.
//! On a PC without WebView2 it falls back to an Edge / Chrome "app" window, found again by its title.
use std::num::NonZeroIsize;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use wry::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

use crate::store::{self, cfg, lock};
use crate::win;

/// Last time a dashboard window polled us (it does so every 2 s while open).
pub static UI_SEEN: Mutex<f64> = Mutex::new(0.0);
static LAST_OPEN: Mutex<f64> = Mutex::new(0.0);
/// True while our own window (and the thread that runs it) exists, including while it is still loading.
static OWN_WINDOW: AtomicBool = AtomicBool::new(false);
const CLASS: &str = "RigWardenWindow";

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

/// (handle, pid, title) of visible browser windows, plus our own.
fn browser_windows() -> Vec<(HWND, u32, String)> {
    let mut out = Vec::new();
    each_window(|h| {
        unsafe {
            if IsWindowVisible(h) != 0 {
                let n = GetWindowTextLengthW(h);
                if n > 0 && n < 200 {
                    let class = class_name(h);
                    let mut pid = 0;
                    GetWindowThreadProcessId(h, &mut pid);
                    // another copy's own window (a second port) is not ours to focus or close
                    if class == "Chrome_WidgetWin_1" || (class == CLASS && pid == std::process::id()) {
                        let mut buf = vec![0u16; n as usize + 1];
                        GetWindowTextW(h, buf.as_mut_ptr(), n + 1);
                        out.push((h, pid, win::from_wide(&buf)));
                    }
                }
            }
        }
        true
    });
    out
}

/// "RigWarden" or "... · RigWarden" (a normal browser tab has a " - Edge" suffix, so it does not match).
fn ours(title: &str) -> bool {
    title == "RigWarden" || title.ends_with("\u{b7} RigWarden")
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
    if wry::webview_version().is_err() {
        open_in_browser();
        return;
    }
    if OWN_WINDOW.swap(true, Ordering::SeqCst) {
        focus();
        return;
    }
    std::thread::spawn(|| {
        let shown = run_window();
        *lock(&UI_SEEN) = 0.0;
        OWN_WINDOW.store(false, Ordering::SeqCst);
        if let Err(e) = shown {
            eprintln!("own window failed: {e}");
            open_in_browser();
        }
    });
}

pub fn open_in_browser() {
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
    if focus() || OWN_WINDOW.load(Ordering::SeqCst) || win::now() - *last < 8.0 {
        return; // open already, or launched a moment ago and still loading
    }
    open();
    if !OWN_WINDOW.load(Ordering::SeqCst) {
        *last = win::now(); // a browser takes a while to show its window
    }
}

// ---------------------------------------------------------------- our own window
struct Parent(HWND);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = Win32WindowHandle::new(NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?);
        // the window outlives the web view: run_window drops the view before destroying it
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        PostQuitMessage(0);
        return 0;
    }
    DefWindowProcW(h, msg, w, l)
}

/// WebView2 refuses to share a profile between elevated and normal processes, so each gets its own.
pub fn profile_root() -> std::path::PathBuf {
    std::path::PathBuf::from(win::env_or("LOCALAPPDATA", &win::env("TEMP"))).join("RigWarden")
}

/// Create the window, draw the page in it and run until it is closed.
fn run_window() -> Result<(), String> {
    unsafe {
        let com = CoInitializeEx(null(), 2) >= 0; // apartment threaded, as WebView2 requires
        let class = win::wide(CLASS);
        let instance = GetModuleHandleW(null());
        let background = 0x0018_110d; // the page's dark background (#0d1118), so opening does not flash white
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(instance, 1 as *const u16), // the exe's own icon
            hbrBackground: CreateSolidBrush(background),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc); // fails harmlessly the second time
        let dpi = GetDpiForSystem() as i32;
        let (screen_w, screen_h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (w, h) = ((1320 * dpi / 96).min(screen_w), (900 * dpi / 96).min(screen_h));
        let title = win::wide("RigWarden");
        let window = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW, (screen_w - w) / 2, (screen_h - h) / 2, w, h,
            null_mut(), null_mut(), instance, null());
        if window.is_null() {
            return Err("could not create the window".into());
        }
        let dark = 1i32;
        DwmSetWindowAttribute(window, 20, &dark as *const _ as *const _, 4); // dark title bar, like the page
        ShowWindow(window, if cfg()["window_maximized"].as_bool().unwrap_or(true) { SW_MAXIMIZE } else { SW_SHOWNORMAL });

        let profile = profile_root().join(if win::is_admin() { "webview-admin" } else { "webview" });
        let mut context = WebContext::new(Some(profile));
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(url())
            .with_background_color((13, 17, 24, 255))
            .with_new_window_req_handler(|link, _| {
                if link.starts_with("https://") {
                    win::shell_execute("open", &link, "", SW_SHOWNORMAL); // outside links open in the normal browser
                }
                NewWindowResponse::Deny
            })
            .build(&Parent(window));
        let result = match view {
            Ok(view) => {
                let _ = view.focus();
                let mut message: MSG = std::mem::zeroed();
                while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                Ok(())
            }
            Err(e) => Err(e.to_string()),
        };
        DestroyWindow(window);
        if com {
            CoUninitialize();
        }
        result
    }
}
