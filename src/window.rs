//! The dashboard window as Windows sees it: find it, bring it forward, close it. `ui` draws what is inside.
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::{ui, win};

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

/// Our own dashboard window. Another copy's (a second port) is not ours to focus or close.
pub fn find() -> Vec<HWND> {
    let mut out = Vec::new();
    each_window(|h| {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == std::process::id() && IsWindowVisible(h) != 0 {
                let mut title = [0u16; 16];
                GetWindowTextW(h, title.as_mut_ptr(), title.len() as i32);
                if win::from_wide(&title) == "RigWarden" {
                    out.push(h);
                }
            }
        }
        true
    });
    out
}

/// Give the window the exe's own icon (title bar and taskbar).
pub fn set_icon() {
    unsafe {
        let icon = LoadIconW(GetModuleHandleW(std::ptr::null()), 1 as *const u16);
        for h in find() {
            for size in [ICON_BIG, ICON_SMALL] {
                PostMessageW(h, WM_SETICON, size as usize, icon as isize);
            }
        }
    }
}

/// Close the dashboard window (the app keeps running).
pub fn close() -> bool {
    let found = find();
    for &h in &found {
        unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
    }
    !found.is_empty()
}

fn focus() {
    let Some(&h) = find().first() else { return };
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        SwitchToThisWindow(h, 1); // the supported way to activate a window (no simulated key presses)
    }
}

/// Open the dashboard, or bring it forward if it is there already (never a second window).
pub fn show() {
    if !ui::request() {
        focus();
    }
}
