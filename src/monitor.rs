//! The sampler, the limiter and the queries behind the Memory page.
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};

use serde_json::{json, Value};
use windows_sys::Win32::System::DataExchange::GetClipboardOwner;
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
use windows_sys::Win32::System::Threading::{PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA};
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

use crate::procs::{self, Proc};
use crate::store::{self, cfg, lock, log_event, MB};
use crate::{win, window};

const TICK: f64 = 2.0;
const PERSIST_EVERY: f64 = 5.0;
const RETENTION: i64 = 3 * 86400;
const TOP_STORE: usize = 12;
const CAP_MIN: u64 = 100 * MB;

pub const PROTECTED: [&str; 14] = [
    "system", "registry", "smss.exe", "csrss.exe", "wininit.exe", "services.exe", "lsass.exe", "winlogon.exe", "svchost.exe", "dwm.exe", "explorer.exe",
    "fontdrvhost.exe", "memory compression", "system idle process",
];

pub fn protected(name: &str) -> bool {
    PROTECTED.contains(&name) || name == "secure system" || name == "memcompression"
}

#[derive(Clone, Default)]
pub struct App {
    pub name: String,
    pub rss: u64,
    pub private: u64,
    /// (pid, working set)
    pub pids: Vec<(u32, u64)>,
    pub ui: u32,
    pub ui_shared: bool,
}

#[derive(Clone, Copy, Default)]
pub struct SysInfo {
    pub total: u64,
    pub used: u64,
    pub avail: u64,
    pub percent: f64,
    pub commit_used: u64,
    pub commit_limit: u64,
}

impl SysInfo {
    fn json(&self) -> Value {
        if self.total == 0 {
            return json!({});
        }
        json!({"total": self.total, "used": self.used, "avail": self.avail, "percent": self.percent,
               "commit_used": self.commit_used, "commit_limit": self.commit_limit})
    }
}

#[derive(Default)]
pub struct State {
    pub sys: SysInfo,
    pub apps: BTreeMap<String, App>,
    live: HashMap<String, VecDeque<(f64, u64)>>,
    /// pid -> (process start, cap in bytes)
    pub capped: HashMap<u32, (u64, u64)>,
    breach: HashMap<String, u32>,
    last_fire: HashMap<String, f64>,
    last_global: f64,
    last_persist: f64,
    last_prune: f64,
    last_cap_warn: f64,
    /// RigWarden's dashboard is drawn by a browser, so some msedge.exe / chrome.exe processes are "ours":
    /// pid -> "shared" (that browser also shows your own windows) | "dedicated" | "child".
    pub ui_owned: HashMap<u32, &'static str>,
}

pub static ST: LazyLock<Mutex<State>> = LazyLock::new(Default::default);

pub fn state() -> std::sync::MutexGuard<'static, State> {
    lock(&ST)
}

pub fn collect() -> BTreeMap<String, App> {
    let all = procs::list();
    let mut owned: HashMap<u32, &'static str> = HashMap::new();
    for (pid, shared) in window::ui_hosts() {
        owned.insert(pid, if shared { "shared" } else { "dedicated" });
        if pid == std::process::id() {
            owned.extend(procs::webview_children(&all).into_iter().map(|c| (c, "child"))); // not the other programs we start
        } else if !shared {
            owned.extend(procs::descendants(&all, pid).into_iter().map(|c| (c, "child")));
        }
    }
    let apps = group(&all, &owned);
    state().ui_owned = owned;
    apps
}

/// One entry per executable name.
fn group(all: &[Proc], owned: &HashMap<u32, &'static str>) -> BTreeMap<String, App> {
    let mut apps: BTreeMap<String, App> = BTreeMap::new();
    for p in all {
        let name = if p.name.is_empty() { format!("pid {}", p.pid) } else { p.name.to_lowercase() };
        let a = apps.entry(name.clone()).or_insert_with(|| App { name, ..App::default() });
        if let Some(mode) = owned.get(&p.pid) {
            a.ui += 1;
            a.ui_shared |= *mode == "shared";
        }
        a.rss += p.rss;
        a.private += p.private;
        a.pids.push((p.pid, p.rss));
    }
    apps
}

