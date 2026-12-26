//! The local web server: the dashboard pages and their JSON API (same routes as the Python version).
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::store::{self, cfg, lock, log_event, module_on, paths, MB};
use crate::{gpu, health, icons, install, installs, life, monitor, net, pill, procs, storage, tray, win, window};

/// The dashboard: one page per tab + shared css/js, built into the exe.
const PAGES: [(&str, &[u8]); 12] = [
    ("index.html", include_bytes!("../web/index.html")),
    ("health.html", include_bytes!("../web/health.html")),
    ("limiter.html", include_bytes!("../web/limiter.html")),
    ("network.html", include_bytes!("../web/network.html")),
    ("gpu.html", include_bytes!("../web/gpu.html")),
    ("installs.html", include_bytes!("../web/installs.html")),
    ("storage.html", include_bytes!("../web/storage.html")),
    ("events.html", include_bytes!("../web/events.html")),
    ("settings.html", include_bytes!("../web/settings.html")),
    ("app.js", include_bytes!("../web/app.js")),
    ("app.css", include_bytes!("../web/app.css")),
    ("logo.png", include_bytes!("../web/logo.png")),
];

pub enum Reply {
    Json(u16, Value),
    Bytes(&'static str, &'static [u8]),
    Png(Vec<u8>),
}

fn ok(v: Value) -> Reply {
    Reply::Json(200, v)
}

fn error(code: u16, message: impl Into<String>) -> Reply {
    Reply::Json(code, json!({"error": message.into()}))
}

fn page(path: &str) -> Option<Reply> {
    let name = if path == "/" { "index.html" } else { path.strip_prefix('/')? };
    let (_, body) = PAGES.iter().find(|p| p.0 == name)?;
    let kind = match name.rsplit('.').next()? {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        _ => "image/png",
    };
    Some(Reply::Bytes(kind, body))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (hex, b[i]) {
            (Some(v), _) => {
                out.push(v);
                i += 3;
                continue;
            }
            (None, b'+') => out.push(b' '),
            (None, c) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The first value of each non-empty query parameter.
fn query(url: &str) -> (String, std::collections::HashMap<String, String>) {
    let (path, q) = url.split_once('?').unwrap_or((url, ""));
    let mut map = std::collections::HashMap::new();
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=').filter(|(_, v)| !v.is_empty()) {
            map.entry(percent_decode(k)).or_insert_with(|| percent_decode(v));
        }
    }
    (path.to_string(), map)
}

fn result(r: Result<Value, String>) -> Reply {
    r.map(ok).unwrap_or_else(|e| error(500, e))
}

fn info() -> Value {
    let p = paths();
    let size = std::fs::metadata(&p.db).map(|m| m.len()).unwrap_or(0);
    let maximized = cfg()["window_maximized"].as_bool().unwrap_or(true);
    json!({"app": "RigWarden", "admin": win::is_admin(), "data_dir": p.data_dir, "data_source": p.data_source, "app_dir": p.app_dir, "db_size": size, "frozen": true,
           "port": p.port, "version": store::VERSION, "minibar": pill::mode(), "notch_side": pill::side(), "notch_behavior": pill::behavior(),
           "notch_opacity": pill::opacity(), "window_maximized": maximized, "install": install::info()})
}

