//! Install monitor (opt-in): what gets installed, updated or removed, what each installer adds and what an uninstall leaves behind.
//! Everything is read-only; nothing is deleted.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};
use windows_sys::Win32::System::Registry::*;

use crate::store::{self, lock, log_event};
use crate::{icons, procs, storage, win};

const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const SCAN_EVERY: Duration = Duration::from_secs(3);
const NOISE: [&str; 20] = ["temp", "tmp", "microsoft", "packages", "crashdumps", "d3dscache", "package cache", "windowsapps", "programs", "pip",
    "npm-cache", "windows", "local", "locallow", "comms", "publishers", "history", "cache", "caches", "logs"];

macro_rules! regex {
    ($re:expr) => {{
        static R: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());
        &*R
    }};
}

#[derive(Clone, Default)]
struct Program {
    id: String,
    name: String,
    version: String,
    publisher: String,
    location: String,
    uninstall: String,
    size: u64,
    ts: f64,
    icon: String,
}

#[derive(Default)]
struct Snapshot {
    dirs: BTreeMap<String, BTreeSet<String>>,
    run: BTreeMap<String, String>,
    shortcuts: BTreeSet<String>,
    services: BTreeSet<String>,
    tasks: BTreeSet<String>,
    reg: BTreeSet<String>,
}

struct Session {
    base: Snapshot,
    names: BTreeSet<String>,
    added: Vec<i64>,
    last: f64,
}

#[derive(Default)]
struct Inst {
    programs: BTreeMap<String, Program>,
    primed: bool,
    on: bool,
    session: Option<Session>,
    last_snap: f64,
    /// installer processes seen right now
    installing: Vec<String>,
    scanned: f64,
    snapshots: VecDeque<(f64, Arc<Snapshot>)>,
}

static INST: LazyLock<Mutex<Inst>> = LazyLock::new(Default::default);

fn roots() -> Vec<String> {
    let local = win::env("LOCALAPPDATA");
    let mut out: Vec<String> = Vec::new();
    for p in [win::env_or("ProgramFiles", r"C:\Program Files"), win::env("ProgramFiles(x86)"), win::env_or("ProgramData", r"C:\ProgramData"),
        local.clone(), win::env("APPDATA"), if local.is_empty() { String::new() } else { format!(r"{local}\Programs") }]
    {
        if !p.is_empty() && Path::new(&p).is_dir() && !out.iter().any(|o| o.eq_ignore_ascii_case(&p)) {
            out.push(p);
        }
    }
    out
}

/// Installed programs from the Uninstall registry keys (machine 64/32-bit views and the current user).
fn read_programs() -> BTreeMap<String, Program> {
    let mut out = BTreeMap::new();
    for (hive, view, tag) in [(HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "HKLM"), (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, "HKLM32"), (HKEY_CURRENT_USER, 0, "HKCU")] {
        let Some(root) = Key::open(hive, UNINSTALL, KEY_READ | view) else { continue };
        for sub in root.subkeys() {
            let Some(k) = Key::open(hive, &format!(r"{UNINSTALL}\{sub}"), KEY_READ | view) else { continue };
            let name = k.string("DisplayName").trim().to_string();
            let release = k.string("ReleaseType");
            if name.is_empty()
                || k.value("SystemComponent").is_some_and(|v| v.number() == 1)
                || !k.string("ParentKeyName").is_empty()
                || ["Update", "Hotfix", "Security Update"].contains(&release.as_str())
            {
                continue;
            }
            let date = k.string("InstallDate");
            let ts = parse_date(&date).unwrap_or_else(|| k.last_write());
            let id = format!("{tag}|{sub}");
            out.insert(id.clone(), Program {
                id,
                name,
                version: k.string("DisplayVersion"),
                publisher: k.string("Publisher"),
                location: k.string("InstallLocation").trim_matches(['"', ' ']).to_string(),
                uninstall: k.string("UninstallString"),
                size: k.value("EstimatedSize").map(|v| v.number()).unwrap_or(0) * 1024,
                ts,
                icon: k.string("DisplayIcon"),
            });
        }
    }
    out
}