/// Processes that hold or serve the clipboard. Trimming them can drop delayed-render data / history,
/// so every trim and cap skips them.
pub fn clipboard_pids() -> HashSet<u32> {
    let mut pids = HashSet::new();
    unsafe {
        let hwnd = GetClipboardOwner();
        if !hwnd.is_null() {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 {
                pids.insert(pid);
            }
        }
    }
    // the svchost hosting the Clipboard User Service (clipboard history / cloud sync)
    for (name, pid) in procs::services() {
        let n = name.to_lowercase();
        if pid != 0 && (n.starts_with("cbdhsvc") || n.starts_with("cdpusersvc")) {
            pids.insert(pid);
        }
    }
    for p in procs::list() {
        if ["rdpclip.exe", "textinputhost.exe", "clipup.exe"].contains(&p.name.to_lowercase().as_str()) {
            pids.insert(p.pid);
        }
    }
    pids
}

fn with_quota(pid: u32, f: impl FnOnce(*mut core::ffi::c_void) -> bool) -> bool {
    procs::open(pid, PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA).is_some_and(|h| f(h.0))
}

pub fn trim_pid(pid: u32) -> bool {
    with_quota(pid, |h| unsafe { K32EmptyWorkingSet(h) != 0 })
}

fn cap_pid(pid: u32, max: u64) -> bool {
    with_quota(pid, |h| unsafe { SetProcessWorkingSetSizeEx(h, 204800, max as usize, 0x4) != 0 }) // QUOTA_LIMITS_HARDWS_MAX_ENABLE
}

/// Back to Windows' default, soft working-set sizes. (Passing -1, -1 only trims and leaves a hard limit switched on.)
fn uncap_pid(pid: u32) {
    with_quota(pid, |h| unsafe { SetProcessWorkingSetSizeEx(h, 204800, 1_413_120, 0x2 | 0x8) != 0 }); // HARDWS MIN_DISABLE | MAX_DISABLE
}

/// Empty the working set of processes (all, or only those with that name). Returns (freed, ok, failed).
pub fn trim_apps(name: Option<&str>) -> (u64, u32, u32) {
    let (mut freed, mut ok, mut failed) = (0, 0, 0);
    let skip = clipboard_pids();
    for p in procs::list() {
        if p.pid == 0 || p.pid == 4 || skip.contains(&p.pid) || name.is_some_and(|n| p.name.to_lowercase() != n) {
            continue;
        }
        if trim_pid(p.pid) {
            ok += 1;
            if let Some((rss, _)) = procs::memory(p.pid) {
                freed += p.rss.saturating_sub(rss);
            }
        } else {
            failed += 1;
        }
    }
    (freed, ok, failed)
}

/// May this process be ended? Never ourselves, the system, or our own dashboard window.
fn killable(pid: u32, name: &str, ui: Option<&&str>) -> bool {
    pid != std::process::id() && pid != 0 && pid != 4 && !matches!(ui, Some(&"dedicated") | Some(&"child")) && !protected(&name.to_lowercase())
}

pub fn kill_procs(pids: &[u32]) -> u32 {
    let owned = state().ui_owned.clone();
    let names = procs::names();
    pids.iter()
        .filter(|&&pid| names.get(&pid).is_some_and(|n| killable(pid, n, owned.get(&pid))))
        .filter(|&&pid| procs::kill(pid))
        .count() as u32
}

fn rule_i64(r: &Value, key: &str) -> u64 {
    r[key].as_i64().unwrap_or(0).max(0) as u64
}

fn apply_caps(rule: &Value, a: &App, wanted: &mut HashSet<u32>) {
    let limit = rule_i64(rule, "limit_mb") * MB;
    let per = CAP_MIN.max(limit / a.pids.len().max(1) as u64);
    let (mut new, mut fail) = (0, 0);
    let skip = clipboard_pids();
    for &(pid, _) in &a.pids {
        if skip.contains(&pid) {
            continue;
        }
        let Some(born) = procs::created(pid) else { continue };
        let current = state().capped.get(&pid).copied();
        if current.is_some_and(|(b, c)| b == born && (c.abs_diff(per) as f64) / (per as f64) < 0.1) {
            wanted.insert(pid);
            continue;
        }
        if cap_pid(pid, per) {
            state().capped.insert(pid, (born, per));
            wanted.insert(pid);
            new += 1;
        } else {
            fail += 1;
        }
    }
    let name = rule["name"].as_str().unwrap_or("");
    if new > 0 {
        log_event("cap", name, &format!("Hard cap of {} MB applied to {new} process(es) (limit {} MB total)", per / MB, rule_i64(rule, "limit_mb")));
    } else if fail > 0 && win::now() - state().last_cap_warn > 300.0 {
        state().last_cap_warn = win::now();
        log_event("info", name, &format!("Could not cap {fail} process(es) - access denied (try running RigWarden as administrator)"));
    }
}

