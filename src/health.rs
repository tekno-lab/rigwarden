//! PC health: hardware readers, the CPU load test, the optional CPU temperature sensor and the check itself.
//! Everything is read-only; nothing here needs administrator rights except the sensor (PawnIO driver).
use std::collections::{BTreeMap, HashMap};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::Cryptography::{BCryptDeriveKeyPBKDF2, BCRYPT_HMAC_SHA256_ALG_HANDLE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, QueryDosDeviceW};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentThread, ReleaseMutex, SetThreadPriority, WaitForSingleObject};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::gpuload;
use crate::store::{lock, log_event};
use crate::verdicts::{self, *};
use crate::{gpu, pdh, procs, storage, win};

// ---------------------------------------------------------------- drives
fn open_device(path: &str) -> Option<win::Handle> {
    let p = win::wide(path);
    // zero access: query-only, works without administrator rights
    let h = unsafe { CreateFileW(p.as_ptr(), 0, 3, null(), 3, 0, null_mut()) };
    (h as isize != -1 && !h.is_null()).then_some(win::Handle(h))
}

fn ioctl(h: &win::Handle, code: u32, input: &[u8], out_size: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; out_size];
    let mut got = 0u32;
    let ok = unsafe {
        DeviceIoControl(h.0, code, if input.is_empty() { null() } else { input.as_ptr() as *const _ }, input.len() as u32, out.as_mut_ptr() as *mut _, out_size as u32, &mut got, null_mut())
    };
    (ok != 0).then(|| {
        out.truncate(got as usize);
        out
    })
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// disk number -> the drive letters on it
fn volumes() -> HashMap<u32, Vec<Value>> {
    let mut out: HashMap<u32, Vec<Value>> = HashMap::new();
    for (root, _) in storage::partitions() {
        let letter = root.trim_end_matches('\\').to_string();
        let w = win::wide(&letter);
        let mut target = [0u16; 256];
        unsafe { QueryDosDeviceW(w.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
        // skip virtual drives (cloud storage, mapped folders)
        if !win::from_wide(&target).starts_with(r"\Device\HarddiskVolume") {
            continue;
        }
        let Some(h) = open_device(&format!(r"\\.\{letter}")) else { continue };
        let extents = ioctl(&h, 0x0056_0000, &[], 256); // which physical disk holds the volume (virtual drives have none)
        let Some((total, free)) = storage::usage(&root) else { continue };
        if let Some(disk) = extents.filter(|e| e.len() >= 12).and_then(|e| u32_at(&e, 8)) {
            out.entry(disk).or_default().push(json!({"letter": letter, "free": free, "total": total}));
        }
    }
    out
}

/// A string from the device descriptor at the offset stored at `at`.
fn descriptor_text(desc: &[u8], at: usize) -> String {
    let o = u32_at(desc, at).unwrap_or(0) as usize;
    if o == 0 || o >= desc.len() {
        return String::new();
    }
    let end = desc[o..].iter().position(|&c| c == 0).map(|n| o + n).unwrap_or(desc.len());
    String::from_utf8_lossy(&desc[o..end]).trim().to_string()
}

fn read_disk(h: &win::Handle, d: &mut Value) {
    let buses = [(3, "ATA"), (7, "USB"), (8, "RAID"), (10, "SAS"), (11, "SATA"), (12, "SD card"), (17, "NVMe")];
    let mut query = [0u8; 12];
    query[..4].copy_from_slice(&0u32.to_le_bytes());
    if let Some(desc) = ioctl(h, 0x002D_1400, &query, 1024).filter(|d| d.len() > 32) {
        let name = [descriptor_text(&desc, 12), descriptor_text(&desc, 16)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        if !name.is_empty() {
            d["name"] = json!(name);
        }
        let bus = u32_at(&desc, 28).unwrap_or(0);
        d["bus"] = json!(buses.iter().find(|b| b.0 == bus).map(|b| b.1).unwrap_or(""));
    }
    if let Some(geo) = ioctl(h, 0x0007_00A0, &[], 256).filter(|g| g.len() >= 32) {
        d["size"] = json!(i64::from_le_bytes(geo[24..32].try_into().unwrap_or_default()));
    }
    let bus = d["bus"].as_str().unwrap_or("").to_string();
    if ["NVMe", "RAID", ""].contains(&bus.as_str()) {
        // Intel RST / VMD laptops present their NVMe SSD as RAID. NVMe log page 2 (health):
        let mut q: Vec<u8> = [50u32, 0, 3, 2, 2, 0, 40, 512].iter().flat_map(|v| v.to_le_bytes()).collect();
        q.resize(q.len() + 16 + 512, 0);
        let size = q.len();
        if let Some(r) = ioctl(h, 0x002D_1400, &q, size).filter(|r| r.len() > 48) {
            d["nvme"] = decode_nvme(&r[48..]).unwrap_or(Value::Null);
        }
    }
    // failure prediction (+ the SMART table on SATA)
    if let Some(pf) = ioctl(h, 0x002D_1100, &[], 516).filter(|p| p.len() >= 4) {
        d["predict_fail"] = json!(u32_at(&pf, 0).unwrap_or(0) != 0);
        if ["SATA", "ATA", "RAID", ""].contains(&bus.as_str()) && d["nvme"].is_null() {
            let smart = parse_smart(&pf[4..]);
            // behind other drivers only a believable table counts
            if !smart.is_empty() && (bus == "SATA" || bus == "ATA" || ["5", "9", "194"].iter().any(|k| smart.contains_key(*k))) {
                d["smart"] = Value::Object(smart);
            }
        }
    }
}

pub fn read_disks() -> Vec<Value> {
    let mut volumes = volumes();
    let mut disks = Vec::new();
    for n in 0..32u32 {
        let Some(h) = open_device(&format!(r"\\.\PhysicalDrive{n}")) else { continue };
        let mut d = json!({"number": n, "name": format!("Disk {n}"), "bus": "", "size": 0, "volumes": volumes.remove(&n).unwrap_or_default(),
                           "smart": null, "nvme": null, "predict_fail": null, "temp": null});
        // an odd device keeps its card with whatever was read, instead of hiding every drive
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read_disk(&h, &mut d)));
        let empty = d["size"] == 0 && d["volumes"].as_array().is_some_and(Vec::is_empty);
        if empty && (d["bus"] == "USB" || d["bus"] == "SD card") {
            continue; // an empty card reader slot
        }
        disks.push(d);
    }
    disks
}

// ---------------------------------------------------------------- the Windows event log
/// System log events of one provider, newest first (capped at 1000). None when the log can't be read.
fn events(provider: &str, ids: &[u32]) -> Option<Vec<Event>> {
    let mut cond = format!("Provider[@Name='{provider}'] and TimeCreated[timediff(@SystemTime) <= {}]", 30u64 * 86_400_000);
    if !ids.is_empty() {
        cond += &format!(" and ({})", ids.iter().map(|i| format!("EventID={i}")).collect::<Vec<_>>().join(" or "));
    }
    let q = format!("/q:*[System[{cond}]]");
    let c = win::command("wevtutil", &["qe", "System", &q, "/c:1000", "/rd:true", "/f:xml"]);
    let r = win::run(c, Duration::from_secs(30)).filter(|r| r.ok)?;
    parse_events(&r.stdout)
}

/// Drive errors per disk number; errors for numbers that no longer exist are reported separately.
fn disk_errors(evs: &[Event], numbers: &[u32], letters: &HashMap<String, u32>) -> Value {
    static DISK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Harddisk(\d+)").unwrap());
    static LETTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([A-Z]:)").unwrap());
    let mut per: BTreeMap<String, u32> = BTreeMap::new();
    let (mut gone, mut last) = (0u32, String::new());
    for e in evs {
        let n = match DISK.captures(&e.data) {
            Some(m) => m[1].parse().ok(),
            None => LETTER.captures(&e.data).and_then(|m| letters.get(&m[1]).copied()),
        };
        match n.filter(|n| numbers.contains(n)) {
            Some(n) => *per.entry(n.to_string()).or_default() += 1,
            None => {
                gone += 1;
                last = last.max(e.time.clone());
            }
        }
    }
    let gone = (gone > 0).then(|| {
        let count = if gone >= 1000 { json!(format!("{gone}+")) } else { json!(gone) };
        json!({"count": count, "last": last})
    });
    json!({"per": per, "gone": gone})
}

// ---------------------------------------------------------------- graphics and battery
/// name -> readings from nvidia-smi (installed with the NVIDIA driver).
fn nvidia() -> HashMap<String, Value> {
    let exe = win::which("nvidia-smi").unwrap_or_else(|| format!(r"{}\System32\nvidia-smi.exe", win::env_or("SystemRoot", r"C:\Windows")).into());
    if !exe.exists() {
        return HashMap::new();
    }
    // the throttle field was renamed in newer drivers
    for reasons in ["clocks_event_reasons.active", "clocks_throttle_reasons.active"] {
        let mut c = std::process::Command::new(&exe);
        c.arg(format!("--query-gpu=name,temperature.gpu,power.draw,clocks.sm,clocks.max.sm,{reasons}")).arg("--format=csv,noheader,nounits");
        let Some(r) = win::run(c, Duration::from_secs(10)) else { return HashMap::new() };
        if r.ok {
            return parse_nvidia(&r.stdout);
        }
    }
    HashMap::new()
}

fn parse_nvidia(text: &str) -> HashMap<String, Value> {
    text.lines()
        .filter_map(|line| {
            let p: Vec<&str> = line.split(',').map(str::trim).collect();
            let [name, temp, power, clock, max, flags] = p[..] else { return None };
            let num = |s: &str| s.parse::<f64>().ok();
            let flags = flags.strip_prefix("0x").and_then(|h| u64::from_str_radix(h, 16).ok()).unwrap_or(0);
            Some((name.to_string(), json!({"temp": num(temp), "power": num(power), "clock": num(clock), "clock_max": num(max), "flags": flags})))
        })
        .collect()
}

fn battery_report() -> Value {
    let path = std::env::temp_dir().join(format!("rigwarden-battery-{}.xml", std::process::id()));
    let mut c = win::command("powercfg", &["/batteryreport", "/xml", "/output"]);
    c.arg(&path);
    let report = win::run(c, Duration::from_secs(60))
        .filter(|r| r.ok)
        .and_then(|_| std::fs::read_to_string(&path).ok())
        .and_then(|xml| parse_battery_report(&xml));
    let _ = std::fs::remove_file(path);
    report.unwrap_or_else(|| json!({}))
}

// ---------------------------------------------------------------- processor
const PERFORMANCE: &str = r"\Processor Information(_Total)\% Processor Performance";

/// Speed against base clock, averaged between start and read.
struct Speed(Option<(pdh::Query, windows_sys::Win32::System::Performance::PDH_HCOUNTER)>);

impl Speed {
    fn start() -> Speed {
        Speed(pdh::Query::open().and_then(|q| {
            let c = q.add(PERFORMANCE)?;
            q.collect();
            Some((q, c))
        }))
    }
    fn read(&self) -> Option<f64> {
        let (q, c) = self.0.as_ref()?;
        if !q.collect() {
            return None;
        }
        q.value(*c)
    }
}

struct CpuInfo {
    name: String,
    family: u32,
    vendor: String,
}

fn cpu_info() -> CpuInfo {
    let Some(k) = win::Key::read(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") else {
        return CpuInfo { name: "Processor".into(), family: 0, vendor: String::new() };
    };
    let ident = k.string("Identifier");
    let family = ident.split("Family ").nth(1).and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse().ok()).unwrap_or(0);
    CpuInfo { name: k.string("ProcessorNameString").trim().to_string(), family, vendor: k.string("VendorIdentifier") }
}

