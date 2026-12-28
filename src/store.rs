//! Where the data lives, config.json and history.db. Both files are the same format the Python version wrote.
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};

use rusqlite::Connection;
use serde_json::{json, Value};

use crate::win;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The name this program had before. Still needed to take over its data, install and running copy.
pub const OLD_NAME: &str = "RamCapper";
pub const MB: u64 = 1024 * 1024;
pub const MODULES: [&str; 6] = ["network", "storage", "installs", "limiter", "health", "gpu"];
pub const ACTIONS: [&str; 4] = ["notify", "trim", "cap", "terminate"];

pub struct Paths {
    pub exe: PathBuf,
    pub app_dir: PathBuf,
    pub data_dir: PathBuf,
    pub data_source: &'static str,
    pub db: PathBuf,
    pub cfg: PathBuf,
    pub port: u16,
}

static PATHS: OnceLock<Paths> = OnceLock::new();

pub fn paths() -> &'static Paths {
    PATHS.get_or_init(|| {
        let exe = win::exe_path();
        let app_dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
        let (data_dir, data_source) = data_dir(&app_dir);
        let port = win::env("RIGWARDEN_PORT").parse().unwrap_or(8765);
        Paths { db: data_dir.join("history.db"), cfg: data_dir.join("config.json"), exe, app_dir, data_dir, data_source, port }
    })
}

/// datadir.txt next to the exe, else in %APPDATA%\RigWarden, else the one RamCapper left behind.
pub fn pointers(app_dir: &Path) -> [PathBuf; 3] {
    let appdata = PathBuf::from(win::env_or("APPDATA", &app_dir.to_string_lossy()));
    [app_dir.join("datadir.txt"), appdata.join("RigWarden").join("datadir.txt"), appdata.join(OLD_NAME).join("datadir.txt")]
}

/// Where a file is built before it gets its real name, so a half-written one is never taken for the real one.
fn part(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    name.into()
}

/// Replace a file all at once: a crash or a full disk leaves the old one as it was.
pub fn write_whole(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = part(path);
    let mut file = std::fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut file, data)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(tmp, path)
}

/// Back the open database up to `to`; it only gets that name once the whole copy is there.
pub fn backup_whole(db: &Connection, to: &Path) -> Result<(), String> {
    let tmp = part(to);
    let _ = std::fs::remove_file(&tmp); // left by an earlier attempt
    db.backup(rusqlite::MAIN_DB, &tmp, None).map_err(|e| e.to_string())?;
    std::fs::rename(tmp, to).map_err(|e| e.to_string())
}

/// Copy history and settings from one data folder to another, never overwriting. The originals stay.
/// All or nothing: if one file cannot be copied, none appears, so it can simply be tried again.
pub fn copy_data(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    let wanted = |name: &&str| from.join(name).exists() && !to.join(name).exists();
    let database = wanted(&"history.db");
    // the two side files only make sense next to the database they came with
    let names: Vec<&str> = ["history.db-wal", "history.db-shm", "config.json", "history.db"]
        .into_iter()
        .filter(|name| wanted(name) && (database || !name.starts_with("history.db-")))
        .collect();
    let copied = names.iter().try_for_each(|name| std::fs::copy(from.join(name), part(&to.join(name))).map(drop));
    if let Err(e) = copied {
        for name in &names {
            let _ = std::fs::remove_file(part(&to.join(name)));
        }
        return Err(e);
    }
    names.iter().try_for_each(|name| std::fs::rename(part(&to.join(name)), to.join(name)))
}

/// First run after the rename: bring RamCapper's data along. Does nothing once this folder has its own.
pub fn import_data(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.join("history.db").exists() || to.join("config.json").exists() {
        return Ok(());
    }
    copy_data(from, to)
}

pub fn install_dir() -> PathBuf {
    match win::env("RIGWARDEN_INSTALL_DIR") {
        d if !d.is_empty() => PathBuf::from(d), // override for testing
        _ => PathBuf::from(win::env_or("ProgramFiles", r"C:\Program Files")).join("RigWarden"),
    }
}

/// Compare two paths the way Windows does.
pub fn same_path(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| absolute(p).to_string_lossy().trim_end_matches('\\').to_lowercase();
    n(a) == n(b)
}

pub fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Next to the program, unless that folder is not writable or this is the installed copy: then %APPDATA%\RigWarden.
fn default_dir(app_dir: &Path) -> PathBuf {
    let appdata = PathBuf::from(win::env_or("APPDATA", &app_dir.to_string_lossy())).join("RigWarden");
    if same_path(app_dir, &install_dir()) {
        return appdata;
    }
    let probe = app_dir.join(".rc_write_test");
    match std::fs::write(&probe, "") {
        Ok(()) => {
            let _ = std::fs::remove_file(probe);
            app_dir.to_path_buf()
        }
        Err(_) => appdata,
    }
}