fn run_limiter(now: f64, percent: f64, apps: &BTreeMap<String, App>) {
    let (rules, global) = {
        let c = cfg();
        (c["rules"].clone(), c["global"].clone())
    };
    let mut wanted = HashSet::new();
    for r in rules.as_array().map(Vec::as_slice).unwrap_or_default() {
        if !store::truthy(&r["enabled"], true) {
            continue;
        }
        let name = r["name"].as_str().unwrap_or("");
        let action = r["action"].as_str().unwrap_or("");
        let a = apps.get(name);
        if action == "cap" {
            if let Some(a) = a {
                apply_caps(r, a, &mut wanted);
            }
            continue;
        }
        let id = store::text(&r["id"]);
        let limit_mb = rule_i64(r, "limit_mb");
        let Some(a) = a.filter(|a| a.rss > limit_mb * MB) else {
            state().breach.insert(id, 0);
            continue;
        };
        let (breach, last) = {
            let mut s = state();
            let b = s.breach.entry(id.clone()).or_insert(0);
            *b += 1;
            let b = *b;
            (b, s.last_fire.get(&id).copied().unwrap_or(0.0))
        };
        let cooldown = match action {
            "notify" => 120.0,
            "trim" => 30.0,
            _ => 10.0,
        };
        if now - last < cooldown {
            continue;
        }
        let cur = a.rss / MB;
        let fired = || {
            state().last_fire.insert(id.clone(), now);
        };
        match action {
            "notify" => {
                fired();
                log_event("notify", name, &format!("{name} is using {cur} MB (limit {limit_mb} MB)"));
            }
            "trim" => {
                fired();
                let (freed, ok, _) = trim_apps(Some(name));
                if freed > 10 * MB {
                    log_event("trim", name, &format!("Over limit ({cur} MB > {limit_mb} MB): trimmed {ok} process(es), freed {} MB", freed / MB));
                }
            }
            "terminate" => {
                let grace = rule_i64(r, "grace");
                if u64::from(breach) >= grace {
                    fired();
                    let n = kill_procs(&a.pids.iter().map(|p| p.0).collect::<Vec<_>>());
                    log_event("kill", name, &format!("Over limit ({cur} MB > {limit_mb} MB) for {grace} checks: terminated {n} process(es)"));
                }
            }
            _ => {}
        }
    }
    // release caps that are no longer wanted
    let stale: Vec<(u32, u64)> = state().capped.iter().filter(|(pid, _)| !wanted.contains(pid)).map(|(p, c)| (*p, c.0)).collect();
    for (pid, born) in stale {
        state().capped.remove(&pid);
        if procs::created(pid) == Some(born) {
            uncap_pid(pid);
        }
    }
    let threshold = global["threshold"].as_f64().unwrap_or(90.0);
    let cooldown = global["cooldown"].as_f64().unwrap_or(60.0);
    if store::truthy(&global["enabled"], false) && percent >= threshold && now - state().last_global > cooldown {
        state().last_global = now;
        let before = procs::memory_status().avail;
        let (freed, ok, _) = trim_apps(None);
        let gain = procs::memory_status().avail.saturating_sub(before);
        log_event("auto", "system", &format!("RAM at {percent:.0}% (threshold {threshold:.0}%): trimmed {ok} processes, ~{} MB returned to Windows", freed.max(gain) / MB));
    }
}

fn tick() {
    let now = win::now();
    let ms = procs::memory_status();
    let apps = collect();
    let used = ms.total - ms.avail;
    let sys = SysInfo {
        total: ms.total,
        used,
        avail: ms.avail,
        percent: used as f64 / ms.total as f64 * 100.0,
        commit_used: ms.commit_total - ms.commit_avail,
        commit_limit: ms.commit_total,
    };
    {
        let mut s = state();
        s.sys = sys;
        s.apps = apps.clone();
        for (k, a) in &apps {
            let dq = s.live.entry(k.clone()).or_default();
            dq.push_back((now, a.rss));
            if dq.len() > 180 {
                dq.pop_front();
            }
        }
        s.live.retain(|k, dq| {
            if apps.contains_key(k) {
                return true;
            }
            dq.push_back((now, 0));
            if dq.len() > 180 {
                dq.pop_front();
            }
            dq.iter().rev().take(30).any(|&(_, v)| v != 0)
        });
    }
    if store::module_on("network") {
        crate::net::tick(now);
    }
    run_limiter(now, sys.percent, &apps);
    if now - state().last_persist >= PERSIST_EVERY {
        persist(now, &sys, &apps);
    }
}