// ---------------------------------------------------------------- CPU temperature (PawnIO driver, AMD Zen and Intel)
type PawnOpen = unsafe extern "system" fn(*mut HANDLE) -> i32;
type PawnLoad = unsafe extern "system" fn(HANDLE, *const u8, usize) -> i32;
type PawnExecute = unsafe extern "system" fn(HANDLE, *const u8, *const u64, usize, *mut u64, usize, *mut usize) -> i32;
type PawnClose = unsafe extern "system" fn(HANDLE) -> i32;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Amd,
    Intel,
}

/// Reads the processor's temperature register through the signed PawnIO driver and its signed modules. Read functions only.
#[derive(Default)]
struct Sensor {
    handle: usize,
    mutex: usize,
    execute: Option<PawnExecute>,
    /// the maximum an Intel chip reports for itself
    tjmax: Option<i64>,
}

static SENSOR: LazyLock<Mutex<Sensor>> = LazyLock::new(Default::default);

fn library() -> std::path::PathBuf {
    std::path::Path::new(&win::env_or("ProgramFiles", r"C:\Program Files")).join(r"PawnIO\PawnIOLib.dll")
}

fn kind(i: &CpuInfo) -> Option<Kind> {
    if i.vendor == "AuthenticAMD" && (0x17..=0x1A).contains(&i.family) {
        Some(Kind::Amd)
    } else if i.vendor == "GenuineIntel" && i.family >= 6 {
        Some(Kind::Intel)
    } else {
        None
    }
}

