//! Health verdicts and the decoders behind them: readings in, plain-language cards out. No hardware access here.
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Map, Value};

pub const GOOD: &str = "good";
pub const WARN: &str = "warn";
pub const BAD: &str = "bad";
pub const UNKNOWN: &str = "unknown";
/// Seconds the check watches the CPU temperature.
pub const WATCH: u64 = 10;
const GB: f64 = 1_073_741_824.0;
pub const THERMAL_FLAGS: u64 = 0x8 | 0x20 | 0x40; // nvidia-smi: hardware slowdown, software / hardware thermal slowdown
pub const GPU_WARN: f64 = 83.0;
pub const GPU_BAD: f64 = 90.0;
pub const GPU_STOP: f64 = 92.0;

pub fn rank(status: &str) -> u8 {
    match status {
        GOOD => 1,
        WARN => 2,
        BAD => 3,
        _ => 0,
    }
}

fn finding(level: &str, text: impl Into<String>, expected: impl Into<String>, action: &str) -> Value {
    json!({"level": level, "text": text.into(), "expected": expected.into(), "action": action})
}

/// A headline reading on a card; pct (0-100) draws a meter, level colours it.
fn tile(label: &str, value: Value, pct: Option<f64>, level: Option<&str>, note: impl Into<String>) -> Value {
    json!({"label": label, "value": value, "pct": pct.map(|p| p.clamp(0.0, 100.0)), "level": level, "note": note.into()})
}

fn blank(v: &Value) -> bool {
    v.is_null() || v.as_str() == Some("")
}

/// One row of "what is checked": the check, when it is a Warning, when it is a Problem - for this particular part.
type Criterion = (String, String, String);

fn crit(check: impl Into<String>, warn: impl Into<String>, bad: impl Into<String>) -> Criterion {
    (check.into(), warn.into(), bad.into())
}

#[derive(Default)]
pub struct Card {
    pub id: String,
    pub kind: &'static str,
    pub title: String,
    pub metrics: Vec<(&'static str, Value)>,
    pub findings: Vec<Value>,
    pub ok_text: &'static str,
    pub measured: bool,
    pub unknown_text: &'static str,
    pub sub: String,
    pub tiles: Vec<Value>,
    pub criteria: Vec<Criterion>,
}

impl Card {
    pub fn build(self) -> Value {
        let worst = self.findings.iter().filter_map(|f| f["level"].as_str()).filter(|l| *l == WARN || *l == BAD).max_by_key(|l| rank(l));
        let (status, summary) = match worst {
            Some(level) => (level.to_string(), self.findings.iter().find(|f| f["level"] == level).map(|f| f["text"].clone()).unwrap_or_default()),
            None if self.measured => (GOOD.into(), json!(self.ok_text)),
            None => (UNKNOWN.into(), json!(if self.unknown_text.is_empty() { "Can't measure this on this PC." } else { self.unknown_text })),
        };
        let tiles: Vec<Value> = self.tiles.into_iter().filter(|t| !blank(&t["value"])).collect();
        let metrics: Vec<Value> = self
            .metrics
            .into_iter()
            .filter(|(k, v)| !blank(v) && !tiles.iter().any(|t| t["label"] == *k))
            .map(|(k, v)| json!([k, v]))
            .collect();
        json!({"id": self.id, "kind": self.kind, "title": self.title, "sub": self.sub, "status": status, "summary": summary, "tiles": tiles,
               "metrics": metrics, "findings": self.findings, "criteria": self.criteria.iter().map(|c| json!([c.0, c.1, c.2])).collect::<Vec<_>>()})
    }
}

fn over(value: Option<f64>, warn: f64, bad: f64) -> Option<&'static str> {
    value.and_then(|v| if v >= bad { Some(BAD) } else if v >= warn { Some(WARN) } else { None })
}

fn temp_text(t: Option<f64>) -> Value {
    t.map(|t| json!(format!("{t:.0} °C"))).unwrap_or(Value::Null)
}