fn persist(now: f64, sys: &SysInfo, apps: &BTreeMap<String, App>) {
    let prune = {
        let mut s = state();
        s.last_persist = now;
        let due = now - s.last_prune > 3600.0;
        if due {
            s.last_prune = now;
        }
        due
    };
    let ruled: HashSet<String> = cfg()["rules"].as_array().map(|r| r.iter().filter(|r| store::truthy(&r["enabled"], true)).map(|r| store::text(&r["name"])).collect()).unwrap_or_default();
    let mut top: Vec<&App> = apps.values().collect();
    top.sort_by_key(|a| std::cmp::Reverse(a.rss));
    let mut keep: BTreeMap<&str, &App> = top.iter().take(TOP_STORE).map(|a| (a.name.as_str(), *a)).collect();
    keep.extend(ruled.iter().filter_map(|n| apps.get(n)).map(|a| (a.name.as_str(), a)));
    let ts = now as i64;
    let saved = store::with_db(|db| {
        let tx = db.unchecked_transaction()?;
        tx.execute("INSERT INTO sys VALUES(?,?,?,?)", (ts, sys.used as i64, sys.total as i64, sys.commit_used as i64))?;
        for a in keep.values() {
            tx.execute("INSERT INTO app VALUES(?,?,?,?)", (ts, &a.name, a.rss as i64, a.pids.len() as i64))?;
        }
        if prune {
            for table in ["sys", "app", "events"] {
                tx.execute(&format!("DELETE FROM {table} WHERE ts<?"), [ts - RETENTION])?;
            }
        }
        tx.commit()
    });
    if let Err(e) = saved {
        eprintln!("history not saved: {e}");
    }
}

pub fn sampler() {
    loop {
        let start = win::now();
        // never let one bad sample stop the monitor and the limiter
        if std::panic::catch_unwind(tick).is_err() {
            eprintln!("sampler tick failed");
        }
        std::thread::sleep(std::time::Duration::from_secs_f64((TICK - (win::now() - start)).clamp(0.2, TICK)));
    }
}

pub fn release_caps() {
    let pids: Vec<u32> = state().capped.keys().copied().collect();
    for pid in pids {
        uncap_pid(pid);
    }
}

// ---------------------------------------------------------------- queries
fn range_seconds(range: &str) -> i64 {
    match range {
        "5m" => 300,
        "15m" => 900,
        "6h" => 21600,
        "24h" => 86400,
        "3d" => 259200,
        _ => 3600,
    }
}

fn bucket_for(secs: i64) -> i64 {
    5.max(secs / 240 / 5 * 5)
}

pub fn history(range: &str, name: Option<&str>) -> Result<Value, String> {
    let db = store::read_db()?;
    let total = state().sys.total;
    history_from(&db, win::now() as i64, range, name, total).map_err(|e| e.to_string())
}