fn get(url: &str) -> Reply {
    let (path, q) = query(url);
    let param = |k: &str| q.get(k).map(String::as_str);
    if let Some(p) = page(&path) {
        return p;
    }
    let png = |p: Option<Vec<u8>>| p.map(Reply::Png).unwrap_or_else(|| error(404, "no icon"));
    match path.as_str() {
        "/api/icon" => png(icons::for_app(&param("name").unwrap_or("").to_lowercase())),
        "/api/now" => {
            if param("ui").is_some() {
                *lock(&window::UI_SEEN) = win::now();
            }
            ok(monitor::now_payload())
        }
        "/api/history" => result(monitor::history(param("range").unwrap_or("1h"), param("name"))),
        "/api/app" => ok(monitor::app_detail(param("name").unwrap_or(""))),
        "/api/events" => result(monitor::recent_events()),
        "/api/config" => ok(cfg().clone()),
        "/api/info" => ok(info()),
        "/api/installs/icon" => png(installs::icon(param("id").unwrap_or(""))),
        "/api/installs" => result(installs::payload()),
        "/api/install" => ok(install::info()),
        "/api/health" => ok(health::check()),
        "/api/health/progress" => ok(health::check_progress()),
        "/api/health/test" => ok(health::test_poll()),
        "/api/gpu" => ok(gpu::payload()),
        "/api/shortcuts" => ok(install::shortcut_state()),
        "/api/net" if !module_on("network") => error(409, "network module is off"),
        "/api/net" => result(net::payload()),
        p if p.starts_with("/api/storage/") && !module_on("storage") => error(409, "storage module is off"),
        "/api/storage/drives" => ok(storage::drives()),
        "/api/storage/status" => ok(storage::status()),
        "/api/storage/node" => storage::node(param("p").unwrap_or("")).map(ok).unwrap_or_else(|| error(404, "no result")),
        "/api/storage/summary" => ok(storage::summary()),
        _ => error(404, "not found"),
    }
}

/// What to do once the answer has been delivered.
type After = Option<Box<dyn FnOnce() + Send>>;