/// A reading as text: whole numbers without a decimal point.
fn show(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

/// A present, non-zero number (or true).
fn truthy(v: &Value) -> bool {
    crate::store::truthy(v, false)
}

pub fn judge_disk(d: &Value) -> Value {
    let mut f = Vec::new();
    let smart = d["smart"].as_object().filter(|s| !s.is_empty());
    let nv = d["nvme"].as_object().map(|_| &d["nvme"]);
    let raw = |id: &str| -> Option<u64> { smart?.get(id)?.get(2)?.as_u64().map(|r| r & 0xFFFF_FFFF) };
    if truthy(&d["predict_fail"]) {
        f.push(finding(BAD, "The drive's own self-check predicts it is going to fail.", "No failure predicted", "Back up your files now and replace the drive."));
    }
    let mut metrics = Vec::new();
    let mut tiles = Vec::new();
    let mut temp = d["temp"].clone();
    if let Some(nv) = nv {
        temp = nv["temp"].clone();
        let used = num(&nv["used"]).unwrap_or(0.0);
        tiles.push(tile("Life used", json!(format!("{} %", show(&nv["used"]))), Some(used), over(Some(used), 80.0, 100.0), ""));
        metrics.extend([("Spare blocks", json!(format!("{} %", show(&nv["spare"])))), ("Media errors", nv["media_errors"].clone()),
            ("Power-on hours", nv["hours"].clone()), ("Unsafe shutdowns", nv["unsafe"].clone())]);
        if truthy(&nv["critical"]) {
            f.push(finding(BAD, format!("The SSD raised a critical warning (code {}).", show(&nv["critical"])), "No warnings", "Back up now and replace the drive."));
        }
        if num(&nv["spare"]) < num(&nv["spare_threshold"]) {
            f.push(finding(BAD, format!("Spare blocks are down to {} %.", show(&nv["spare"])), format!("At least {} %", show(&nv["spare_threshold"])), "Replace the SSD."));
        }
        if let Some(level) = over(Some(used), 80.0, 100.0) {
            f.push(finding(level, format!("The SSD has used {} % of its rated life.", show(&nv["used"])), "Below 80 %", "Keep backups and plan a replacement."));
        }
        if truthy(&nv["media_errors"]) {
            f.push(finding(WARN, format!("The SSD recorded {} unrecoverable data errors.", show(&nv["media_errors"])), "0", "Back up; if the number grows, replace the SSD."));
        }
    } else if let Some(s) = smart {
        if let Some(entry) = s.get("194").or_else(|| s.get("190")) {
            let t = entry.get(2).and_then(Value::as_u64).unwrap_or(0) & 0xFF;
            temp = if t > 0 && t < 120 { json!(t) } else { Value::Null }; // some vendors store something else here
        }
        let value = |id| raw(id).map(|v| json!(v)).unwrap_or(Value::Null);
        metrics.extend([("Reallocated sectors", value("5")), ("Pending sectors", value("197")), ("Uncorrectable sectors", value("198")), ("Power-on hours", value("9"))]);
        let [moved, pending, lost] = ["5", "197", "198"].map(|id| raw(id).unwrap_or(0));
        let unreadable = pending > 0 || lost > 0;
        tiles.push(tile("Bad sectors", json!(moved + pending + lost), None, if unreadable { Some(BAD) } else if moved > 0 { Some(WARN) } else { None }, ""));
        if unreadable {
            f.push(finding(BAD, format!("The drive has unreadable sectors (pending {pending}, uncorrectable {lost})."), "0", "Back up now and replace the drive."));
        }
        if moved > 0 {
            f.push(finding(WARN, format!("{moved} bad sectors have been replaced by spares."), "0", "Back up regularly; replace the drive if the number grows."));
        }
    }
    let (warm, hot) = if nv.is_some() { (70.0, 80.0) } else { (55.0, 65.0) }; // NVMe SSDs are rated to run far warmer than hard disks
    let level = over(num(&temp), warm, hot);
    tiles.insert(0, tile("Temperature", temp_text(num(&temp)), num(&temp), level, ""));
    if let Some(level) = level {
        f.push(finding(level, format!("Drive temperature is {} °C.", show(&temp)), format!("Below {warm} °C"), "Improve airflow; avoid blocking the vents."));
    }
    let volumes = d["volumes"].as_array().map(Vec::as_slice).unwrap_or_default();
    for v in volumes {
        let (free_bytes, total) = (num(&v["free"]).unwrap_or(0.0), num(&v["total"]).unwrap_or(0.0));
        let free = if total > 0.0 { free_bytes / total * 100.0 } else { 100.0 };
        let letter = show(&v["letter"]);
        let mut t = tile("", json!(format!("{:.0} GB", free_bytes / GB)), Some(100.0 - free), (free < 10.0).then_some(WARN), format!("{free:.0} % free"));
        t["label"] = json!(format!("Free on {letter}"));
        tiles.push(t);
        if free < 10.0 {
            f.push(finding(WARN, format!("Drive {letter} has only {free:.0} % free space."), "At least 10 % free", "Delete or move files (see the Storage page)."));
        }
    }
    if truthy(&d["events"]) {
        f.push(finding(WARN, format!("Windows logged {} read/write errors on this drive in the last 30 days.", show(&d["events"])), "0",
            "Back up, check the cable or connection, and watch whether the number grows."));
    }
    let predicts = !d["predict_fail"].is_null();
    let measured = nv.is_some() || smart.is_some() || predicts;
    let size = num(&d["size"]).filter(|s| *s != 0.0).map(|s| format!("{:.0} GB", s / 1e9));
    let sub = [d["bus"].as_str().map(str::to_string), size].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    // only what this drive actually reports is listed as checked
    let mut criteria = Vec::new();
    if predicts {
        criteria.push(crit("Drive predicts its own failure", "–", "Yes"));
    }
    if nv.is_some() || smart.is_some() {
        criteria.push(crit("Temperature", format!("{warm} °C or more"), format!("{hot} °C or more")));
    }
    if let Some(nv) = nv {
        criteria.extend([crit("Rated life used", "80 % or more", "100 % or more"), crit("Spare blocks", "–", format!("Below {} %", show(&nv["spare_threshold"]))),
            crit("Critical warning from the drive", "–", "Any"), crit("Unrecoverable data errors", "1 or more", "–")]);
    } else if let Some(s) = smart {
        if s.contains_key("5") {
            criteria.push(crit("Reallocated sectors", "1 or more", "–"));
        }
        if s.contains_key("197") || s.contains_key("198") {
            criteria.push(crit("Pending or uncorrectable sectors", "–", "1 or more"));
        }
    }
    if !volumes.is_empty() {
        criteria.push(crit("Free space on each volume", "Under 10 %", "–"));
    }
    criteria.push(crit("Windows read/write errors, 30 days", "1 or more", "–"));
    Card {
        id: format!("disk{}", show(&d["number"])),
        kind: "disk",
        title: show(&d["name"]),
        metrics,
        findings: f,
        ok_text: "No problems found.",
        measured,
        unknown_text: "This drive does not report health information.",
        sub,
        tiles,
        criteria,
    }
    .build()
}

/// Temperature limits for one processor model, in °C: the chip's own maximum and the warn / bad / test-stop points.
/// "by_design" chips are built to sit at their maximum under full load, so only going past it is a fault.
/// shortcut: AMD maximums are per series (the chip can't be asked), add the model here when a series has an exception.
pub fn cpu_limits(name: &str, vendor: &str, tjmax: Option<i64>) -> Value {
    static INTEL_K: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"i[79]-1[234]\d{3}K").unwrap());
    static RYZEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Ryzen (?:\d )?(?:PRO )?(?:\d )?(\d{4})([A-Z0-9]*)").unwrap());
    static OLD_TR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Threadripper (PRO )?[12]9").unwrap());
    static NEW_2XX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Ryzen \d (PRO )?2\d\d\b").unwrap());
    let mut by_design = false;
    let limit: i64 = if vendor == "GenuineIntel" {
        by_design = INTEL_K.is_match(name);
        tjmax.filter(|t| *t != 0).unwrap_or(100) // read from the chip when the sensor driver is available
    } else {
        let mut limit = 95;
        if name.contains("Threadripper") {
            limit = if OLD_TR.is_match(name) { 68 } else { 95 };
        } else if name.contains("Ryzen AI") || NEW_2XX.is_match(name) {
            limit = 100;
        } else if let Some(m) = RYZEN.captures(name) {
            let model: i64 = m[1].parse().unwrap_or(0);
            let suffix = &m[2];
            let (series, tens) = (model / 1000, model / 10 % 10);
            if suffix.starts_with(['H', 'U']) {
                // laptop chips
                if series == 3 || series == 4 {
                    limit = 105;
                } else if series == 5 {
                    limit = if model % 100 == 25 { 95 } else { 105 };
                } else if series >= 7 {
                    limit = if series == 7 && (tens == 2 || tens == 3) { 95 } else { 100 };
                }
            } else if series == 5 {
                limit = if suffix.starts_with('G') || (model, suffix) == (5600, "X") { 95 } else { 90 };
            } else if series == 7 || series == 9 {
                limit = if series == 7 && suffix.contains("X3D") { 89 } else { 95 };
                by_design = true;
            } else if (model, suffix) == (2700, "X") {
                limit = 85;
            }
        }
        limit
    };
    let (warn, bad, stop) = if by_design {
        (limit + 2, limit + 4, limit + 4)
    } else {
        let warn = (limit - 10).max((limit - 5).min(85));
        let bad = (limit - 3).max(limit.min(90));
        (warn, bad, bad + 1)
    };
    json!({"limit": limit, "warn": warn, "bad": bad, "stop": stop, "by_design": by_design})
}