enum SensorError {
    Admin,
    Other,
}

impl Sensor {
    fn open(&mut self, kind: Kind) -> Result<(), SensorError> {
        let blob: &[u8] = match kind {
            Kind::Amd => include_bytes!("../assets/pawnio/AMDFamily17.bin"),
            Kind::Intel => include_bytes!("../assets/pawnio/IntelMSR.bin"),
        };
        let path = win::wide(&library().to_string_lossy());
        // SAFETY: the signatures are PawnIOLib.h's; the library comes from Program Files, which only administrators can write.
        unsafe {
            let lib = LoadLibraryW(path.as_ptr());
            if lib.is_null() {
                return Err(SensorError::Other);
            }
            let find = |name: &[u8]| GetProcAddress(lib, name.as_ptr()).ok_or(SensorError::Other);
            let open: PawnOpen = std::mem::transmute(find(b"pawnio_open\0")?);
            let load: PawnLoad = std::mem::transmute(find(b"pawnio_load\0")?);
            let execute: PawnExecute = std::mem::transmute(find(b"pawnio_execute\0")?);
            let close: PawnClose = std::mem::transmute(find(b"pawnio_close\0")?);
            let mut h: HANDLE = null_mut();
            let hr = open(&mut h);
            if hr < 0 {
                return Err(if hr & 0xFFFF == 5 { SensorError::Admin } else { SensorError::Other });
            }
            if load(h, blob.as_ptr(), blob.len()) < 0 {
                close(h);
                return Err(SensorError::Other);
            }
            self.handle = h as usize;
            self.execute = Some(execute);
            if kind == Kind::Amd {
                let name = win::wide(r"Global\Access_PCI"); // shared with other monitoring tools
                self.mutex = CreateMutexW(null(), 0, name.as_ptr()) as usize;
            }
        }
        Ok(())
    }