fn post(path: &str, body: &Value, after: &mut After) -> Result<Reply, String> {
    let text = |k: &str| store::text(&body[k]);
    let flag = |k: &str| store::truthy(&body[k], false);
    Ok(match path {
        "/api/config" => {
            let mut new = store::clean_cfg(body)?;
            let mut c = cfg();
            for key in ["modules", "netrules", "minibar", "minibar_v", "notch_side", "notch_behavior", "notch_opacity", "first_run_done", "window_maximized"] {
                new[key] = c[key].clone();
            }
            new["minibar_v"] = json!(2);
            *c = store::upgrade_cfg(new);
            store::save_cfg(&c).map_err(|e| e.to_string())?;
            ok(c.clone())
        }
        "/api/module" => {
            let name = text("name");
            if !store::MODULES.contains(&name.as_str()) {
                return Ok(error(400, "unknown module"));
            }
            let on = flag("enabled");
            let modules = {
                let mut c = cfg();
                c["modules"][&name] = json!(on);
                store::save_cfg(&c).map_err(|e| e.to_string())?;
                c["modules"].clone()
            };
            if !on {
                match name.as_str() {
                    "network" => net::reset(),
                    "storage" => storage::free(),
                    _ => {}
                }
            }
            ok(modules)
        }
        "/api/net/scan" if !module_on("network") => error(409, "network module is off"),
        "/api/net/scan" => {
            net::scan_now();
            ok(json!({}))
        }
        "/api/health/test" => {
            let minutes = match &body["minutes"] {
                Value::Null => Some(5.0),
                Value::String(s) => s.trim().parse().ok(),
                v => v.as_f64(),
            };
            let Some(minutes) = minutes else { return Ok(error(400, "minutes must be a number")) };
            let target = Some(text("luid")).filter(|l| !l.is_empty());
            match health::test_start(&text("kind"), minutes * 60.0, target) {
                Ok(()) => ok(health::test_poll()),
                Err(e) => error(400, e),
            }
        }
        "/api/health/stop" => {
            health::test_stop();
            ok(json!({}))
        }
        "/api/health/gpu-report" => {
            health::gpu_report(body);
            ok(health::test_poll())
        }
        "/api/health/driver" => ok(json!({"via": health::install_driver()})),
        "/api/installs/uninstall" => match installs::uninstall(&text("id")) {
            Ok(()) => ok(json!({"ok": true})),
            Err(e) => error(400, e),
        },
        "/api/installs/open" => match installs::open_path(&text("path")) {
            Ok(()) => ok(json!({"ok": true})),
            Err(e) => error(400, e),
        },
        "/api/install" | "/api/uninstall" => {
            let args: Vec<String> = if path == "/api/install" {
                let mut a = vec!["--install".into(), "--silent".into(), "--data".into(), paths().data_dir.to_string_lossy().into_owned(),
                    "--from".into(), paths().exe.to_string_lossy().into_owned()];
                if !store::truthy(&body["desktop"], true) {
                    a.push("--no-desktop".into());
                }
                if flag("startup") {
                    a.push("--startup".into());
                }
                a
            } else {
                if !install::install_exe().exists() {
                    return Ok(error(400, "RigWarden is not installed."));
                }
                let mut a = vec!["--uninstall".to_string(), "--silent".to_string()];
                if flag("purge") {
                    a.push("--purge".into());
                }
                a
            };
            if !install::spawn_with_args(&args) {
                return Ok(error(400, "Administrator permission was not granted."));
            }
            *after = Some(Box::new(|| life::quit_later(1000, true))); // the installer waits for us to exit, then continues
            ok(json!({"ok": true}))
        }
        "/api/startup" => match install::set_startup(flag("enabled"), None) {
            Ok(()) => ok(install::info()),
            Err(e) => error(400, e),
        },
        "/api/window" => {
            let mut c = cfg();
            c["window_maximized"] = json!(flag("maximized"));
            store::save_cfg(&c).map_err(|e| e.to_string())?;
            ok(json!({"window_maximized": c["window_maximized"]}))
        }
        "/api/minibar" => {
            if flag("preview") {
                pill::preview();
            }
            {
                let mut c = cfg();
                let mut changed = false;
                for (field, key, allowed) in [("mode", "minibar", &pill::MODES[..]), ("side", "notch_side", &pill::SIDES[..]), ("behavior", "notch_behavior", &["fixed", "edge"])] {
                    if let Some(v) = body[field].as_str().filter(|v| allowed.contains(v)) {
                        c[key] = json!(v);
                        changed = true;
                    }
                }
                if !body["opacity"].is_null() {
                    c["notch_opacity"] = json!(store::int(&body["opacity"], 100)?.clamp(25, 100));
                    changed = true;
                }
                if changed {
                    store::save_cfg(&c).map_err(|e| e.to_string())?;
                }
            }
            ok(json!({"minibar": pill::mode(), "notch_side": pill::side()}))
        }
        "/api/shortcut" => {
            let place = text("where");
            if place != "start" && place != "desktop" {
                return Ok(error(400, "bad target"));
            }
            if flag("reveal") {
                let link = install::shortcut_path(&place);
                if link.exists() {
                    reveal(&link);
                }
                return Ok(ok(install::shortcut_state()));
            }
            match install::set_shortcut(&place, flag("enabled")) {
                Ok(()) => ok(install::shortcut_state()),
                Err(e) => error(400, format!("Could not change the shortcut: {e}")),
            }
        }
        // a second launch / the tray asks for the window
        "/api/show" => {
            window::show();
            ok(json!({}))
        }
        // the window is about to close: tell the user the app is still running
        "/api/closing" => {
            *lock(&window::UI_SEEN) = 0.0;
            tray::balloon("RigWarden is still running", "Monitoring and limits stay active. Click the tray icon to reopen, or right-click to quit.");
            let closed = !window::find().is_empty();
            if closed {
                // after this answer has been delivered
                *after = Some(Box::new(|| {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    window::close();
                }));
            }
            ok(json!({"closed": closed}))
        }
        "/api/netrule" if !module_on("network") => error(409, "network module is off"),
        "/api/netrule" => match net::change_rule(body) {
            Ok(Some(rules)) => ok(json!({"netrules": rules})),
            Ok(None) => error(404, "rule not found"),
            Err(e) => error(400, e),
        },
        "/api/net/label" => {
            static MAC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{2}(-[0-9a-f]{2}){5}$").unwrap());
            let mac = text("mac").to_lowercase();
            if !MAC.is_match(&mac) {
                return Ok(error(400, "bad MAC"));
            }
            let label: String = text("label").trim().chars().take(60).collect();
            store::with_db(|db| db.execute("UPDATE devices SET label=? WHERE mac=?", [&label, &mac]))?;
            ok(json!({}))
        }
        "/api/storage/scan" if !module_on("storage") => error(409, "storage module is off"),
        "/api/storage/scan" => {
            let root = text("root");
            let root = (!root.is_empty()).then(|| store::absolute(Path::new(&root)));
            match root.filter(|r| r.is_dir()) {
                Some(r) => ok(json!({"started": storage::start(r)})),
                None => error(400, "folder not found"),
            }
        }
        "/api/storage/cancel" => {
            storage::cancel();
            ok(json!({}))
        }
        "/api/elevate" => {
            if win::is_admin() {
                return Ok(error(400, "already running as administrator"));
            }
            if !life::relaunch_elevated(&["--takeover", "--no-open"]) {
                return Ok(error(400, "Administrator permission was not granted")); // blocks on the UAC prompt
            }
            *after = Some(Box::new(|| life::quit_later(500, false)));
            ok(json!({"ok": true}))
        }
        "/api/relocate" => {
            if paths().data_source == "arg" || paths().data_source == "env" {
                return Ok(error(400, "The data folder is fixed by the --data option or RIGWARDEN_DATA variable this copy was started with"));
            }
            let target = if flag("reset") { paths().app_dir.to_string_lossy().into_owned() } else { text("path").trim().to_string() };
            if target.is_empty() {
                return Ok(error(400, "Enter a folder path"));
            }
            match life::relocate(&target) {
                Ok((dest, note)) => {
                    // the new copy waits (--takeover) until this one has gone
                    *after = Some(Box::new(|| {
                        life::relaunch_normal(&["--takeover", "--no-open"], false);
                        life::quit_later(500, false);
                    }));
                    ok(json!({"dest": dest, "note": note}))
                }
                Err(e) => error(400, e),
            }
        }
        "/api/quit" => {
            let closed = !window::find().is_empty(); // quit closes the app window itself
            *after = Some(Box::new(|| life::quit_later(400, true)));
            ok(json!({"bye": true, "closed": closed}))
        }
        "/api/reveal" => {
            let (p, root) = (store::absolute(Path::new(&text("path"))), storage::root());
            if root.is_empty() || text("path").is_empty() || !storage::within(&p, Path::new(&root)) || !p.exists() {
                return Ok(error(400, "path not in last scan"));
            }
            reveal(&p);
            ok(json!({}))
        }
        "/api/trim" => {
            let name = text("name");
            if store::truthy(&body["pid"], false) {
                let pid = u32::try_from(store::int(&body["pid"], 0)?).map_err(|_| "bad pid")?;
                let done = !monitor::clipboard_pids().contains(&pid) && monitor::trim_pid(pid);
                return Ok(ok(json!({"freed": 0, "ok": u8::from(done), "failed": u8::from(!done)})));
            }
            let lower = name.to_lowercase();
            let (freed, done, failed) = monitor::trim_apps((!name.is_empty()).then_some(lower.as_str()));
            let mut detail = format!("Manual trim: {done} process(es), freed {} MB", freed / MB);
            if failed > 0 {
                detail += &format!(" ({failed} not accessible)");
            }
            log_event("trim", if name.is_empty() { "system" } else { &name }, &detail);
            ok(json!({"freed": freed, "ok": done, "failed": failed}))
        }
        "/api/kill" => {
            let (name, pids): (String, Vec<u32>) = if store::truthy(&body["pid"], false) {
                let pid = u32::try_from(store::int(&body["pid"], 0)?).map_err(|_| "bad pid")?;
                (format!("pid {pid}"), vec![pid])
            } else {
                let name = text("name").to_lowercase();
                if name.is_empty() {
                    return Err("missing name".into());
                }
                let pids = procs::list().into_iter().filter(|p| p.name.to_lowercase() == name).map(|p| p.pid).collect();
                (name, pids)
            };
            if monitor::protected(&name) || name == monitor::self_name() {
                return Ok(error(400, "protected process"));
            }
            let n = monitor::kill_procs(&pids);
            log_event("kill", &name, &format!("Manually ended {n} process(es)"));
            ok(json!({"killed": n}))
        }
        _ => error(404, "not found"),
    })
}