pub fn judge_cpu(d: &Value) -> Value {
    let mut f = Vec::new();
    let temp = num(&d["temp"]);
    let test = d["test"].as_object().map(|_| &d["test"]);
    let lim = if d["limits"].is_object() { d["limits"].clone() } else { cpu_limits("", "", None) };
    let get = |k: &str| lim[k].as_i64().unwrap_or(0);
    let (limit, heavy_warn, heavy_bad, stop) = (get("limit"), get("warn"), get("bad"), get("stop"));
    let by_design = lim["by_design"].as_bool().unwrap_or(false);
    let mut metrics = vec![("Maximum for this processor", temp.map(|_| json!(format!("{limit} °C"))).unwrap_or_default())];
    let usage = num(&d["usage"]);
    let busy = usage.unwrap_or(0.0) >= 40.0;
    let light = if by_design { (limit - 15, limit) } else { (70.max(limit - 30), limit - 10) };
    let criteria = vec![
        crit("Temperature while busy (40 % load or more)", format!("{heavy_warn} °C or more"), format!("{heavy_bad} °C or more")),
        crit(format!("Temperature at light load (stays that high for {WATCH} s)"), format!("Above {} °C", light.0), format!("{} °C or more", light.1)),
        crit("Load test: wrong calculation results", "–", "Any"),
        crit("Load test: hottest temperature", format!("{heavy_warn} °C or more"), format!("{heavy_bad} °C or more (test stops at {stop} °C)")),
        crit("Load test: average speed, % of base clock", "Under 90 %", format!("Under 70 % while {} °C or hotter", heavy_warn - 5)),
        crit("Windows hardware error log, 30 days", "Corrected errors", "Uncorrected errors"),
    ];
    let (warn, bad) = if busy { (heavy_warn, heavy_bad) } else { light }; // nearly idle: it should be well below its limit
    let low = num(&d["temp_low"]); // lowest reading while watched: at light load a brief spike isn't a fault
    let judged = match (busy, low) {
        (false, Some(low)) => Some(low),
        _ => temp,
    };
    let now = judged.and_then(|j| {
        if j >= bad as f64 {
            Some(BAD)
        } else if (busy && j >= warn as f64) || (!busy && j > warn as f64) {
            Some(WARN)
        } else {
            None
        }
    });
    let note = match (temp, low) {
        (None, _) => "not available".to_string(),
        (_, None) => String::new(),
        (_, Some(low)) => format!("lowest {low:.0} °C in {WATCH} s"),
    };
    let perf = num(&d["perf"]);
    let tiles = vec![
        tile("Temperature", if temp.is_none() { json!("—") } else { temp_text(temp) }, temp, now, note),
        tile("Load now", usage.map(|u| json!(format!("{u:.0} %"))).unwrap_or_default(), usage, None, ""),
        tile("Speed now", perf.map(|p| json!(format!("{p:.0} %"))).unwrap_or_default(), None, None, "of base clock"),
    ];
    if let Some(level) = now {
        let t = temp.unwrap_or(0.0);
        let text = if busy {
            format!("CPU temperature is {t:.0} °C under load.")
        } else if let Some(low) = low {
            format!("CPU temperature stayed at {low:.0} °C or higher for {WATCH} seconds at light load.")
        } else {
            format!("CPU temperature is {t:.0} °C at light load.")
        };
        let expected = if busy { format!("Below {warn} °C under load") } else { format!("{warn} °C or less at light load") };
        f.push(finding(level, text, expected, "Clean the vents and fan, use a hard flat surface or cooling pad, and consider new thermal paste."));
    }
    let hottest = [temp, test.and_then(|t| num(&t["max_temp"]))].into_iter().flatten().reduce(f64::max);
    if by_design && hottest.is_some_and(|h| h >= (limit - 7) as f64) {
        f.push(finding("info", format!("This processor is built to run up to {limit} °C under full load, so high readings are normal for it."), "", ""));
    }
    let (errors, warnings) = (d["whea_errors"].as_u64().unwrap_or(0), d["whea_warnings"].as_u64().unwrap_or(0));
    if errors + warnings > 0 {
        f.push(finding(if errors > 0 { BAD } else { WARN }, format!("Windows recorded {} hardware error(s) in the last 30 days.", errors + warnings), "0",
            "Remove any overclock, update the BIOS and chipset drivers; if they continue, have the hardware checked."));
    }
    if let Some(t) = test {
        let early = if t["reason"] != "finished" { " (stopped early)" } else { "" };
        let avg = num(&t["avg_perf"]);
        metrics.extend([
            ("Test length", json!(format!("{:.1} min{early}", num(&t["seconds"]).unwrap_or(0.0) / 60.0))),
            ("Speed under load", avg.map(|a| json!(format!("{a:.0} % of base (lowest {:.0} %)", num(&t["min_perf"]).unwrap_or(a)))).unwrap_or_default()),
            ("Hottest in test", temp_text(num(&t["max_temp"]))),
            ("Wrong results", t["errors"].clone()),
        ]);
        if truthy(&t["errors"]) {
            f.push(finding(BAD, format!("The CPU produced {} wrong calculation result(s).", show(&t["errors"])), "0",
                "Remove any overclock or undervolt and update the BIOS; if it repeats the CPU or memory is faulty."));
        }
        let peak = num(&t["max_temp"]);
        if let Some(a) = avg.filter(|a| *a < 90.0) {
            // slow while cool (or unmeasured) points to power settings, not a fault
            let hot = peak.is_some_and(|p| p >= (heavy_warn - 5) as f64);
            f.push(finding(if a < 70.0 && hot { BAD } else { WARN }, format!("Under full load the CPU slowed to {a:.0} % of its base speed."), "100 % or more",
                "Plug in the charger, pick a high-performance power mode and improve cooling; this is usually heat or power limits."));
        }
        let level = over(peak, heavy_warn as f64, heavy_bad as f64);
        if level.is_some() || t["reason"] == "temperature" {
            f.push(finding(level.unwrap_or(BAD), format!("The CPU reached {:.0} °C in the load test.", peak.unwrap_or(0.0)), format!("Below {heavy_warn} °C"),
                "Clean the cooling system and replace the thermal paste."));
        }
    }
    Card {
        id: "cpu".into(),
        kind: "cpu",
        title: d["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Processor").to_string(),
        metrics,
        findings: f,
        ok_text: if test.is_some() { "Healthy under load." } else { "Temperature is normal. Run a load test for a full check." },
        measured: temp.is_some() || test.is_some_and(|t| num(&t["seconds"]).unwrap_or(0.0) >= 60.0),
        unknown_text: "Run the 5 minute test to check the CPU.",
        sub: format!("{} cores · {} threads", show(&d["cores"]), show(&d["threads"])),
        tiles,
        criteria,
    }
    .build()
}