use crate::win::Key;

/// The registry's "YYYYMMDD" as local midnight.
fn parse_date(d: &str) -> Option<f64> {
    if d.len() != 8 || !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    win::local_midnight(d[..4].parse().ok()?, d[4..6].parse().ok()?, d[6..].parse().ok()?)
}

/// Every file below `base`, relative to it.
fn files_below(base: &Path, ext: Option<&[&str]>, out: &mut BTreeSet<String>) {
    let mut todo = vec![base.to_path_buf()];
    while let Some(dir) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => todo.push(e.path()),
                Ok(_) => {
                    let name = e.file_name().to_string_lossy().to_lowercase();
                    if ext.is_none_or(|x| x.iter().any(|x| name.ends_with(x))) {
                        if let Ok(rel) = e.path().strip_prefix(base) {
                            out.insert(rel.to_string_lossy().into_owned());
                        }
                    }
                }
                Err(_) => {}
            }
        }
    }
}

/// Cheap picture of everything an installer typically touches.
fn snapshot() -> Snapshot {
    let mut s = Snapshot::default();
    for root in roots() {
        if let Ok(entries) = std::fs::read_dir(&root) {
            s.dirs.insert(root, entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect());
        }
    }
    for (hive, hive_name) in [(HKEY_LOCAL_MACHINE, "HKLM"), (HKEY_CURRENT_USER, "HKCU")] {
        for sub in [r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run", r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run"]
        {
            let Some(k) = Key::read(hive, sub) else { continue };
            let leaf = sub.rsplit('\\').next().unwrap_or(sub);
            for name in k.value_names() {
                let value: String = k.string(&name).chars().take(300).collect();
                s.run.insert(format!(r"{hive_name}\{leaf}\{name}"), value);
            }
        }
    }
    for base in [win::env("APPDATA"), win::env("ProgramData")] {
        files_below(&Path::new(&base).join(r"Microsoft\Windows\Start Menu\Programs"), Some(&[".lnk", ".url"]), &mut s.shortcuts);
    }
    if let Some(k) = Key::read(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Services") {
        s.services = k.subkeys().into_iter().collect();
    }
    let tasks = Path::new(&win::env_or("SystemRoot", r"C:\Windows")).join(r"System32\Tasks");
    files_below(&tasks, None, &mut s.tasks);
    for (hive, path, label) in [(HKEY_LOCAL_MACHINE, "SOFTWARE", r"HKLM\SOFTWARE"), (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node", r"HKLM\SOFTWARE\WOW6432Node"),
        (HKEY_CURRENT_USER, "SOFTWARE", r"HKCU\SOFTWARE")]
    {
        if let Some(k) = Key::read(hive, path) {
            s.reg.extend(k.subkeys().into_iter().map(|n| format!(r"{label}\{n}")));
        }
    }
    s
}

/// What appeared between two snapshots.
fn diff(old: &Snapshot, new: &Snapshot) -> Value {
    let mut folders = Vec::new();
    for (root, names) in &new.dirs {
        let Some(before) = old.dirs.get(root) else { continue };
        for n in names.difference(before) {
            let low = n.to_lowercase();
            if !NOISE.contains(&low.as_str()) && !n.starts_with('~') && !low.ends_with(".tmp") {
                folders.push(format!(r"{root}\{n}"));
            }
        }
    }
    let startup: Vec<String> = new.run.iter().filter(|(k, _)| !old.run.contains_key(*k)).map(|(k, v)| format!("{k} = {v}")).collect();
    let services: Vec<String> = new
        .services
        .difference(&old.services)
        .map(|n| match Key::read(HKEY_LOCAL_MACHINE, &format!(r"SYSTEM\CurrentControlSet\Services\{n}")) {
            Some(k) => {
                let display = k.value("DisplayName").map(|v| v.text()).unwrap_or_else(|| n.clone());
                format!("{n} - {display} {}", k.string("ImagePath")).trim().chars().take(200).collect()
            }
            None => n.clone(),
        })
        .collect();
    let added = |a: &BTreeSet<String>, b: &BTreeSet<String>| b.difference(a).cloned().collect::<Vec<_>>();
    let mut fp = serde_json::Map::new();
    for (key, mut list) in [("folders", folders), ("startup", startup), ("shortcuts", added(&old.shortcuts, &new.shortcuts)), ("services", services),
        ("tasks", added(&old.tasks, &new.tasks)), ("registry", added(&old.reg, &new.reg))]
    {
        list.truncate(60);
        if !list.is_empty() {
            fp.insert(key.into(), json!(list));
        }
    }
    Value::Object(fp)
}

fn installer_procs() -> Vec<String> {
    let rx = regex!(r"(?i)^((setup|install|installer|instalar)[\w\-. ]*|[\w\-. ]*(setup|installer))\.exe$");
    let me = std::process::id();
    procs::list()
        .into_iter()
        .filter(|p| p.pid != me)
        .filter(|p| {
            let low = p.name.to_lowercase();
            if low == "msiexec.exe" {
                // " /v" is the always-running Windows Installer service
                procs::cmdline(p.pid).is_some_and(|c| !c.to_lowercase().contains(" /v"))
            } else if low.ends_with(".tmp") {
                procs::exe(p.pid).is_some_and(|e| e.to_lowercase().contains(r"\is-")) // Inno Setup unpacks to ...\is-XXXX.tmp\
            } else {
                rx.is_match(&p.name)
            }
        })
        .map(|p| p.name)
        .collect()
}

fn log(kind: &str, e: &Program, detail: Value) -> i64 {
    let id = store::with_db(|db| {
        db.execute("INSERT INTO installs_log(ts,kind,pid,name,version,publisher,location,detail) VALUES(?,?,?,?,?,?,?,?)",
            rusqlite::params![win::now() as i64, kind, e.id, e.name, e.version, e.publisher, e.location, detail.to_string()])?;
        let id = db.last_insert_rowid();
        db.execute("DELETE FROM installs_log WHERE id < ?", [id - 3000])?;
        Ok(id)
    })
    .unwrap_or(0);
    let verb = match kind {
        "installed" => "Installed",
        "updated" => "Updated",
        "uninstalled" => "Removed",
        other => other,
    };
    let mut text = verb.to_string();
    if !e.version.is_empty() {
        text += &format!(" {}", e.version);
    }
    if let Some(old) = detail["old_version"].as_str().filter(|s| !s.is_empty()) {
        text += &format!(" (was {old})");
    }
    log_event("install", &e.name, &text);
    id
}

fn detail_of(db: &rusqlite::Connection, sql: &str, param: &dyn rusqlite::ToSql) -> Value {
    db.query_row(sql, [param], |r| r.get::<_, Option<String>>(0))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &Value| v.is_object())
        .unwrap_or_else(|| json!({}))
}

