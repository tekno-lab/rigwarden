//! Per-adapter and per-app GPU figures from the "GPU Engine" / "GPU Process Memory" / "GPU Adapter Memory" performance
//! counters (the source Task Manager uses; works for NVIDIA, AMD and Intel, no admin needed).
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};
use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use crate::store::lock;
use crate::{pdh, pill, procs, win};

#[derive(Clone)]
pub struct Adapter {
    pub luid: String,
    pub name: String,
    pub vram: u64,
    pub temp: Option<f64>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdapterInfo {
    handle: u32,
    luid_low: u32,
    luid_high: i32,
    sources: u32,
    precise: i32,
}

#[repr(C)]
struct EnumAdapters {
    count: u32,
    adapters: *mut AdapterInfo,
}

#[repr(C)]
struct QueryAdapterInfo {
    handle: u32,
    kind: u32,
    data: *mut core::ffi::c_void,
    size: u32,
}

/// D3DKMT_ADAPTER_PERFDATA: what Task Manager reads the GPU temperature from.
#[repr(C)]
struct PerfData {
    phys: u32,
    frequencies_and_bandwidth: [u64; 5],
    fan: u32,
    power: u32,
    temp: u32,
    state: u8,
}

#[link(name = "gdi32")]
extern "system" {
    fn D3DKMTEnumAdapters2(e: *mut EnumAdapters) -> i32;
    fn D3DKMTQueryAdapterInfo(q: *mut QueryAdapterInfo) -> i32;
    fn D3DKMTCloseAdapter(handle: *const u32) -> i32;
}

unsafe fn query<T>(handle: u32, kind: u32, out: &mut T) -> bool {
    let mut q = QueryAdapterInfo { handle, kind, data: out as *mut T as *mut _, size: std::mem::size_of::<T>() as u32 };
    D3DKMTQueryAdapterInfo(&mut q) == 0
}

/// Adapter LUIDs with their names (D3DKMT) and video-memory sizes (registry).
pub fn adapters() -> Vec<Adapter> {
    let mut out = Vec::new();
    unsafe {
        let mut e = EnumAdapters { count: 0, adapters: std::ptr::null_mut() };
        D3DKMTEnumAdapters2(&mut e);
        let n = e.count.clamp(1, 64);
        let mut list: Vec<AdapterInfo> = vec![std::mem::zeroed(); n as usize];
        e = EnumAdapters { count: n, adapters: list.as_mut_ptr() };
        if D3DKMTEnumAdapters2(&mut e) == 0 {
            for a in list.iter().take(e.count as usize) {
                let mut names = [[0u16; 260]; 4];
                let name = if query(a.handle, 8, &mut names) && names[0][0] != 0 { win::from_wide(&names[0]) } else { "Basic render adapter (software)".into() };
                let mut perf: PerfData = std::mem::zeroed();
                let temp = (query(a.handle, 62, &mut perf) && perf.temp != 0).then(|| f64::from(perf.temp) / 10.0);
                out.push(Adapter { luid: format!("0x{:08X}_0x{:08X}", a.luid_high, a.luid_low), name, vram: 0, temp });
                D3DKMTCloseAdapter(&a.handle);
            }
        }
    }
    // video memory size from the display-adapter class key
    let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    if let Some(class) = win::Key::read(HKEY_LOCAL_MACHINE, base) {
        for sub in class.subkeys() {
            let Some(k) = win::Key::read(HKEY_LOCAL_MACHINE, &format!(r"{base}\{sub}")) else { continue };
            let desc = k.value("HardwareInformation.AdapterString").or_else(|| k.value("DriverDesc")).map(|v| v.text()).unwrap_or_default();
            let mem = k.value("HardwareInformation.qwMemorySize").or_else(|| k.value("HardwareInformation.MemorySize")).map(|v| v.number()).unwrap_or(0);
            for a in out.iter_mut().filter(|a| mem > 0 && !desc.is_empty() && desc.trim() == a.name.trim()) {
                a.vram = mem;
            }
        }
    }
    out
}

#[derive(Clone, Default)]
struct Live {
    util: f64,
    engines: BTreeMap<String, f64>,
    ded: f64,
    shared: f64,
}

#[derive(Clone, Copy, Default)]
struct Use {
    util: f64,
    ded: f64,
    shared: f64,
}

#[derive(Default)]
struct App {
    procs: usize,
    gpus: BTreeMap<String, Use>,
}

#[derive(Default)]
struct Gpu {
    adapters: Vec<Adapter>,
    live: BTreeMap<String, Live>,
    /// luid -> (utilisation, dedicated bytes), one sample a second
    hist: HashMap<String, VecDeque<(f64, i64)>>,
    apps: BTreeMap<String, App>,
    ok: bool,
    reason: String,
}

static GPU: LazyLock<Mutex<Gpu>> = LazyLock::new(|| Mutex::new(Gpu { reason: "starting".into(), ..Gpu::default() }));


/// (pid, luid, engine type) of an "GPU Engine" counter instance.
fn engine_of(name: &str) -> Option<(u32, String, String)> {
    static R: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"pid_(\d+)_luid_(0x[0-9a-fA-F]+_0x[0-9a-fA-F]+)_phys_\d+_eng_\d+_engtype_(.+)").unwrap());
    let m = R.captures(name)?;
    Some((m[1].parse().ok()?, m[2].to_string(), m[3].to_string()))
}