pub fn judge_gpu(d: &Value) -> Value {
    let mut f = Vec::new();
    let nv = d["nv"].as_object().filter(|o| !o.is_empty()).map(|_| &d["nv"]);
    let temp = num(&d["temp"]).or_else(|| nv.and_then(|n| num(&n["temp"])));
    let mut test = d["test"].as_object().map(|_| &d["test"]);
    let mut metrics = Vec::new();
    let field = |k: &str| nv.and_then(|n| num(&n[k]));
    let clock = field("clock").filter(|c| *c != 0.0 && field("clock_max").is_some_and(|m| m != 0.0));
    let max = field("clock_max").unwrap_or(0.0);
    let tiles = vec![
        tile("Temperature", if temp.is_none() { json!("—") } else { temp_text(temp) }, temp, over(temp, GPU_WARN, GPU_BAD), if temp.is_none() { "not reported" } else { "" }),
        tile("Power", field("power").map(|p| json!(format!("{p:.0} W"))).unwrap_or_default(), None, None, ""),
        tile("Clock", clock.map(|c| json!(format!("{c:.0} MHz"))).unwrap_or_default(), clock.map(|c| c / max * 100.0), None,
            clock.map(|_| format!("of {max:.0}")).unwrap_or_default()),
    ];
    let mut criteria = Vec::new();
    if temp.is_some() {
        criteria.push(crit("Temperature", format!("{GPU_WARN} °C or more"), format!("{GPU_BAD} °C or more")));
    }
    if nv.is_some() {
        criteria.push(crit("Slowing itself down for heat or power", "Yes", "–"));
    }
    criteria.extend([crit("Display driver resets, 30 days", "–", "1 or more"), crit("Load test: wrong images or crash", "–", "Any"),
        crit("Load test: hottest temperature", format!("{GPU_WARN} °C or more"), format!("{GPU_BAD} °C or more (test stops at {GPU_STOP} °C)"))]);
    if let Some(level) = over(temp, GPU_WARN, GPU_BAD) {
        f.push(finding(level, format!("GPU temperature is {:.0} °C.", temp.unwrap_or(0.0)), format!("Below {GPU_WARN} °C"), "Clean the vents and fan and improve airflow."));
    }
    if nv.and_then(|n| n["flags"].as_u64()).unwrap_or(0) & THERMAL_FLAGS != 0 {
        f.push(finding(WARN, "The graphics card is slowing itself down because of heat or power.", "No thermal slowdown", "Improve cooling."));
    }
    if truthy(&d["driver_resets"]) {
        f.push(finding(BAD, format!("Windows had to reset the display driver {} time(s) in the last 30 days.", show(&d["driver_resets"])), "0",
            "Reinstall the graphics driver and remove any overclock; if it continues the card may be faulty."));
    }
    if let Some(elsewhere) = test.map(|t| &t["elsewhere"]).filter(|e| truthy(e)) {
        f.push(finding("info", format!("The last test ran on {}, not on this card: the browser chose that one.", show(elsewhere)), "",
            "In Windows Settings > System > Display > Graphics, set Microsoft Edge to High performance (or Power saving for the built-in card), restart the browser and test again."));
        test = None;
    }
    if let Some(t) = test {
        let early = if t["reason"] != "finished" { " (stopped early)" } else { "" };
        metrics.extend([
            ("Test length", json!(format!("{:.1} min{early}", num(&t["seconds"]).unwrap_or(0.0) / 60.0))),
            ("Hottest in test", temp_text(num(&t["max_temp"]))),
            ("Wrong frames", t["errors"].clone()),
        ]);
        if truthy(&t["errors"]) || truthy(&t["lost"]) {
            f.push(finding(BAD, "The graphics card produced wrong images or crashed during the test.", "No errors",
                "Update or reinstall the driver, remove any overclock; if it repeats the card is faulty."));
        }
        let level = over(num(&t["max_temp"]), GPU_WARN, GPU_BAD);
        if level.is_some() || t["reason"] == "temperature" {
            f.push(finding(level.unwrap_or(BAD), format!("The graphics card reached {:.0} °C in the load test.", num(&t["max_temp"]).unwrap_or(0.0)),
                format!("Below {GPU_WARN} °C"), "Clean the cooling system."));
        }
        if truthy(&t["throttled"]) {
            f.push(finding(WARN, "The graphics card slowed itself down during the test.", "No thermal slowdown", "Improve cooling."));
        }
    }
    let vram = num(&d["vram"]).filter(|v| *v > 0.0);
    Card {
        id: format!("gpu{}", show(&d["luid"])),
        kind: "gpu",
        title: show(&d["name"]),
        metrics,
        findings: f,
        ok_text: "No problems found.",
        measured: temp.is_some() || test.is_some_and(|t| num(&t["seconds"]).unwrap_or(0.0) >= 60.0),
        unknown_text: "This graphics card does not report its temperature. A load test can still check it for errors.",
        sub: vram.map(|v| format!("{:.1} GB video memory", v / GB)).unwrap_or_else(|| "Graphics card".into()),
        tiles,
        criteria,
    }
    .build()
}