fn history_from(db: &rusqlite::Connection, now: i64, range: &str, name: Option<&str>, live_total: u64) -> rusqlite::Result<Value> {
    let secs = range_seconds(range);
    let (start, b) = (now - secs, bucket_for(secs));
    let mut t: Vec<i64> = Vec::new();
    let mut used: Vec<i64> = Vec::new();
    let mut total: Option<i64> = None;
    let mut q = db.prepare("SELECT (ts/?1)*?1 bt, AVG(used), MAX(total) FROM sys WHERE ts>=?2 GROUP BY bt ORDER BY bt")?;
    let mut rows = q.query((b, start))?;
    while let Some(r) = rows.next()? {
        t.push(r.get(0)?);
        used.push(r.get::<_, f64>(1)? as i64);
        total = total.max(Some(r.get(2)?));
    }
    let idx: HashMap<i64, usize> = t.iter().enumerate().map(|(i, v)| (*v, i)).collect();
    let names: Vec<String> = match name {
        Some(n) => vec![n.to_string()],
        None => db
            .prepare("SELECT name FROM app WHERE ts>=? GROUP BY name ORDER BY SUM(rss) DESC LIMIT 8")?
            .query_map([start], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?,
    };
    let mut series: Vec<(String, Vec<i64>)> = Vec::new();
    let mut q = db.prepare("SELECT (ts/?1)*?1 bt, AVG(rss) FROM app WHERE ts>=?2 AND name=?3 GROUP BY bt")?;
    for n in names {
        let mut vals = vec![0i64; t.len()];
        let mut rows = q.query((b, start, &n))?;
        while let Some(r) = rows.next()? {
            if let Some(&i) = idx.get(&r.get(0)?) {
                vals[i] = r.get::<_, f64>(1)? as i64;
            }
        }
        series.push((n, vals));
    }
    if name.is_none() {
        let other = (0..t.len()).map(|i| 0.max(used[i] - series.iter().map(|s| s.1[i]).sum::<i64>())).collect();
        series.push(("other".into(), other));
    }
    let events: Vec<Value> = db
        .prepare("SELECT id,ts,kind,app,detail FROM events WHERE ts>=? ORDER BY ts")?
        .query_map([start], event_row)?
        .collect::<rusqlite::Result<_>>()?;
    let series: Vec<Value> = series.into_iter().map(|(n, v)| json!({"name": n, "v": v})).collect();
    Ok(json!({"start": start, "end": now, "bucket": b, "t": t, "used": used, "total": total.unwrap_or(live_total as i64), "series": series, "events": events}))
}

fn event_row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({"id": r.get::<_, i64>(0)?, "ts": r.get::<_, i64>(1)?, "kind": r.get::<_, String>(2)?, "app": r.get::<_, String>(3)?, "detail": r.get::<_, String>(4)?}))
}

pub fn recent_events() -> Result<Value, String> {
    let db = store::read_db()?;
    let mut q = db.prepare("SELECT id,ts,kind,app,detail FROM events ORDER BY id DESC LIMIT 200").map_err(|e| e.to_string())?;
    let rows = q.query_map([], event_row).and_then(|r| r.collect::<rusqlite::Result<Vec<_>>>()).map_err(|e| e.to_string())?;
    Ok(Value::Array(rows))
}

struct SelfMeter {
    cpu: procs::SelfCpu,
}

static SELF_METER: LazyLock<Mutex<SelfMeter>> = LazyLock::new(|| Mutex::new(SelfMeter { cpu: procs::SelfCpu::new() }));

pub fn self_name() -> String {
    store::paths().exe.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_else(|| "rigwarden.exe".into())
}

fn self_usage() -> Value {
    let me = std::process::id();
    let all = procs::list();
    // us plus the processes drawing our window
    let mut ids = procs::webview_children(&all);
    ids.push(me);
    let own: Vec<&Proc> = all.iter().filter(|p| ids.contains(&p.pid)).collect();
    let db = std::fs::metadata(&store::paths().db).map(|m| m.len()).unwrap_or(0);
    let cpu = lock(&SELF_METER).cpu.read(&ids);
    json!({"rss": own.iter().map(|p| p.rss).sum::<u64>(), "private": own.iter().map(|p| p.private).sum::<u64>(), "cpu": cpu,
           "threads": own.iter().map(|p| p.threads).sum::<u32>(), "procs": own.len(), "db": db})
}

pub fn now_payload() -> Value {
    let (sys, apps, capped) = {
        let s = state();
        let mut top: Vec<&App> = s.apps.values().collect();
        top.sort_by_key(|a| std::cmp::Reverse(a.rss));
        let since = win::now() - 300.0;
        let me = self_name();
        let apps: Vec<Value> = top
            .into_iter()
            .take(80)
            .map(|a| {
                let dq = s.live.get(&a.name);
                let past = dq.and_then(|d| d.iter().find(|&&(ts, _)| ts >= since)).map(|x| x.1).unwrap_or(a.rss);
                let vals: Vec<u64> = dq.map(|d| d.iter().skip(d.len().saturating_sub(60)).map(|x| x.1).collect()).unwrap_or_default();
                let step = 1.max(vals.len() / 30);
                json!({"name": a.name, "rss": a.rss, "private": a.private, "procs": a.pids.len(), "d5": a.rss as i64 - past as i64,
                       "spark": vals.iter().step_by(step).collect::<Vec<_>>(), "ui": a.ui, "ui_shared": a.ui_shared,
                       "protected": protected(&a.name) || a.name == me})
            })
            .collect();
        (s.sys.json(), apps, s.capped.len())
    };
    let rules = cfg()["rules"].clone();
    json!({"sys": sys, "apps": apps, "admin": win::is_admin(), "self": self_usage(), "ts": win::now(), "capped": capped, "rules": rules})
}