    /// One module read: the value, or None when the module refuses or the register doesn't exist.
    fn call(&self, function: &[u8], value: u64) -> Option<u64> {
        let execute = self.execute?;
        let (input, mut out, mut n) = ([value], [0u64], 0usize);
        // SAFETY: one value in, one value out, as the modules declare.
        let hr = unsafe { execute(self.handle as HANDLE, function.as_ptr(), input.as_ptr(), 1, out.as_mut_ptr(), 1, &mut n) };
        (hr >= 0).then_some(out[0])
    }

    /// (temperature, status): ok | unsupported | missing | admin | error.
    fn read(&mut self) -> (Option<f64>, &'static str) {
        let info = cpu_info();
        let Some(kind) = kind(&info) else { return (None, "unsupported") };
        if !library().exists() {
            return (None, "missing");
        }
        if self.execute.is_none() {
            match self.open(kind) {
                Ok(()) => {}
                Err(SensorError::Admin) => return (None, "admin"),
                Err(SensorError::Other) => return (None, "error"),
            }
        }
        let t = if kind == Kind::Intel {
            let [target, package, core] = [0x1A2u64, 0x1B1, 0x19C].map(|r| self.call(b"ioctl_read_msr\0", r).unwrap_or(0));
            let (t, tjmax) = decode_intel(target, package, core);
            self.tjmax = Some(tjmax);
            t.map(|t| t as f64)
        } else {
            let mutex = self.mutex as HANDLE;
            if !mutex.is_null() && !matches!(unsafe { WaitForSingleObject(mutex, 200) }, 0 | 0x80) {
                return (None, "error");
            }
            let raw = self.call(b"ioctl_read_smn\0", 0x0005_9800);
            if !mutex.is_null() {
                unsafe { ReleaseMutex(mutex) };
            }
            raw.map(|r| decode_tctl(r, &info.name))
        };
        match t.filter(|t| *t > -20.0 && *t < 130.0) {
            Some(t) => (Some(t), "ok"),
            None => (None, "error"),
        }
    }
}

fn sensor_read() -> (Option<f64>, &'static str) {
    lock(&SENSOR).read()
}

fn limits() -> Value {
    let i = cpu_info();
    let tjmax = lock(&SENSOR).tjmax;
    cpu_limits(&i.name, &i.vendor, tjmax)
}

/// Start the official PawnIO installer through winget in a visible window (only ever on the user's click).
pub fn install_driver() -> &'static str {
    if win::which("winget").is_some() {
        // launched by the shell so the new console gets working input and output
        win::shell_execute("open", "cmd.exe", "/c \"winget install --id namazso.PawnIO -e --source winget & pause\"", 1);
        "winget"
    } else {
        win::shell_execute("open", "https://pawnio.eu", "", 1);
        "web"
    }
}

// ---------------------------------------------------------------- load tests
#[derive(Default)]
struct Progress {
    poll: f64,
    stop: Option<String>,
    lost: u64,
    samples: Vec<Sample>,
    throttled: bool,
}

#[derive(Clone, Default)]
struct Sample {
    t: f64,
    temp: Option<f64>,
    perf: Option<f64>,
    temps: HashMap<String, f64>,
    shown: Value,
}

/// One load test at a time, on the processor or on one graphics card.
struct Run {
    cpu: bool,
    seconds: f64,
    started: f64,
    target: Option<String>,
    progress: Mutex<Progress>,
    halted: AtomicBool,
    errors: AtomicU64,
}

#[derive(Default)]
struct Tests {
    run: Option<Arc<Run>>,
    /// "cpu" / "gpu<luid>" -> result of the last test
    results: HashMap<String, Value>,
    last: String,
}