pub fn judge_battery(d: &Value) -> Value {
    let mut f = Vec::new();
    let nonzero = |k: &str| num(&d[k]).filter(|v| *v != 0.0);
    let (full, design) = (nonzero("full"), nonzero("design"));
    let health = full.zip(design).map(|(f, d)| f / d * 100.0);
    let metrics = vec![
        ("Full charge", full.map(|v| json!(format!("{:.1} Wh", v / 1000.0))).unwrap_or_default()),
        ("When new", design.map(|v| json!(format!("{:.1} Wh", v / 1000.0))).unwrap_or_default()),
    ];
    let level = health.and_then(|h| if h < 50.0 { Some(BAD) } else if h < 80.0 { Some(WARN) } else { None });
    let percent = num(&d["percent"]);
    let tiles = vec![
        tile("Capacity left", health.map(|h| json!(format!("{:.0} %", h.min(100.0)))).unwrap_or_default(), health, level, "of new"),
        tile("Charge now", percent.map(|p| json!(format!("{p:.0} %"))).unwrap_or_default(), percent, None, ""),
        tile("Charge cycles", d["cycles"].clone(), None, None, ""),
    ];
    if let Some((h, level)) = health.zip(level) {
        let action = if h >= 50.0 { "Plan to replace the battery." } else { "Replace the battery." };
        f.push(finding(level, format!("The battery holds {h:.0} % of what it did when new."), "80 % or more", action));
    }
    Card {
        id: "battery".into(),
        kind: "battery",
        title: "Battery".into(),
        metrics,
        findings: f,
        ok_text: "Battery capacity is good.",
        measured: health.is_some(),
        unknown_text: "Windows did not report the battery capacity.",
        sub: match d["plugged"].as_bool() {
            Some(true) => "Plugged in".into(),
            Some(false) => "On battery".into(),
            None => String::new(),
        },
        tiles,
        criteria: vec![crit("Capacity left compared with new", "Under 80 %", "Under 50 %")],
    }
    .build()
}

