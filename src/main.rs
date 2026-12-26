//! RigWarden - RAM monitor + limiter for Windows.
//!
//! Samples memory per app every 2 s, stores history in SQLite, serves a local dashboard on http://127.0.0.1:8765 and
//! enforces optional per-app limits. A Rust rebuild of the Python original; the web pages and data files are the same.
#![windows_subsystem = "windows"]

mod bandwidth;
mod devices;
mod draw;
mod firewall;
mod gpu;
mod health;
mod icons;
mod install;
mod installs;
mod instance;
mod life;
mod monitor;
mod native;
mod net;
mod pdh;
mod pill;
mod procs;
mod server;
mod storage;
mod store;
mod tray;
mod verdicts;
mod win;
mod window;

use std::time::{Duration, Instant};

use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

fn main() {
    // before any window exists, so the notch is drawn at native resolution
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    // the installer copies history.db, so the database stays closed
    if has("--install") || has("--uninstall") {
        install::command_line();
        return;
    }
    let (no_open, takeover) = (has("--no-open"), has("--takeover"));
    if has("--admin") && !win::is_admin() {
        life::relaunch_elevated(&[]);
        return;
    }
    let Some((listener, old_data)) = claim_port(takeover, no_open) else { return };

    // only for the standard data folder (never with --data / RIGWARDEN_DATA), and before anything opens the database
    let paths = store::paths();
    if paths.data_source == "default" {
        let installed = std::path::PathBuf::from(win::env("APPDATA")).join(store::OLD_NAME);
        if let Err(e) = store::import_data(old_data.as_deref().unwrap_or(&installed), &paths.data_dir) {
            // carrying on would create new files and the old ones would never be picked up, so ask
            let ask = format!("Could not copy your RamCapper history and settings:\n{e}\n\nThey are still where they were.\n\nStart without them? Choose No to close RigWarden and try again later.");
            if win::message_box(&ask, "RigWarden", 0x34) != 6 {
                return;
            }
        }
    }
    std::thread::spawn(monitor::sampler);
    std::thread::spawn(installs::run_loop);
    if win::is_admin() {
        std::thread::spawn(net::reapply_rules);
    }
    if !has("--no-tray") {
        let balloon = !no_open && !takeover;
        std::thread::spawn(move || tray::run(balloon));
    }
    std::thread::spawn(pill::run);
    std::thread::spawn(gpu::run_loop);
    // prototype: the native window has to own the main thread, so the local server moves to another
    if has("--native") {
        std::thread::spawn(move || server::serve(listener));
        if let Err(e) = native::run() {
            win::message_box(&format!("The native window could not open:\n{e}"), "RigWarden", 0x10);
        }
        return;
    }
    if !no_open {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(1));
            window::open();
        });
    }
    server::serve(listener);
}

/// Become the one running copy, or hand over to the one that already is.
/// Also returns the data folder of a RamCapper that was asked to quit.
fn claim_port(takeover: bool, no_open: bool) -> Option<(tiny_http::Server, Option<std::path::PathBuf>)> {
    let port = store::paths().port;
    let mut deadline = Instant::now() + Duration::from_secs(if takeover { 25 } else { 0 });
    let mut retired = false;
    let mut old_data = None;
    loop {
        // takeover: wait for the previous copy to release the mutex / port
        if let Some(lock) = instance::lock() {
            match tiny_http::Server::http(("127.0.0.1", port)) {
                Ok(server) => return Some((server, old_data)), // the mutex handle stays open for as long as we run
                Err(_) => instance::unlock(lock),
            }
        }
        if Instant::now() >= deadline {
            // RamCapper or a different version was running: ask it to quit and take its place
            if !takeover && !retired {
                retired = true;
                if let Some(other) = instance::info().filter(|i| i["app"] != "RigWarden" || i["version"] != store::VERSION) {
                    if other["app"] != "RigWarden" {
                        old_data = other["data_dir"].as_str().map(std::path::PathBuf::from);
                    }
                    if instance::ask("/api/quit") {
                        deadline = Instant::now() + Duration::from_secs(10);
                        continue;
                    }
                }
            }
            // already running: just show / focus its window
            if !no_open && !instance::ask("/api/show") {
                window::open_in_browser(); // this process is about to exit, so it cannot host the window itself
            }
            return None;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}