pub fn app_detail(name: &str) -> Value {
    let name = name.to_lowercase();
    let (capped, owned) = {
        let s = state();
        (s.capped.clone(), s.ui_owned.clone())
    };
    let mut list: Vec<Proc> = procs::list().into_iter().filter(|p| p.name.to_lowercase() == name).collect();
    list.sort_by_key(|p| std::cmp::Reverse(p.rss));
    let procs: Vec<Value> = list
        .iter()
        .map(|p| {
            let cmd: String = procs::cmdline(p.pid).unwrap_or_default().chars().take(160).collect();
            json!({"pid": p.pid, "rss": p.rss, "private": p.private, "started": win::filetime_unix(p.created), "cmd": cmd,
                   "capped": capped.contains_key(&p.pid), "ui": owned.get(&p.pid)})
        })
        .collect();
    json!({"name": name, "procs": procs, "protected": protected(&name)})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, name: &str, rss: u64) -> Proc {
        Proc { pid, ppid: 0, name: name.into(), rss, private: rss / 2, created: 0, threads: 1 }
    }

    #[test]
    fn a_released_cap_is_really_lifted() {
        use windows_sys::Win32::System::Memory::GetProcessWorkingSetSizeEx;
        let hard = || {
            let (mut min, mut max, mut flags) = (0, 0, 0);
            with_quota(std::process::id(), |h| unsafe { GetProcessWorkingSetSizeEx(h, &mut min, &mut max, &mut flags) != 0 });
            flags & 0x4 != 0 // QUOTA_LIMITS_HARDWS_MAX_ENABLE
        };
        assert!(cap_pid(std::process::id(), 512 * MB) && hard());
        uncap_pid(std::process::id());
        assert!(!hard());
    }

    #[test]
    fn processes_group_by_name() {
        let owned = HashMap::from([(2, "shared")]);
        let apps = group(&[proc(1, "Chrome.exe", 100), proc(2, "chrome.exe", 50), proc(3, "x.exe", 1)], &owned);
        let c = &apps["chrome.exe"];
        assert_eq!((c.rss, c.private, c.pids.len(), c.ui, c.ui_shared), (150, 75, 2, 1, true));
        assert_eq!(apps.len(), 2);
    }

    #[test]
    fn system_and_own_window_are_never_ended() {
        assert!(!killable(4, "System", None) && !killable(900, "csrss.exe", None) && !killable(900, "Secure System", None));
        assert!(!killable(std::process::id(), "a.exe", None) && !killable(900, "msedge.exe", Some(&"child")));
        assert!(killable(900, "msedge.exe", Some(&"shared")) && killable(900, "a.exe", None));
    }

    #[test]
    fn history_is_bucketed_with_other() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE sys(ts,used,total,commit_used); CREATE TABLE app(ts,name,rss,procs); CREATE TABLE events(id,ts,kind,app,detail);
            INSERT INTO sys VALUES(1000,100,400,0),(1002,200,400,0),(1010,300,400,0);
            INSERT INTO app VALUES(1000,'a',60,1),(1002,'a',100,1),(1010,'b',30,1);
            INSERT INTO events VALUES(1,1005,'trim','a','x');").unwrap();
        let h = history_from(&db, 1200, "5m", None, 999).unwrap();
        assert_eq!((h["bucket"].as_i64(), &h["t"], &h["used"], h["total"].as_i64()), (Some(5), &json!([1000, 1010]), &json!([150, 300]), Some(400)));
        assert_eq!(h["series"], json!([{"name": "a", "v": [80, 0]}, {"name": "b", "v": [0, 30]}, {"name": "other", "v": [70, 270]}]));
        assert_eq!(h["events"][0]["kind"], "trim");
        assert_eq!(history_from(&db, 1200, "5m", Some("a"), 0).unwrap()["series"].as_array().unwrap().len(), 1);
        assert_eq!((bucket_for(3600), bucket_for(259200)), (15, 1080));
    }
}