static TESTS: LazyLock<Mutex<Tests>> = LazyLock::new(Default::default);

pub fn test_start(kind: &str, seconds: f64, target: Option<String>) -> Result<(), String> {
    if kind != "cpu" && kind != "gpu" {
        return Err("Unknown test.".into());
    }
    if procs::battery().is_some_and(|b| b.plugged == Some(false)) {
        return Err("Plug in the charger first: a load test on battery gives wrong results and drains it.".into());
    }
    // make sure the card can be used before saying a test is running
    let card = if kind == "gpu" { Some(gpuload::prepare(target.as_deref())?) } else { None };
    let target = card.as_ref().map(|c| c.luid.clone());
    let run = {
        let mut t = lock(&TESTS);
        if t.run.is_some() {
            return Err("A test is already running.".into());
        }
        let now = win::now();
        let seconds = if seconds.is_finite() { seconds.clamp(5.0, 600.0) } else { 300.0 };
        let run = Arc::new(Run {
            cpu: kind == "cpu",
            seconds,
            started: now,
            target,
            progress: Mutex::new(Progress { poll: now, ..Progress::default() }),
            halted: AtomicBool::new(false),
            errors: AtomicU64::new(0),
        });
        t.run = Some(run.clone());
        run
    };
    std::thread::spawn(move || watch_test(run, card));
    Ok(())
}

impl Run {
    fn stop(&self, reason: &str) {
        lock(&self.progress).stop.get_or_insert_with(|| reason.to_string());
        self.halted.store(true, Relaxed);
    }
}

fn current() -> Option<Arc<Run>> {
    lock(&TESTS).run.clone()
}

pub fn test_stop() {
    if let Some(r) = current() {
        r.stop("stopped");
    }
}

pub fn test_poll() -> Value {
    let Some(r) = current() else { return json!({"running": false, "last": lock(&TESTS).last}) };
    let mut p = lock(&r.progress);
    p.poll = win::now();
    let sample = p.samples.last().map(|s| s.shown.clone()).unwrap_or_else(|| json!({}));
    json!({"running": true, "kind": if r.cpu { "cpu" } else { "gpu" }, "elapsed": win::now() - r.started, "seconds": r.seconds, "stop": p.stop,
           "errors": r.errors.load(Relaxed), "sample": sample})
}

/// About 0.1 s of work with a result that must always be the same.
fn work() -> [u8; 32] {
    let mut out = [0u8; 32];
    let (password, salt) = (b"rigwarden", b"health");
    unsafe {
        BCryptDeriveKeyPBKDF2(BCRYPT_HMAC_SHA256_ALG_HANDLE, password.as_ptr(), password.len() as u32, salt.as_ptr(), salt.len() as u32, 200_000, out.as_mut_ptr(), 32, 0)
    };
    out
}

fn burn(run: &Run, reference: [u8; 32]) {
    unsafe { SetThreadPriority(GetCurrentThread(), -1) }; // below normal, so the PC and the page stay responsive
    while !run.halted.load(Relaxed) {
        if work() != reference {
            run.errors.fetch_add(1, Relaxed);
        }
    }
}

/// Keep the chosen card busy until the test is over.
fn burn_card(run: &Run, mut card: gpuload::Load) {
    unsafe { SetThreadPriority(GetCurrentThread(), -1) };
    while !run.halted.load(Relaxed) {
        match card.step() {
            gpuload::Step::Right => {}
            gpuload::Step::Wrong => {
                run.errors.fetch_add(1, Relaxed);
            }
            gpuload::Step::Lost => {
                lock(&run.progress).lost += 1;
                run.stop("the card stopped responding");
            }
        }
    }
}

fn watch_test(run: Arc<Run>, card: Option<gpuload::Load>) {
    let mut workers = Vec::new();
    if let Some(card) = card {
        let r = run.clone();
        workers.push(std::thread::spawn(move || burn_card(&r, card)));
    }
    let speed = Speed::start();
    let mut load = procs::CpuLoad::start();
    if run.cpu {
        let reference = work();
        for _ in 0..procs::logical_cpus() {
            let r = run.clone();
            workers.push(std::thread::spawn(move || burn(&r, reference)));
        }
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        while lock(&run.progress).stop.is_none() {
            std::thread::sleep(Duration::from_secs(2));
            let now = win::now();
            let t = now - run.started;
            let (sample, limit, throttled) = if run.cpu {
                let temp = sensor_read().0;
                let perf = speed.read();
                let shown = json!({"t": t, "temp": temp, "perf": perf, "usage": load.read()});
                (Sample { t, temp, perf, shown, ..Sample::default() }, limits()["stop"].as_f64().unwrap_or(95.0), false)
            } else {
                gpu_sample(t, run.target.as_deref().unwrap_or_default())
            };
            let temp = sample.temp;
            let mut p = lock(&run.progress);
            p.throttled |= throttled;
            p.samples.push(sample);
            let reason = if temp.is_some_and(|c| c >= limit) {
                Some("temperature")
            } else if procs::battery().is_some_and(|b| b.plugged == Some(false)) {
                Some("unplugged")
            } else if now - p.poll > 30.0 {
                Some("window closed")
            } else if t >= run.seconds {
                Some("finished")
            } else {
                None
            };
            if let Some(reason) = reason {
                p.stop.get_or_insert_with(|| reason.to_string());
            }
        }
    }));
    run.stop(if result.is_err() { "error" } else { "stopped" });
    for w in workers {
        let _ = w.join();
    }
    finish(&run);
}