/// --data DIR > RIGWARDEN_DATA > datadir.txt > the program's folder.
fn data_dir(app_dir: &Path) -> (PathBuf, &'static str) {
    let args: Vec<String> = std::env::args().collect();
    let mut arg = args.iter().find_map(|a| a.strip_prefix("--data=").map(str::to_string));
    if arg.is_none() {
        arg = args.iter().position(|a| a == "--data").and_then(|i| args.get(i + 1).cloned());
    }
    let mut source = "arg";
    let mut arg = arg.filter(|a| !a.is_empty());
    if arg.is_none() {
        source = "env";
        arg = Some(win::env("RIGWARDEN_DATA")).filter(|a| !a.is_empty());
    }
    if arg.is_none() {
        source = "setting";
        arg = pointers(app_dir).iter().filter_map(|p| std::fs::read_to_string(p).ok()).map(|s| s.trim().to_string()).find(|s| !s.is_empty());
    }
    let dir = match arg {
        Some(a) => absolute(Path::new(&win::expand(&a))),
        None => {
            source = "default";
            default_dir(app_dir)
        }
    };
    let _ = std::fs::create_dir_all(&dir);
    (dir, source)
}

// ---------------------------------------------------------------- config
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner()) // a panicked thread must not stop the monitor
}

fn default_cfg() -> Value {
    json!({"rules": [], "global": {"enabled": false, "threshold": 90, "cooldown": 60},
           "modules": {"network": false, "storage": false, "installs": false}})
}

/// Fill in whatever an older config.json lacks.
pub fn upgrade_cfg(mut c: Value) -> Value {
    let Some(o) = c.as_object_mut() else { return default_cfg() };
    let d = default_cfg();
    for key in ["rules", "global", "modules"] {
        o.entry(key).or_insert_with(|| d[key].clone());
    }
    o.entry("netrules").or_insert_with(|| json!([]));
    o.entry("minibar").or_insert_with(|| json!("hidden"));
    if o.get("minibar_v") != Some(&json!(2)) {
        // one-time: the old default "only when minimized" -> "whenever the window is hidden"
        if o.get("minibar") == Some(&json!("minimized")) {
            o.insert("minibar".into(), json!("hidden"));
        }
        o.insert("minibar_v".into(), json!(2));
    }
    o.entry("notch_side").or_insert_with(|| json!("bottom"));
    o.entry("notch_behavior").or_insert_with(|| json!("fixed"));
    o.entry("notch_opacity").or_insert_with(|| json!(100));
    o.entry("first_run_done").or_insert_with(|| json!(true));
    o.entry("window_maximized").or_insert_with(|| json!(true));
    c
}

/// The settings in `path`. A file that cannot be understood is copied to config.bad.json first (then true),
/// because the next save replaces it.
fn load_cfg(path: &Path) -> (Value, bool) {
    let bytes = match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (default_cfg(), false),
        read => read.unwrap_or_default(),
    };
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes); // Notepad's byte-order mark
    match serde_json::from_slice::<Value>(text) {
        Ok(c) if c.is_object() => (upgrade_cfg(c), false),
        _ => (default_cfg(), std::fs::copy(path, path.with_file_name("config.bad.json")).is_ok()),
    }
}

pub static CFG: LazyLock<Mutex<Value>> = LazyLock::new(|| {
    let (c, kept) = load_cfg(&paths().cfg);
    if kept {
        // on its own thread: whoever asked for the settings may be holding the database
        std::thread::spawn(|| log_event("info", "settings", "config.json could not be read. It was kept as config.bad.json and the default settings are in use."));
    }
    Mutex::new(c)
});

pub fn cfg() -> MutexGuard<'static, Value> {
    lock(&CFG)
}

pub fn save_cfg(c: &Value) -> std::io::Result<()> {
    write_whole(&paths().cfg, serde_json::to_string_pretty(c)?.as_bytes())
}

/// Whether a feature is switched on. Network, storage and installs start off; the others are on until switched off.
pub fn feature_on(c: &Value, name: &str) -> bool {
    c["modules"][name].as_bool().unwrap_or(!matches!(name, "network" | "storage" | "installs"))
}

pub fn module_on(name: &str) -> bool {
    feature_on(&cfg(), name)
}