/// Errors for a drive that is no longer there.
pub fn judge_gone(d: &Value) -> Value {
    let text = format!("{} drive errors were logged for a drive that is not connected now (last on {}).", show(&d["count"]), show(&d["last"]));
    Card {
        id: "disk-gone".into(),
        kind: "log",
        title: "A drive no longer connected".into(),
        findings: vec![finding(WARN, text, "0", "If that was an external drive or USB stick, back it up and check its cable before using it again.")],
        sub: "From the Windows event log".into(),
        tiles: vec![tile("Errors (30 days)", d["count"].clone(), None, Some(WARN), ""), tile("Last error", d["last"].clone(), None, None, "")],
        criteria: vec![crit("Errors logged for a drive not connected now, 30 days", "1 or more", "–")],
        ..Card::default()
    }
    .build()
}

// ---------------------------------------------------------------- decoders
/// AMD Zen SMN register 0x59800: bits 31:21 in 0.125 °C steps, minus 49 °C when the range bit (19) is set.
pub fn decode_tctl(raw: u64, name: &str) -> f64 {
    let mut t = (raw >> 21) as f64 * 0.125;
    if raw & 0x80000 != 0 {
        t -= 49.0;
    }
    // these report an inflated "control" temperature
    for (models, offset) in [(&["1600X", "1700X", "1800X"][..], 20.0), (&["2700X"], 10.0), (&["Threadripper 19", "Threadripper 29"], 27.0)] {
        if models.iter().any(|m| name.contains(m)) {
            t -= offset;
        }
    }
    t
}