/// (sample, stop temperature, thermal throttling seen)
fn gpu_sample(t: f64, luid: &str) -> (Sample, f64, bool) {
    let adapters = gpu::adapters();
    let temps: HashMap<String, f64> = adapters.iter().filter_map(|a| a.temp.map(|t| (a.luid.clone(), t))).collect();
    let nv = nvidia();
    let temp = temps.values().copied().chain(nv.values().filter_map(|v| v["temp"].as_f64())).reduce(f64::max);
    let throttled = nv.values().any(|v| v["flags"].as_u64().unwrap_or(0) & THERMAL_FLAGS != 0);
    let card = adapters.iter().find(|a| a.luid == luid).map(|a| a.name.clone());
    let shown = json!({"t": t, "temp": temp, "temps": temps, "card": card});
    (Sample { t, temp, perf: None, temps, shown }, GPU_STOP, throttled)
}

fn finish(run: &Run) {
    let p = lock(&run.progress);
    let elapsed = win::now() - run.started;
    let reason = p.stop.clone().unwrap_or_else(|| "stopped".into());
    let errors = run.errors.load(Relaxed);
    // skip the first seconds of ramp-up
    let mut after: Vec<&Sample> = p.samples.iter().filter(|s| s.t >= 10.0).collect();
    if after.is_empty() {
        after = p.samples.iter().collect();
    }
    let hottest = p.samples.iter().filter_map(|s| s.temp).reduce(f64::max);
    let mut res = json!({"seconds": elapsed, "reason": reason, "errors": errors, "max_temp": hottest});
    let mut card_name = None;
    let mut results = Vec::new();
    if run.cpu {
        let perfs: Vec<f64> = after.iter().filter_map(|s| s.perf).collect();
        res["avg_perf"] = json!((!perfs.is_empty()).then(|| perfs.iter().sum::<f64>() / perfs.len() as f64));
        res["min_perf"] = json!(perfs.iter().copied().reduce(f64::min));
        results.push(("cpu".to_string(), res.clone()));
    } else {
        res["lost"] = json!(p.lost);
        res["throttled"] = json!(p.throttled);
        if let Some(luid) = &run.target {
            card_name = gpu::adapters().into_iter().find(|a| a.luid == *luid).map(|a| a.name);
            if let Some(own) = p.samples.iter().filter_map(|s| s.temps.get(luid).copied()).reduce(f64::max) {
                res["max_temp"] = json!(own);
            }
            results.push((format!("gpu{luid}"), res.clone()));
        }
    }
    let verdict = if errors > 0 || (!run.cpu && p.lost > 0) { "errors found" } else { "no errors" };
    let mut text = format!("{:.1} min, {verdict}", elapsed / 60.0);
    if let Some(t) = res["max_temp"].as_f64() {
        text += &format!(", hottest {t:.0} °C");
    }
    if reason != "finished" {
        text += &format!(" ({reason})");
    }
    if !run.cpu {
        text = match &card_name {
            Some(n) => format!("on {n}: {text}"),
            None => format!("no graphics card was kept busy: {text}"),
        };
    }
    drop(p);
    let title = if run.cpu { "CPU test" } else { "GPU test" };
    {
        let mut t = lock(&TESTS);
        t.results.extend(results);
        t.last = format!("{title}: {text}");
        t.run = None;
    }
    log_event("health", title, &text);
}

fn last_result(key: &str) -> Value {
    lock(&TESTS).results.get(key).cloned().unwrap_or(Value::Null)
}

// ---------------------------------------------------------------- the check
#[derive(Default)]
struct Running {
    since: f64,
    /// seconds the check should take, once known
    expected: Option<f64>,
    step: String,
}

static RUNNING: LazyLock<Mutex<Running>> = LazyLock::new(Default::default);
static CACHE: LazyLock<Mutex<HashMap<&'static str, (f64, Value)>>> = LazyLock::new(Default::default);