fn process_memory_of(name: &str) -> Option<(u32, String)> {
    static R: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"pid_(\d+)_luid_(0x[0-9a-fA-F]+_0x[0-9a-fA-F]+)_phys_\d+").unwrap());
    let m = R.captures(name)?;
    Some((m[1].parse().ok()?, m[2].to_string()))
}

fn adapter_memory_of(name: &str) -> Option<String> {
    static R: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"luid_(0x[0-9a-fA-F]+_0x[0-9a-fA-F]+)_phys_\d+").unwrap());
    Some(R.captures(name)?[1].to_string())
}

const PATHS: [&str; 5] = [r"\GPU Engine(*)\Utilization Percentage", r"\GPU Process Memory(*)\Dedicated Usage", r"\GPU Process Memory(*)\Shared Usage",
    r"\GPU Adapter Memory(*)\Dedicated Usage", r"\GPU Adapter Memory(*)\Shared Usage"];

type Counters = (pdh::Query, [Option<windows_sys::Win32::System::Performance::PDH_HCOUNTER>; 5]);

fn sample((q, c): &Counters) {
    q.collect();
    let read = |i: usize| c[i].map(|c| q.array(c)).unwrap_or_default();
    let mut eng_pid: HashMap<(u32, String, String), f64> = HashMap::new();
    let mut eng_adapter: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
    for (name, v) in read(0) {
        if let Some((pid, luid, kind)) = engine_of(&name) {
            *eng_adapter.entry(luid.clone()).or_default().entry(kind.clone()).or_default() += v;
            *eng_pid.entry((pid, luid, kind)).or_default() += v;
        }
    }
    let mut mem_proc: HashMap<(u32, String), (f64, f64)> = HashMap::new();
    for (i, shared) in [(1, false), (2, true)] {
        for (name, v) in read(i) {
            if let Some(key) = process_memory_of(&name) {
                let m = mem_proc.entry(key).or_default();
                *(if shared { &mut m.1 } else { &mut m.0 }) += v;
            }
        }
    }
    let mut mem_adapter: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    for (i, shared) in [(3, false), (4, true)] {
        for (name, v) in read(i) {
            if let Some(luid) = adapter_memory_of(&name) {
                let m = mem_adapter.entry(luid).or_default();
                *(if shared { &mut m.1 } else { &mut m.0 }) = v;
            }
        }
    }
    let luids: BTreeSet<&String> = eng_adapter.keys().chain(mem_adapter.keys()).collect();
    let live: BTreeMap<String, Live> = luids
        .into_iter()
        .map(|luid| {
            let engines: BTreeMap<String, f64> = eng_adapter.get(luid).into_iter().flatten().map(|(t, v)| (t.clone(), v.min(100.0))).collect();
            let (ded, shared) = mem_adapter.get(luid).copied().unwrap_or_default();
            let util = engines.values().copied().fold(0.0, f64::max);
            (luid.clone(), Live { util, engines, ded, shared })
        })
        .collect();
    // (pid, luid) -> the busiest engine type of that process
    let mut per_pid: HashMap<(u32, String), f64> = HashMap::new();
    for ((pid, luid, _), v) in &eng_pid {
        let slot = per_pid.entry((*pid, luid.clone())).or_default();
        *slot = slot.max(*v);
    }
    let names = procs::names();
    let mut apps: BTreeMap<String, App> = BTreeMap::new();
    let mut counted: HashMap<String, BTreeSet<u32>> = HashMap::new();
    let keys: BTreeSet<&(u32, String)> = per_pid.keys().chain(mem_proc.keys()).collect();
    for key in keys {
        let util = per_pid.get(key).copied().unwrap_or(0.0);
        let (ded, shared) = mem_proc.get(key).copied().unwrap_or_default();
        if util < 0.05 && ded < 1048576.0 && shared < 1048576.0 {
            continue;
        }
        let (pid, luid) = key;
        let name = if *pid == 0 { "System".to_string() } else { names.get(pid).cloned().unwrap_or_else(|| format!("pid {pid}")) };
        let pids = counted.entry(name.clone()).or_default();
        pids.insert(*pid);
        let app = apps.entry(name).or_default();
        app.procs = pids.len();
        let u = app.gpus.entry(luid.clone()).or_default();
        u.util += util;
        u.ded += ded;
        u.shared += shared;
    }
    pill::set_gpu(Some(live.values().map(|v| v.util).fold(0.0, f64::max).min(100.0)));
    let mut g = lock(&GPU);
    for (luid, v) in &live {
        let h = g.hist.entry(luid.clone()).or_default();
        h.push_back(((v.util * 10.0).round() / 10.0, v.ded as i64));
        if h.len() > 300 {
            h.pop_front();
        }
    }
    g.live = live;
    g.apps = apps;
    g.ok = true;
    g.reason.clear();
}