/// Intel MSRs 0x1A2, 0x1B1, 0x19C -> (temperature, the chip's maximum). Readings are degrees below that maximum.
pub fn decode_intel(target: u64, package: u64, core: u64) -> (Option<i64>, i64) {
    let mut tjmax = (target >> 16 & 0xFF) as i64;
    if !(60..=125).contains(&tjmax) {
        tjmax = 100;
    }
    let below = |r: u64| tjmax - (r >> 16 & 0x7F) as i64;
    if package != 0 {
        return (Some(below(package)), tjmax); // all zero means the register isn't there (old chips, virtual machines)
    }
    if core & 0x8000_0000 != 0 {
        return (Some(below(core)), tjmax); // one core's reading, flagged valid
    }
    (None, tjmax)
}

/// NVMe health log page, or None when the bytes aren't a believable log (some RAID drivers answer with filler).
pub fn decode_nvme(b: &[u8]) -> Option<Value> {
    if b.len() < 192 {
        return None;
    }
    let n = |a: usize| u64::try_from(u128::from_le_bytes(b[a..a + 16].try_into().unwrap_or_default())).unwrap_or(u64::MAX);
    let temp = i64::from(u16::from_le_bytes([b[1], b[2]])) - 273;
    if !(-20..=120).contains(&temp) || b[3] > 100 || b[4] > 100 {
        return None;
    }
    Some(json!({"critical": b[0], "temp": temp, "spare": b[3], "spare_threshold": b[4], "used": b[5], "hours": n(128), "unsafe": n(144), "media_errors": n(160)}))
}

