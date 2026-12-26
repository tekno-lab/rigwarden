//! The notification-area icon.
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::store::{self, lock};
use crate::{life, win, window};

const WM_TRAY: u32 = 0x0401;

struct Icon(NOTIFYICONDATAW);
// SAFETY: it holds handles that any thread may pass to Shell_NotifyIconW.
unsafe impl Send for Icon {}

static ICON: Mutex<Option<Icon>> = Mutex::new(None);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn copy<const N: usize>(into: &mut [u16; N], text: &str) {
    into.fill(0);
    for (slot, c) in into.iter_mut().zip(text.encode_utf16().take(N - 1)) {
        *slot = c;
    }
}

pub fn balloon(title: &str, message: &str) {
    if let Some(icon) = lock(&ICON).as_mut() {
        let nid = &mut icon.0;
        nid.uFlags = NIF_INFO;
        copy(&mut nid.szInfoTitle, title);
        copy(&mut nid.szInfo, message);
        nid.dwInfoFlags = NIIF_INFO;
        unsafe { Shell_NotifyIconW(NIM_MODIFY, nid) };
    }
}

pub fn remove() {
    if let Some(icon) = lock(&ICON).take() {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &icon.0) };
    }
}

fn add() -> bool {
    match lock(&ICON).as_mut() {
        Some(icon) => {
            icon.0.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            unsafe { Shell_NotifyIconW(NIM_ADD, &icon.0) != 0 }
        }
        None => false,
    }
}

/// The exe's own small icon.
fn icon_handle() -> HICON {
    let exe = win::wide(&store::paths().exe.to_string_lossy());
    let mut small: HICON = null_mut();
    unsafe {
        if ExtractIconExW(exe.as_ptr(), 0, null_mut(), &mut small, 1) > 0 && !small.is_null() {
            return small;
        }
        LoadIconW(null_mut(), IDI_APPLICATION)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_TRAY {
        match (lparam & 0xFFFF) as u32 {
            // left click -> open (or focus) the dashboard
            WM_LBUTTONUP => {
                std::thread::spawn(window::show);
            }
            // right click -> menu
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                let menu = CreatePopupMenu();
                let (open, quit) = (win::wide("Open RigWarden"), win::wide("Quit RigWarden"));
                AppendMenuW(menu, 0, 1, open.as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
                AppendMenuW(menu, 0, 2, quit.as_ptr());
                SetForegroundWindow(hwnd);
                TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null()); // the choice arrives as WM_COMMAND
                PostMessageW(hwnd, WM_NULL, 0, 0);
                DestroyMenu(menu);
            }
            _ => {}
        }
        return 0;
    }
    if msg == WM_COMMAND {
        match wparam & 0xFFFF {
            1 => {
                std::thread::spawn(window::show);
            }
            2 => {
                std::thread::spawn(|| life::quit(true));
            }
            _ => {}
        }
        return 0;
    }
    if msg == TASKBAR_CREATED.load(Relaxed) {
        add(); // Explorer restarted: put the icon back
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// The tray's own thread: hidden window and message loop.
pub fn run(first_balloon: bool) {
    unsafe {
        let created = win::wide("TaskbarCreated");
        TASKBAR_CREATED.store(RegisterWindowMessageW(created.as_ptr()), Relaxed);
        let class = win::wide("RigWardenTray");
        let title = win::wide("RigWarden");
        let instance = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.lpszClassName = class.as_ptr();
        wc.hInstance = instance;
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), instance, null());
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = icon_handle();
        copy(&mut nid.szTip, &format!("RigWarden {} - running (click to open)", store::VERSION));
        *lock(&ICON) = Some(Icon(nid));
        if !add() {
            eprintln!("tray icon could not be added");
        }
        if first_balloon {
            balloon("RigWarden is running", "It keeps working in the background. Use this tray icon to open it or quit.");
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