fn cached(key: &'static str, seconds: f64, f: impl FnOnce() -> Value) -> Value {
    if let Some((at, v)) = lock(&CACHE).get(key) {
        if win::now() - at <= seconds {
            return v.clone();
        }
    }
    let v = f();
    lock(&CACHE).insert(key, (win::now(), v.clone()));
    v
}

fn step(name: &str) {
    lock(&RUNNING).step = name.to_string();
}

/// For the page's progress bar: how far the check is, judged by the clock so it keeps moving, and what it is doing.
pub fn check_progress() -> Value {
    let r = lock(&RUNNING);
    if r.step == "Done" {
        return json!({"done": 1.0, "step": "Done"});
    }
    let done = r.expected.map(|e| ((win::now() - r.since) / e).min(0.95)).unwrap_or(0.0);
    json!({"done": done, "step": r.step})
}

/// Readings over WATCH seconds (one up front, then one a second) and the average CPU load meanwhile. The temperature jumps
/// with every brief spike and fades slowly, so one reading says little. Without a sensor nobody has to wait.
fn watch(mut read: impl FnMut() -> Option<f64>, mut load: impl FnMut(f64) -> f64, mut ready: impl FnMut(bool)) -> (Vec<f64>, f64) {
    let first = read();
    ready(first.is_some());
    let mut temps: Vec<f64> = first.into_iter().collect();
    if temps.is_empty() {
        return (temps, load(0.5));
    }
    let mut loads = 0.0;
    for second in 0..WATCH {
        step(&format!("Watching the processor temperature: {} s left", WATCH - second));
        loads += load(1.0);
        temps.extend(read());
    }
    (temps, loads / WATCH as f64)
}

fn processor(sensor: &mut &'static str) -> Vec<Value> {
    let info = cpu_info();
    let speed = Speed::start();
    let (temps, usage) = watch(
        || {
            let (t, status) = sensor_read();
            *sensor = status;
            t
        },
        procs::CpuLoad::over,
        |has_sensor| {
            // typical seconds: the temperature watch, about 1 for drives and graphics, 3 for a battery report that isn't cached
            let stale = lock(&CACHE).get("battery").is_none_or(|c| win::now() - c.0 > 600.0);
            let report = procs::battery().is_some() && stale;
            lock(&RUNNING).expected = Some(if has_sensor { WATCH as f64 } else { 0.5 } + 1.0 + if report { 3.0 } else { 0.0 });
        },
    );
    let perf = speed.read();
    let whea = cached("whea", 300.0, || json!(events("Microsoft-Windows-WHEA-Logger", &[]).unwrap_or_default().iter().map(|e| e.level).collect::<Vec<_>>()));
    let count = |levels: &[u64]| whea.as_array().into_iter().flatten().filter(|l| l.as_u64().is_some_and(|l| levels.contains(&l))).count();
    vec![judge_cpu(&json!({
        "name": info.name, "cores": procs::physical_cpus(), "threads": procs::logical_cpus(), "usage": usage, "perf": perf,
        "temp": temps.last(), "temp_low": (temps.len() > 1).then(|| temps.iter().copied().fold(f64::MAX, f64::min)),
        "limits": limits(), "whea_errors": count(&[1, 2]), "whea_warnings": count(&[3]), "test": last_result("cpu"),
    }))]
}

fn drives(cards: &mut Vec<Value>) {
    step("Checking the drives");
    let disks = read_disks();
    let numbers: Vec<u32> = disks.iter().filter_map(|d| d["number"].as_u64().map(|n| n as u32)).collect();
    let letters: HashMap<String, u32> = disks
        .iter()
        .flat_map(|d| {
            let n = d["number"].as_u64().unwrap_or(0) as u32;
            d["volumes"].as_array().into_iter().flatten().filter_map(move |v| Some((v["letter"].as_str()?.to_string(), n)))
        })
        .collect();
    let errors = cached("diskev", 300.0, || {
        let mut evs = events("disk", &[7, 51, 153]).unwrap_or_default();
        evs.extend(events("Microsoft-Windows-Ntfs", &[55]).unwrap_or_default());
        disk_errors(&evs, &numbers, &letters)
    });
    for mut d in disks {
        let name = d["name"].as_str().unwrap_or("Drive").to_string();
        d["events"] = json!(errors["per"][d["number"].to_string()].as_u64().unwrap_or(0));
        section(cards, "disk", &name, |out| out.push(judge_disk(&d)));
    }
    if errors["gone"].is_object() {
        cards.push(judge_gone(&errors["gone"]));
    }
}