fn open_counters() -> Option<Counters> {
    let q = pdh::Query::open()?;
    let c = PATHS.map(|p| q.add(p));
    c[0]?;
    q.collect();
    Some((q, c))
}

/// Sample the counters about once a second.
pub fn run_loop() {
    let mut counters: Option<Counters> = None;
    let (mut born, mut adapters_at) = (0.0, 0.0);
    loop {
        if !crate::store::module_on("gpu") {
            pill::set_gpu(None);
            counters = None;
            {
                let mut g = lock(&GPU);
                g.live.clear();
                g.hist.clear();
                g.apps.clear();
            }
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        if win::now() - adapters_at > 120.0 || lock(&GPU).adapters.is_empty() {
            adapters_at = win::now();
            let found = adapters();
            if !found.is_empty() {
                lock(&GPU).adapters = found;
            }
        }
        // re-enumerate now and then: processes (and their engines) come and go
        if counters.is_none() || win::now() - born > 30.0 {
            counters = open_counters();
            if counters.is_none() {
                {
                    let mut g = lock(&GPU);
                    g.ok = false;
                    g.reason = "No GPU performance counters on this PC (needs Windows 10 1709 or newer and a WDDM 2.0 driver).".into();
                }
                pill::set_gpu(None);
                std::thread::sleep(Duration::from_secs(60));
                continue;
            }
            born = win::now();
            std::thread::sleep(Duration::from_secs(1));
        }
        if let Some(c) = &counters {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sample(c))).is_err() {
                pill::set_gpu(None);
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

pub fn payload() -> Value {
    let g = lock(&GPU);
    let mut live: Vec<(&String, &Live)> = g.live.iter().collect();
    live.sort_by(|a, b| b.1.util.total_cmp(&a.1.util));
    let round = |v: f64| (v * 10.0).round() / 10.0;
    let adapters: Vec<Value> = live
        .into_iter()
        .filter(|(luid, v)| v.util != 0.0 || v.ded != 0.0 || v.shared != 0.0 || g.apps.values().any(|a| a.gpus.contains_key(*luid)))
        .map(|(luid, v)| {
            let info = g.adapters.iter().find(|a| &a.luid == luid);
            let name = info.map(|a| a.name.clone()).unwrap_or_else(|| format!("GPU {}", &luid[luid.len().saturating_sub(8)..]));
            let engines: BTreeMap<&String, f64> = v.engines.iter().filter(|e| *e.1 >= 0.05).map(|e| (e.0, round(*e.1))).collect();
            let hist: Vec<Value> = g.hist.get(luid).into_iter().flatten().map(|h| json!([h.0, h.1])).collect();
            json!({"luid": luid, "name": name, "vram": info.map(|a| a.vram).unwrap_or(0), "util": round(v.util), "engines": engines,
                   "ded": v.ded as i64, "shared": v.shared as i64, "hist": hist})
        })
        .collect();
    let rows: Vec<Value> = g
        .apps
        .iter()
        .map(|(n, a)| {
            let gpus: BTreeMap<&String, Value> = a.gpus.iter().map(|(l, u)| (l, json!({"util": round(u.util), "ded": u.ded as i64, "shared": u.shared as i64}))).collect();
            json!({"name": n, "procs": a.procs, "gpus": gpus})
        })
        .collect();
    json!({"available": g.ok, "reason": g.reason, "adapters": adapters, "apps": rows})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_instance_names() {
        let n = "pid_1234_luid_0x00000000_0x0000D1BB_phys_0_eng_3_engtype_3D";
        assert_eq!(engine_of(n), Some((1234, "0x00000000_0x0000D1BB".into(), "3D".into())));
        assert_eq!(process_memory_of("pid_9_luid_0x00000000_0x0000D1BB_phys_0"), Some((9, "0x00000000_0x0000D1BB".into())));
        assert_eq!(adapter_memory_of("luid_0x00000000_0x0000D1BB_phys_0"), Some("0x00000000_0x0000D1BB".into()));
    }

    #[test]
    fn adapters_are_listed() {
        assert!(adapters().iter().all(|a| !a.name.is_empty() && a.luid.len() == 21));
    }
}