fn update(row: i64, fields: Value) {
    let saved = store::with_db(|db| {
        let mut d = detail_of(db, "SELECT detail FROM installs_log WHERE id=?", &row);
        if let (Some(d), Some(f)) = (d.as_object_mut(), fields.as_object()) {
            d.extend(f.clone());
        }
        db.execute("UPDATE installs_log SET detail=? WHERE id=?", rusqlite::params![d.to_string(), row])
    });
    if let Err(e) = saved {
        eprintln!("install log: {e}");
    }
}

fn norm(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

/// After an uninstall: what is still lying around (read-only report).
fn leftovers(row: i64, entry: &Program) {
    let strip = regex!(r"\(.*?\)|\bv?\d[\d.]*\b|x64|x86|64-bit|32-bit");
    let (nn, pn) = (norm(&strip.replace_all(&entry.name, "")), norm(&entry.publisher));
    let mut left: Vec<Value> = Vec::new();
    let folder = |path: String, left: &mut Vec<Value>| {
        if Path::new(&path).is_dir() && !left.iter().any(|x| x["path"] == path.as_str()) {
            left.push(json!({"kind": "folder", "path": path}));
        }
    };
    if !entry.location.is_empty() {
        folder(entry.location.clone(), &mut left);
    }
    // what we saw this program create
    let seen = store::with_db(|db| {
        Ok(detail_of(db, "SELECT detail FROM installs_log WHERE pid=? AND kind='installed' AND detail LIKE '%folders%' ORDER BY id DESC LIMIT 1", &entry.id))
    })
    .unwrap_or_default();
    for f in seen["footprint"]["folders"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        folder(f.to_string(), &mut left);
    }
    for root in roots() {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        for child in entries.flatten() {
            let child = child.file_name().to_string_lossy().into_owned();
            if matches_folder(&norm(&child), &nn, &pn) {
                folder(format!(r"{root}\{child}"), &mut left);
            }
        }
    }
    let snap = snapshot();
    if nn.len() >= 5 {
        left.extend(snap.run.iter().filter(|(k, v)| norm(&format!("{k}{v}")).contains(&nn)).map(|(k, v)| json!({"kind": "startup", "detail": format!("{k} = {v}")})));
        left.extend(snap.shortcuts.iter().filter(|s| norm(s).contains(&nn)).map(|s| json!({"kind": "shortcut", "detail": s})));
    }
    for r in &snap.reg {
        let c = norm(r.rsplit('\\').next().unwrap_or(r));
        if c.len() >= 5 && nn.len() >= 5 && (c == nn || c == pn) && !c.contains("microsoft") {
            left.push(json!({"kind": "registry", "detail": r}));
        }
    }
    let found = left.len();
    left.truncate(40);
    update(row, json!({"leftovers": left}));
    if found > 0 {
        log_event("install", &entry.name, &format!("Leftovers found after uninstall: {found} item(s)"));
    }
}

/// Does a folder name look like it belongs to this program? (all arguments normalised)
fn matches_folder(folder: &str, name: &str, publisher: &str) -> bool {
    folder != "rigwarden"
        && folder.len() >= 5
        && name.len() >= 5
        && (folder == name
            || folder.contains(name)
            || (name.contains(folder) && folder.len() * 4 >= name.len() * 3)
            || (publisher.len() >= 5 && folder == publisher && folder.contains(&name[..4])))
}

fn later(seconds: u64, f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(seconds));
        f();
    });
}