/// Python's int(): numbers (truncated) and numeric strings; anything else is an error.
pub fn int(v: &Value, default: i64) -> Result<i64, String> {
    match v {
        Value::Null => Ok(default),
        Value::Bool(b) => Ok(*b as i64),
        Value::Number(n) => Ok(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(default as f64) as i64)),
        Value::String(s) => s.trim().parse().map_err(|_| format!("not a number: {s:?}")),
        _ => Err("not a number".into()),
    }
}

pub fn truthy(v: &Value, default: bool) -> bool {
    match v {
        Value::Null => default,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Validate the rules and auto-trim settings a page sends. Only these two keys come back.
pub fn clean_cfg(c: &Value) -> Result<Value, String> {
    let mut rules = Vec::new();
    for r in c["rules"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let name = text(&r["name"]).trim().to_lowercase();
        let action = r["action"].as_str().unwrap_or("");
        if name.is_empty() || !ACTIONS.contains(&action) {
            continue;
        }
        let id = text(&r["id"]);
        rules.push(json!({
            "id": if id.is_empty() { win::hex_id() } else { id },
            "name": name,
            "limit_mb": int(&r["limit_mb"], 1024)?.clamp(50, 4_000_000),
            "action": action,
            "enabled": truthy(&r["enabled"], true),
            "grace": int(&r["grace"], 3)?.clamp(1, 60),
        }));
    }
    let g = &c["global"];
    Ok(json!({"rules": rules, "global": {
        "enabled": truthy(&g["enabled"], false),
        "threshold": int(&g["threshold"], 90)?.clamp(50, 99),
        "cooldown": int(&g["cooldown"], 60)?.clamp(15, 3600),
    }}))
}

// ---------------------------------------------------------------- storage
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sys(ts INTEGER, used INTEGER, total INTEGER, commit_used INTEGER);
CREATE TABLE IF NOT EXISTS app(ts INTEGER, name TEXT, rss INTEGER, procs INTEGER);
CREATE TABLE IF NOT EXISTS events(id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER, kind TEXT, app TEXT, detail TEXT);
CREATE TABLE IF NOT EXISTS devices(mac TEXT PRIMARY KEY, ip TEXT, host TEXT, first_seen INTEGER, last_seen INTEGER);
CREATE TABLE IF NOT EXISTS installs_log(id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER, kind TEXT, pid TEXT, name TEXT, version TEXT, publisher TEXT, location TEXT, detail TEXT);
CREATE INDEX IF NOT EXISTS sys_ts ON sys(ts);
CREATE INDEX IF NOT EXISTS app_ts ON app(ts);
";

pub fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    db.execute_batch(SCHEMA)?;
    for col in ["vendor", "kind", "label"] {
        // the devices table grew these columns after v1.0
        let _ = db.execute(&format!("ALTER TABLE devices ADD COLUMN {col} TEXT DEFAULT ''"), []);
    }
    Ok(db)
}

/// The one writer. None once it has been closed (quitting / installing).
pub static DB: LazyLock<Mutex<Option<Connection>>> = LazyLock::new(|| {
    Mutex::new(match open_db(&paths().db) {
        Ok(db) => Some(db),
        Err(e) => {
            eprintln!("cannot open history.db: {e}");
            None
        }
    })
});

pub fn with_db<T>(f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, String> {
    match lock(&DB).as_ref() {
        Some(db) => f(db).map_err(|e| e.to_string()),
        None => Err("database is closed".into()),
    }
}

pub fn close_db() {
    lock(&DB).take();
}

/// A separate connection for reading, so queries never wait for the sampler.
pub fn read_db() -> Result<Connection, String> {
    with_db(|_| Ok(()))?; // makes sure the schema exists
    let db = Connection::open(&paths().db).map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    Ok(db)
}

pub fn insert_event(db: &Connection, kind: &str, app: &str, detail: &str) -> rusqlite::Result<usize> {
    db.execute("INSERT INTO events(ts,kind,app,detail) VALUES(?,?,?,?)", (win::now() as i64, kind, app, detail))
}

pub fn log_event(kind: &str, app: &str, detail: &str) {
    if let Err(e) = with_db(|db| insert_event(db, kind, app, detail)) {
        eprintln!("event not saved: {e}");
    }
    if kind != "info" {
        crate::pill::flash(&format!("{app}: {detail}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_keep_their_defaults_until_switched() {
        let old = json!({"modules": {"network": false, "storage": false, "installs": false}});
        for name in ["limiter", "health", "gpu"] {
            assert!(feature_on(&old, name), "{name} must stay on for settings saved before it had a switch");
        }
        for name in ["network", "storage", "installs"] {
            assert!(!feature_on(&old, name) && !feature_on(&json!({}), name));
        }
        assert!(!feature_on(&json!({"modules": {"limiter": false}}), "limiter"));
    }

    #[test]
    fn old_data_is_imported_once_and_left_in_place() {
        let base = std::env::temp_dir().join(format!("rw-import-{}", std::process::id()));
        let (old, new) = (base.join("old"), base.join("new"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("history.db"), "history").unwrap();
        std::fs::write(old.join("config.json"), "settings").unwrap();
        import_data(&old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(new.join("config.json")).unwrap(), "settings");
        assert!(old.join("history.db").exists());
        std::fs::remove_file(new.join("config.json")).unwrap();
        import_data(&old, &new).unwrap(); // it has its own history now: old settings must not come back
        assert!(!new.join("config.json").exists());
        let _ = std::fs::remove_dir_all(base);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rw-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_settings_file_we_cannot_read_is_kept() {
        let dir = scratch("bad-config");
        let (path, bad) = (dir.join("config.json"), dir.join("config.bad.json"));
        assert!(!load_cfg(&path).1 && !bad.exists()); // no file yet: nothing to keep
        std::fs::write(&path, b"\xef\xbb\xbf{\"rules\": [1]}").unwrap();
        assert_eq!(load_cfg(&path).0["rules"], json!([1])); // a byte-order mark is fine
        for broken in [&b"{\"rules\": ["[..], b"[1]", b"\xff\xfe{\0}\0"] {
            std::fs::write(&path, broken).unwrap();
            let (c, kept) = load_cfg(&path);
            assert!(kept && c["rules"] == json!([]));
            assert_eq!(std::fs::read(&bad).unwrap(), broken);
        }
        write_whole(&path, b"{}").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
        assert!(!part(&path).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_copy_leaves_nothing_and_can_be_retried() {
        let dir = scratch("half-copy");
        let (old, new) = (dir.join("old"), dir.join("new"));
        std::fs::create_dir_all(old.join("config.json")).unwrap(); // a folder cannot be copied as a file
        std::fs::write(old.join("history.db"), "history").unwrap();
        assert!(import_data(&old, &new).is_err());
        assert_eq!(std::fs::read_dir(&new).unwrap().count(), 0);
        std::fs::remove_dir(old.join("config.json")).unwrap();
        std::fs::write(old.join("config.json"), "settings").unwrap();
        import_data(&old, &new).unwrap();
        assert!(new.join("history.db").exists() && new.join("config.json").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_backup_is_complete_or_absent() {
        let dir = scratch("backup");
        let (from, to) = (dir.join("a.db"), dir.join("b.db"));
        let db = open_db(&from).unwrap();
        insert_event(&db, "info", "x", "kept").unwrap();
        std::fs::write(part(&to), "half a database from last time").unwrap();
        backup_whole(&db, &to).unwrap();
        let detail: String = Connection::open(&to).unwrap().query_row("SELECT detail FROM events", [], |r| r.get(0)).unwrap();
        assert_eq!(detail, "kept");
        assert!(!part(&to).exists());
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn config_is_cleaned() {
        let c = clean_cfg(&json!({"rules": [
            {"name": " Chrome.EXE ", "action": "trim", "limit_mb": "10", "grace": 999},
            {"name": "x.exe", "action": "format-disk"},
            {"name": "", "action": "notify"}],
            "global": {"enabled": 1, "threshold": 5, "cooldown": 99999}, "extra": true}))
        .unwrap();
        assert_eq!(c["rules"].as_array().unwrap().len(), 1);
        let r = &c["rules"][0];
        assert_eq!((r["name"].as_str().unwrap(), r["limit_mb"].as_i64().unwrap(), r["grace"].as_i64().unwrap()), ("chrome.exe", 50, 60));
        assert_eq!(r["id"].as_str().unwrap().len(), 8);
        assert_eq!(c["global"], json!({"enabled": true, "threshold": 50, "cooldown": 3600}));
        assert!(c.get("extra").is_none());
        assert!(clean_cfg(&json!({"global": {"threshold": "lots"}})).is_err());
    }

    #[test]
    fn old_config_is_upgraded() {
        let c = upgrade_cfg(json!({"rules": [], "minibar": "minimized"}));
        assert_eq!((c["minibar"].as_str().unwrap(), c["minibar_v"].as_i64().unwrap(), c["notch_side"].as_str().unwrap()), ("hidden", 2, "bottom"));
    }
}
