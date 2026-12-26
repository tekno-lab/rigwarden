//! RamCapper - RAM monitor + limiter for Windows.
//!
//! Samples memory per app every 2 s, stores history in SQLite, serves a local dashboard on http://127.0.0.1:8765 and
//! enforces optional per-app limits. A Rust rebuild of the Python original; the web pages and data files are the same.
#![windows_subsystem = "windows"]

mod bandwidth;
mod devices;
mod draw;
mod gpu;
mod health;
mod icons;
mod install;
mod installs;
mod instance;
mod life;
mod monitor;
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
    let Some(listener) = claim_port(takeover, no_open) else { return };

    // older versions started with Windows through a Run registry entry: keep that setting, but as a Startup-folder shortcut
    if let Some(legacy) = install::run_value() {
        let target = legacy.trim().strip_prefix('"').and_then(|s| s.split('"').next()).map(std::path::PathBuf::from);
        if let Some(t) = target.filter(|t| t.to_string_lossy().to_lowercase().ends_with("ramcapper.exe") && t.exists()) {
            if !install::startup_link().exists() {
                let _ = install::set_startup(true, Some(&t));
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
    if !no_open {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(1));
            window::open();
        });
    }
    server::serve(listener);
}

/// Become the one running copy, or hand over to the one that already is.
fn claim_port(takeover: bool, no_open: bool) -> Option<tiny_http::Server> {
    let port = store::paths().port;
    let mut deadline = Instant::now() + Duration::from_secs(if takeover { 25 } else { 0 });
    let mut retired = false;
    loop {
        // takeover: wait for the previous copy to release the mutex / port
        if let Some(lock) = instance::lock() {
            match tiny_http::Server::http(("127.0.0.1", port)) {
                Ok(server) => return Some(server), // the mutex handle stays open for as long as we run
                Err(_) => instance::unlock(lock),
            }
        }
        if Instant::now() >= deadline {
            // a different version was running (e.g. an old exe left behind): ask it to quit and take its place
            if !takeover && !retired {
                retired = true;
                if instance::info().is_some_and(|i| i["version"] != store::VERSION) && instance::ask("/api/quit") {
                    deadline = Instant::now() + Duration::from_secs(10);
                    continue;
                }
            }
            // already running: just show / focus its window
            if !no_open && !instance::ask("/api/show") {
                window::open();
            }
            return None;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}