fn graphics(cards: &mut Vec<Value>) {
    step("Checking the graphics cards");
    let resets = cached("tdr", 300.0, || json!(events("Display", &[4101]).map(|e| e.len()).unwrap_or(0)));
    let nv = nvidia();
    for a in gpu::adapters().into_iter().filter(|a| !a.name.to_lowercase().contains("basic render")) {
        cards.push(judge_gpu(&json!({"luid": a.luid, "name": a.name, "vram": a.vram, "temp": a.temp, "nv": nv.get(&a.name),
                                     "driver_resets": resets, "test": last_result(&format!("gpu{}", a.luid))})));
    }
}

fn power(cards: &mut Vec<Value>) {
    let Some(battery) = procs::battery() else { return };
    step("Checking the battery");
    let mut d = cached("battery", 600.0, battery_report);
    d["percent"] = json!(battery.percent);
    d["plugged"] = json!(battery.plugged);
    cards.push(judge_battery(&d));
}

/// An unusual PC must not lose the whole page to one reading.
fn section(cards: &mut Vec<Value>, kind: &'static str, title: &str, build: impl FnOnce(&mut Vec<Value>)) {
    if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| build(cards))) {
        let reason = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "unexpected error".into());
        cards.push(
            verdicts::Card {
                id: format!("{kind}-error"),
                kind,
                title: title.to_string(),
                metrics: vec![("Reason", json!(reason))],
                unknown_text: "This check failed on this PC.",
                ..Default::default()
            }
            .build(),
        );
    }
}

pub fn check() -> Value {
    let mut cards = Vec::new();
    let mut sensor = "";
    *lock(&RUNNING) = Running { since: win::now(), expected: None, step: "Reading the processor".into() };
    // the processor comes first: the other checks are work of their own and would heat it up before it is measured
    section(&mut cards, "cpu", "Processor", |out| out.extend(processor(&mut sensor)));
    section(&mut cards, "disk", "Drives", drives);
    section(&mut cards, "gpu", "Graphics", graphics);
    section(&mut cards, "battery", "Battery", power);
    step("Done");
    let overall = cards.iter().filter_map(|c| c["status"].as_str()).max_by_key(|s| rank(s)).unwrap_or(UNKNOWN).to_string();
    json!({"checked": win::now(), "overall": overall, "cards": cards, "sensor": sensor})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_of_a_missing_drive_are_separate() {
        let e = |data: &str| Event { id: 51, level: 3, time: "2026-11-09".into(), data: data.into() };
        let evs = [e(r"\Device\Harddisk2\DR3"), e(r"\Device\Harddisk2\DR3"), e("volume C: is corrupt")];
        let letters = HashMap::from([("C:".to_string(), 1)]);
        assert_eq!(disk_errors(&evs, &[0, 1], &letters), json!({"per": {"1": 1}, "gone": {"count": 2, "last": "2026-11-09"}}));
        assert_eq!(disk_errors(&evs, &[2], &HashMap::new())["per"], json!({"2": 2}));
        assert_eq!(disk_errors(&[], &[0], &letters)["gone"], Value::Null);
    }

    #[test]
    fn temperature_is_watched_then_load_averaged() {
        let mut readings = [83.0, 64.0].into_iter().chain(std::iter::repeat(84.0));
        let (mut reads, mut had) = (0, false);
        let (temps, usage) = watch(
            || {
                reads += 1;
                readings.next()
            },
            |_| 5.0,
            |s| had = s,
        );
        assert_eq!((reads, temps.len(), usage, had), (WATCH + 1, WATCH as usize + 1, 5.0, true));
        assert_eq!((temps[1], *temps.last().unwrap()), (64.0, 84.0));
        let (temps, usage) = watch(|| None, |seconds| seconds * 10.0, |s| assert!(!s));
        assert!(temps.is_empty() && usage == 5.0);
    }

    #[test]
    fn a_failing_section_costs_its_own_card_only() {
        let mut cards = Vec::new();
        section(&mut cards, "disk", "Drives", |_| panic!("odd hardware"));
        section(&mut cards, "gpu", "Graphics", |out| out.push(json!({"id": "gpu1"})));
        assert_eq!((cards[0]["id"].as_str(), cards[0]["status"].as_str(), cards[0]["metrics"][0][1].as_str()), (Some("disk-error"), Some("unknown"), Some("odd hardware")));
        assert_eq!(cards[1]["id"], "gpu1");
    }

    #[test]
    fn readings_parse_and_work_is_repeatable() {
        let nv = parse_nvidia("NVIDIA GeForce X, 43, [N/A], 300, 2100, 0x0000000000000040\n");
        assert_eq!(nv["NVIDIA GeForce X"], json!({"temp": 43.0, "power": null, "clock": 300.0, "clock_max": 2100.0, "flags": 64}));
        assert!(work() == work() && work() != [0; 32]);
    }

    #[test]
    fn test_names_its_problem() {
        assert_eq!(test_start("ram", 5.0, None), Err("Unknown test.".into()));
    }
}