fn reveal(path: &PathBuf) {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new("explorer");
    // explorer wants /select,"path" with the quotes around the path only
    c.raw_arg(format!("/select,\"{}\"", path.display()));
    win::spawn(c, 0);
}

fn header(r: &Request, name: &'static str) -> String {
    r.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str().to_string()).unwrap_or_default()
}

/// Only our own pages: the Host must be this server (blocks DNS rebinding) and a change needs a custom header (blocks
/// other websites' forms and scripts).
fn allowed(host: &str, port: u16, change: bool, token: &str) -> bool {
    (host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")) && (!change || token == "1")
}

fn handle(mut request: Request) {
    let port = paths().port;
    let url = request.url().to_string();
    let change = *request.method() == Method::Post;
    let mut after: After = None;
    let reply = if !allowed(&header(&request, "Host"), port, change, &header(&request, "X-RigWarden")) {
        error(403, if change { "forbidden" } else { "bad host" })
    } else if change {
        let mut raw = Vec::new();
        let read = std::io::Read::read_to_end(&mut std::io::Read::take(request.as_reader(), 1 << 20), &mut raw);
        let body: Result<Value, String> = match read {
            Ok(_) if raw.is_empty() => Ok(json!({})),
            Ok(_) => serde_json::from_slice(&raw).map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        let path = url.split('?').next().unwrap_or("").to_string();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body.and_then(|b| post(&path, &b, &mut after))))
            .unwrap_or_else(|_| Err("unexpected error".into()))
            .unwrap_or_else(|e| error(500, e))
    } else if *request.method() == Method::Get {
        std::panic::catch_unwind(|| get(&url)).unwrap_or_else(|_| error(500, "unexpected error"))
    } else {
        error(404, "not found")
    };
    let head = |name: &str, value: &str| Header::from_bytes(name, value).expect("fixed header");
    let (code, kind, body, cache) = match reply {
        Reply::Json(code, v) => (code, "application/json", v.to_string().into_bytes(), "no-store"),
        Reply::Bytes(kind, b) => (200, kind, b.to_vec(), "no-store"),
        Reply::Png(b) => (200, "image/png", b, "private, max-age=3600"),
    };
    let response = Response::from_data(body).with_status_code(code).with_header(head("Content-Type", kind)).with_header(head("Cache-Control", cache));
    let _ = request.respond(response);
    if let Some(f) = after {
        std::thread::spawn(f);
    }
}

/// Serve until the process exits.
pub fn serve(server: Server) {
    for request in server.incoming_requests() {
        std::thread::spawn(move || handle(request));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_pages_may_call() {
        assert!(allowed("127.0.0.1:8765", 8765, false, "") && allowed("localhost:8765", 8765, true, "1"));
        assert!(!allowed("evil.example:8765", 8765, false, "") && !allowed("127.0.0.1:8765", 8765, true, "") && !allowed("", 8765, false, ""));
    }

    #[test]
    fn pages_and_queries() {
        assert!(matches!(page("/"), Some(Reply::Bytes("text/html; charset=utf-8", _))));
        assert!(page("/../Cargo.toml").is_none() && page("/api/now").is_none());
        let (path, q) = query("/api/history?range=5m&name=a%20b+c.exe&empty=&range=3d");
        assert_eq!((path.as_str(), q["range"].as_str(), q["name"].as_str(), q.contains_key("empty")), ("/api/history", "5m", "a b c.exe", false));
        assert_eq!(percent_decode("100%"), "100%");
    }
}