/// The 512-byte ATA SMART table: 30 entries of 12 bytes after a 2-byte version -> {id: [current, worst, raw]}.
pub fn parse_smart(table: &[u8]) -> Map<String, Value> {
    let mut out = Map::new();
    for e in table.get(2..).unwrap_or_default().chunks_exact(12).take(30) {
        if e[0] != 0 {
            let raw = e[5..11].iter().rev().fold(0u64, |a, &x| (a << 8) | u64::from(x));
            out.insert(e[0].to_string(), json!([e[3], e[4], raw]));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub id: u32,
    pub level: u32,
    pub time: String,
    pub data: String,
}

/// wevtutil /f:xml output. None when it isn't XML.
pub fn parse_events(xml: &str) -> Option<Vec<Event>> {
    let wrapped = format!("<r>{}</r>", xml.trim_start_matches('\u{feff}'));
    let doc = roxmltree::Document::parse(&wrapped).ok()?;
    let named = |n: &roxmltree::Node, name: &str| n.is_element() && n.tag_name().name() == name;
    let events = doc.descendants().filter(|n| named(n, "Event")).map(|e| {
        let system = e.children().find(|c| named(c, "System"));
        let child = |name| system.and_then(|s| s.children().find(|c| named(c, name)));
        let number = |name| child(name).and_then(|c| c.text()).and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        Event {
            id: number("EventID"),
            level: number("Level"),
            time: child("TimeCreated").and_then(|t| t.attribute("SystemTime")).unwrap_or("").chars().take(10).collect(),
            data: e.descendants().filter(|n| named(n, "Data")).map(|n| n.text().unwrap_or("")).collect::<Vec<_>>().join(" "),
        }
    });
    Some(events.collect())
}

/// powercfg /batteryreport /xml -> {design, full, cycles} in mWh, summed over batteries.
pub fn parse_battery_report(xml: &str) -> Option<Value> {
    let doc = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}')).ok()?;
    let (mut design, mut full, mut cycles) = (0u64, 0u64, Value::Null);
    for battery in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "Battery") {
        let text = |name: &str| battery.children().find(|c| c.tag_name().name() == name).and_then(|c| c.text()).unwrap_or("").trim().to_string();
        let number = |name: &str| if text(name).is_empty() { Some(0) } else { text(name).parse::<u64>().ok() };
        design += number("DesignCapacity")?;
        full += number("FullChargeCapacity")?;
        if let Some(c) = text("CycleCount").parse::<u64>().ok().filter(|c| *c != 0) {
            cycles = json!(c);
        }
    }
    Some(json!({"design": design, "full": full, "cycles": cycles}))
}

/// The adapter with the highest average utilisation over the samples, or None if none was really loaded.
pub fn busiest(loads: &[std::collections::HashMap<String, f64>]) -> Option<String> {
    let mut total: std::collections::BTreeMap<&String, f64> = Default::default();
    for sample in loads {
        for (luid, u) in sample {
            *total.entry(luid).or_default() += u / loads.len() as f64;
        }
    }
    let best = total.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
    (best.1 >= 30.0).then(|| best.0.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers compare by value (17 and 17.0 are the same reading to the page).
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 1e-9,
            (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b)),
            (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w))),
            _ => a == b,
        }
    }

    /// Every case in the fixture file was produced by the original Python health.py; the port must answer the same.
    #[test]
    fn same_answers_as_the_python_version() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../tests/python_health.json")).unwrap();
        assert!(cases.len() > 100);
        for (i, case) in cases.iter().enumerate() {
            let input = &case["input"];
            let text = |k: &str| input[k].as_str().unwrap_or("");
            let int = |k: &str| input[k].as_u64().unwrap_or(0);
            let bytes = |k: &str| input[k].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u8).collect::<Vec<u8>>();
            let got = match case["fn"].as_str().unwrap() {
                "judge_disk" => judge_disk(input),
                "judge_cpu" => judge_cpu(input),
                "judge_gpu" => judge_gpu(input),
                "judge_battery" => judge_battery(input),
                "judge_gone" => judge_gone(input),
                "cpu_limits" => cpu_limits(text("name"), text("vendor"), input["tjmax"].as_i64()),
                "decode_tctl" => json!(decode_tctl(int("raw"), text("name"))),
                "decode_intel" => {
                    let (t, max) = decode_intel(int("target"), int("package"), int("core"));
                    json!([t, max])
                }
                "decode_nvme" => json!(decode_nvme(&bytes("bytes"))),
                "parse_smart" => Value::Object(parse_smart(&bytes("bytes"))),
                "parse_events" => {
                    let list = parse_events(text("xml")).unwrap();
                    json!(list.iter().map(|e| json!({"id": e.id, "level": e.level, "time": e.time, "data": e.data})).collect::<Vec<_>>())
                }
                "parse_battery_report" => parse_battery_report(text("xml")).unwrap(),
                other => panic!("unknown case {other}"),
            };
            assert!(same(&got, &case["output"]), "case {i} {}: {input}\n  python: {}\n  rust:   {got}", case["fn"], case["output"]);
        }
    }

    #[test]
    fn busiest_needs_real_load() {
        let m = |v: &[(&str, f64)]| v.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        assert_eq!(busiest(&[m(&[("a", 2.0), ("b", 95.0)]), m(&[("a", 40.0), ("b", 90.0)])]), Some("b".into()));
        assert_eq!(busiest(&[m(&[("a", 5.0)])]), None);
        assert_eq!(busiest(&[]), None);
    }
}