fn changes(old: &BTreeMap<String, Program>, new: &BTreeMap<String, Program>, base: Option<Arc<Snapshot>>, session: Option<&mut Session>) {
    let mut session = session;
    for (k, e) in new.iter().filter(|(k, _)| !old.contains_key(*k)) {
        let _ = k;
        let row = log("installed", e, json!({}));
        match session.as_deref_mut() {
            Some(s) => s.added.push(row),
            // silent / system installs: compare with a snapshot from a few minutes ago
            None => {
                if let Some(base) = base.clone() {
                    later(20, move || update(row, json!({"footprint": diff(&base, &snapshot()), "approximate": true})));
                }
            }
        }
    }
    for (_, e) in old.iter().filter(|(k, _)| !new.contains_key(*k)) {
        let row = log("uninstalled", e, json!({}));
        let e = e.clone();
        later(20, move || leftovers(row, &e));
    }
    for (k, e) in new {
        if let Some(before) = old.get(k) {
            if e.version != before.version && !e.version.is_empty() {
                log("updated", e, json!({"old_version": before.version}));
            }
        }
    }
}

fn step() {
    if !store::module_on("installs") {
        let mut i = lock(&INST);
        if i.on {
            let snapshots = std::mem::take(&mut i.snapshots);
            *i = Inst { snapshots, ..Inst::default() };
        }
        return;
    }
    let now = win::now();
    let need_snapshot = {
        let mut i = lock(&INST);
        if !i.on {
            i.on = true;
            i.primed = false;
        }
        now - i.last_snap > 30.0 || i.snapshots.is_empty()
    };
    // the slow reads happen without the lock, so the page never waits for them
    let taken = need_snapshot.then(|| Arc::new(snapshot()));
    let installers = installer_procs();
    let session_base = (!installers.is_empty() && lock(&INST).session.is_none()).then(snapshot);
    let programs = read_programs();

    let mut i = lock(&INST);
    if let Some(s) = taken {
        i.snapshots.push_back((now, s));
        if i.snapshots.len() > 24 {
            i.snapshots.pop_front();
        }
        i.last_snap = now;
    }
    i.installing = installers.clone();
    if let Some(base) = session_base {
        i.session = Some(Session { base, names: BTreeSet::new(), added: Vec::new(), last: now });
    }
    if !installers.is_empty() {
        if let Some(s) = i.session.as_mut() {
            s.last = now;
            s.names.extend(installers.iter().cloned());
        }
    }
    i.scanned = now;
    if !i.primed {
        i.programs = programs; // what is installed right now is the baseline, not news
        i.primed = true;
        return;
    }
    let old = std::mem::replace(&mut i.programs, programs.clone());
    let base = i.snapshots.iter().find(|x| now - x.0 >= 45.0).or_else(|| i.snapshots.front()).map(|x| x.1.clone());
    let mut session = i.session.take();
    let finished = session.as_ref().is_some_and(|s| installers.is_empty() && now - s.last > 25.0);
    drop(i);
    changes(&old, &programs, base, session.as_mut());
    if finished {
        if let Some(s) = session.take() {
            record_footprint(s); // the installer has finished
        }
    }
    lock(&INST).session = session;
}

fn record_footprint(s: Session) {
    let fp = diff(&s.base, &snapshot());
    let names: Vec<&String> = s.names.iter().collect();
    if !s.added.is_empty() {
        for row in s.added {
            update(row, json!({"footprint": fp, "installer": names}));
        }
    } else if fp.as_object().is_some_and(|o| !o.is_empty()) {
        let joined: String = names.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ").chars().take(80).collect();
        let e = Program { id: format!("installer|{joined}"), name: format!("Installer ran: {joined}"), ..Program::default() };
        log("installer", &e, json!({"footprint": fp, "installer": names}));
    }
}

pub fn run_loop() {
    loop {
        std::thread::sleep(SCAN_EVERY);
        if std::panic::catch_unwind(step).is_err() {
            eprintln!("install monitor failed");
        }
    }
}

pub fn payload() -> Result<Value, String> {
    if !store::module_on("installs") {
        return Ok(json!({"enabled": false}));
    }
    let recent = win::now() - 7.0 * 86400.0;
    let db = store::read_db()?;
    let rows = db
        .prepare("SELECT id,ts,kind,pid,name,version,publisher,location,detail FROM installs_log ORDER BY id DESC LIMIT 300")
        .and_then(|mut q| {
            q.query_map([], |r| {
                let detail: Option<String> = r.get(8)?;
                Ok(json!({"id": r.get::<_, i64>(0)?, "ts": r.get::<_, i64>(1)?, "kind": r.get::<_, String>(2)?, "pid": r.get::<_, String>(3)?,
                          "name": r.get::<_, String>(4)?, "version": r.get::<_, String>(5)?, "publisher": r.get::<_, String>(6)?,
                          "location": r.get::<_, String>(7)?,
                          "detail": detail.and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or_else(|| json!({}))}))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(|e| e.to_string())?;
    let i = lock(&INST);
    let programs: Vec<Value> = i
        .programs
        .values()
        .map(|e| json!({"id": e.id, "name": e.name, "version": e.version, "publisher": e.publisher, "location": e.location, "size": e.size, "ts": e.ts,
                        "can_uninstall": !e.uninstall.is_empty(), "recent": e.ts > recent}))
        .collect();
    Ok(json!({"enabled": true, "primed": i.primed, "scanned": i.scanned, "programs": programs, "log": rows, "installing": i.installing}))
}

fn program(id: &str) -> Option<Program> {
    lock(&INST).programs.get(id).cloned()
}

/// MSI entries often register "modify" (/I); ask for Windows' own uninstall instead.
fn uninstall_command(registered: &str) -> String {
    let cmd = registered.trim();
    if regex!(r#"(?i)^"?msiexec(\.exe)?"?\s+/i"#).is_match(cmd) {
        regex!(r"(?i)/i").replacen(cmd, 1, "/X").into_owned()
    } else {
        cmd.to_string()
    }
}

pub fn uninstall(id: &str) -> Result<(), String> {
    let e = program(id).filter(|e| !e.uninstall.is_empty()).ok_or("This program has no uninstaller registered with Windows.")?;
    let mut c = std::process::Command::new(win::env_or("COMSPEC", "cmd.exe"));
    c.raw_arg(format!("/c \"{}\"", uninstall_command(&e.uninstall)));
    if !win::spawn(c, win::DETACHED) {
        return Err("Could not start the uninstaller.".into());
    }
    log_event("install", &e.name, "Started its uninstaller");
    Ok(())
}

/// DisplayIcon looks like  "C:\app\app.exe",0  /  C:\app\app.ico  /  C:\Windows\Installer\{GUID}\icon.exe,-12
fn icon_from_spec(spec: &str) -> Option<Vec<u8>> {
    let spec = win::expand(spec);
    let m = regex!(r#"^\s*"?([^",]+?)"?\s*(?:,\s*(-?\d+))?\s*$"#).captures(&spec)?;
    let file = m.get(1)?.as_str();
    if !Path::new(file).is_file() {
        return None;
    }
    icons::extract(file, m.get(2).and_then(|i| i.as_str().parse().ok()).unwrap_or(0))
}

/// The program's main executable inside its install folder (skips uninstallers and helpers).
fn best_exe(folder: &Path, name: &str) -> Option<PathBuf> {
    let skip = regex!(r"^(unins|uninst|setup|install|update|crash|helper|vc_redist|dxsetup)");
    let nn = norm(name);
    let mut found: Vec<(bool, u64, PathBuf)> = Vec::new();
    for base in [folder.to_path_buf(), folder.join("bin")] {
        let Ok(entries) = std::fs::read_dir(&base) else { continue };
        for e in entries.flatten() {
            let file = e.file_name().to_string_lossy().to_lowercase();
            let Some(stem) = file.strip_suffix(".exe") else { continue };
            if skip.is_match(&file) {
                continue;
            }
            let stem = norm(stem);
            let like = stem.len() >= 3 && (nn.contains(&stem) || norm(&file).contains(&nn[..nn.len().min(6)]));
            found.push((like, e.metadata().map(|m| m.len()).unwrap_or(0), e.path()));
        }
    }
    found.into_iter().max_by_key(|f| (f.0, f.1)).map(|f| f.2)
}

fn extract(path: &Path) -> Option<Vec<u8>> {
    icons::extract(&path.to_string_lossy(), 0)
}

fn find_icon(e: &Program) -> Option<Vec<u8>> {
    if let Some(png) = icon_from_spec(&e.icon) {
        return Some(png);
    }
    if !e.location.is_empty() && Path::new(&e.location).is_dir() {
        if let Some(png) = best_exe(Path::new(&e.location), &e.name).and_then(|x| extract(&x)) {
            return Some(png);
        }
    }
    // Windows Installer (MSI) products keep their icon in C:\Windows\Installer\{GUID}\
    let guid = regex!(r"\{[0-9A-Fa-f]{8}-(?:[0-9A-Fa-f]{4}-){3}[0-9A-Fa-f]{12}\}")
        .find(&e.uninstall)
        .or_else(|| regex!(r"\{[0-9A-Fa-f-]{36}\}").find(&e.id));
    if let Some(g) = guid {
        let folder = Path::new(&win::env_or("SystemRoot", r"C:\Windows")).join("Installer").join(g.as_str());
        let mut files: Vec<String> = std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        files.sort_by_key(|f| (!f.to_lowercase().ends_with(".ico"), f.clone()));
        let png = files.iter().filter(|f| f.to_lowercase().ends_with(".ico") || f.to_lowercase().ends_with(".exe")).find_map(|f| extract(&folder.join(f)));
        if png.is_some() {
            return png;
        }
    }
    let command = win::expand(&e.uninstall);
    let exe = PathBuf::from(regex!(r#"(?i)^\s*"?([^"]+?\.exe)"#).captures(&command)?.get(1)?.as_str());
    if !exe.is_file() || exe.to_string_lossy().to_lowercase().contains("msiexec") {
        return None;
    }
    let folder = exe.parent()?;
    let main = best_exe(folder, &e.name).or_else(|| {
        // Squirrel-style apps (Discord, Slack…): the real exe is in app-<version>\
        let mut versions: Vec<String> = std::fs::read_dir(folder).ok()?.flatten().map(|d| d.file_name().to_string_lossy().into_owned())
            .filter(|d| d.to_lowercase().starts_with("app-")).collect();
        versions.sort();
        versions.iter().rev().find_map(|v| best_exe(&folder.join(v), &e.name))
    });
    main.and_then(|x| extract(&x)).or_else(|| extract(&exe))
}

/// The program's real icon as PNG bytes, or None (the page then shows a letter badge).
pub fn icon(id: &str) -> Option<Vec<u8>> {
    static CACHE: LazyLock<Mutex<HashMap<String, Option<Vec<u8>>>>> = LazyLock::new(Default::default);
    let mut cache = lock(&CACHE);
    if let Some(png) = cache.get(id) {
        return png.clone();
    }
    let png = find_icon(&program(id)?);
    cache.insert(id.to_string(), png.clone());
    png
}

/// Open a folder in Explorer, but only one that belongs to what RigWarden tracks.
pub fn open_path(path: &str) -> Result<(), String> {
    let p = store::absolute(Path::new(path));
    let mut allowed = roots();
    allowed.extend(lock(&INST).programs.values().map(|e| e.location.clone()).filter(|l| Path::new(l).is_absolute()));
    if path.is_empty() || !p.is_dir() || !allowed.iter().any(|a| storage::within(&p, Path::new(a))) {
        return Err("That folder is not one RigWarden tracks.".into());
    }
    let mut c = std::process::Command::new("explorer");
    c.arg(p);
    win::spawn(c, 0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msi_modify_becomes_uninstall() {
        assert_eq!(uninstall_command(" MsiExec.exe /I{AB} "), "MsiExec.exe /X{AB}");
        assert_eq!(uninstall_command(r#""C:\i\unins000.exe" /silent"#), r#""C:\i\unins000.exe" /silent"#);
    }

    #[test]
    fn leftover_folder_matching() {
        assert!(matches_folder("discord", "discord", "") && matches_folder("mozillafirefox", "firefox", ""));
        assert!(!matches_folder("rigwarden", "rigwarden", "") && !matches_folder("code", "code", "") && !matches_folder("adobe", "photoshop", "adobe"));
    }

    #[test]
    fn diff_reports_only_news() {
        let mut old = Snapshot::default();
        old.dirs.insert("C:\\P".into(), ["a".to_string()].into());
        let mut new = Snapshot::default();
        new.dirs.insert("C:\\P".into(), ["a", "App", "temp", "~x", "y.tmp"].map(String::from).into());
        new.shortcuts.insert("App.lnk".into());
        assert_eq!(diff(&old, &new), json!({"folders": ["C:\\P\\App"], "shortcuts": ["App.lnk"]}));
    }
}
