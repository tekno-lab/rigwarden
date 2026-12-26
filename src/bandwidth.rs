//! Per-app bandwidth from ETW "Microsoft-Windows-Kernel-Network" (TCP + UDP, IPv4 + IPv6). Windows only lets
//! administrators start the trace, so without admin the Network page shows connection counts only.
use std::collections::{BTreeMap, HashMap};
use std::ptr::null;
use std::sync::{LazyLock, Mutex};

use serde_json::{json, Value};
use windows_sys::Win32::System::Diagnostics::Etw::*;

use crate::store::lock;
use crate::{procs, win};

const NAME: &str = "RigWardenNet";
const PROVIDER: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0x7DD42A49_5329_4832_8DFD_43D979153A88);
const SEND: [u16; 4] = [10, 26, 42, 58];
const RECV: [u16; 4] = [11, 27, 43, 59];

/// pid -> [received, sent] since the trace started. Separate from the rest because the trace thread writes it.
static PID_BYTES: LazyLock<Mutex<HashMap<u32, [u64; 2]>>> = LazyLock::new(Default::default);

#[derive(Default)]
struct Bw {
    session: u64,
    started: bool,
    error: String,
    last: HashMap<u32, [u64; 2]>,
    /// app name -> [down B/s, up B/s]
    rates: BTreeMap<String, [f64; 2]>,
    totals: BTreeMap<String, [u64; 2]>,
    last_t: f64,
}

static BW: LazyLock<Mutex<Bw>> = LazyLock::new(Default::default);

/// One event: PID and size, then addresses. Returns (pid, size, is_send) or None for anything not counted.
fn parse(id: u16, data: &[u8]) -> Option<(u32, u64, bool)> {
    let send = SEND.contains(&id);
    if (!send && !RECV.contains(&id)) || data.len() < 8 {
        return None;
    }
    let u = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let v6 = matches!(id, 26 | 27 | 58 | 59);
    // loopback is not network traffic
    let loopback = if v6 { data.get(8..24).is_some_and(|a| a[15] == 1 && a[..15].iter().all(|&b| b == 0)) } else { data.get(8) == Some(&127) };
    (!loopback).then(|| (u(0), u64::from(u(4)), send))
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    let r = &*record;
    let n = (r.UserDataLength as usize).min(48);
    if r.UserData.is_null() {
        return;
    }
    let data = std::slice::from_raw_parts(r.UserData as *const u8, n);
    if let Some((pid, size, send)) = parse(r.EventHeader.EventDescriptor.Id, data) {
        lock(&PID_BYTES).entry(pid).or_default()[usize::from(send)] += size;
    }
}

/// EVENT_TRACE_PROPERTIES followed by room for the session name.
fn properties() -> Vec<u64> {
    let head = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
    let size = head + 256;
    let mut buf = vec![0u64; size.div_ceil(8)];
    // SAFETY: the buffer is zeroed, 8-byte aligned and larger than the struct.
    let p = unsafe { &mut *(buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES) };
    p.Wnode.BufferSize = size as u32;
    p.Wnode.Flags = 0x0002_0000; // WNODE_FLAG_TRACED_GUID
    p.Wnode.ClientContext = 1;
    p.LogFileMode = 0x100; // EVENT_TRACE_REAL_TIME_MODE
    p.LoggerNameOffset = head as u32;
    buf
}

fn stop_session(handle: u64, name: *const u16) {
    let mut props = properties();
    unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: handle }, name, props.as_mut_ptr() as *mut _, 1) };
}

/// Start the trace session. Err explains why it cannot run.
fn start() -> Result<u64, String> {
    let mut name = win::wide(NAME);
    stop_session(0, name.as_ptr()); // a session left behind by a crashed copy
    let mut props = properties();
    let mut session = CONTROLTRACE_HANDLE { Value: 0 };
    let err = unsafe { StartTraceW(&mut session, name.as_ptr(), props.as_mut_ptr() as *mut _) };
    if err != 0 {
        return Err(format!("StartTrace failed ({err})"));
    }
    let err = unsafe { EnableTraceEx2(session, &PROVIDER, 1, 5, u64::MAX, 0, 0, null()) };
    if err != 0 {
        stop_session(session.Value, null());
        return Err(format!("EnableTrace failed ({err})"));
    }
    let mut log: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
    log.LoggerName = name.as_mut_ptr();
    log.Anonymous1.ProcessTraceMode = 0x100 | 0x1000_0000; // real time | event records
    log.Anonymous2.EventRecordCallback = Some(on_event);
    let trace = unsafe { OpenTraceW(&mut log) };
    if trace.Value == u64::MAX || trace.Value == 0xFFFF_FFFF {
        stop_session(session.Value, null());
        return Err("OpenTrace failed".into());
    }
    std::thread::spawn(move || {
        // blocks until the session is stopped
        unsafe { ProcessTrace(&trace, 1, null(), null()) };
        unsafe { CloseTrace(trace) };
    });
    Ok(session.Value)
}

pub fn stop() {
    let mut b = lock(&BW);
    if !b.started {
        return;
    }
    stop_session(b.session, null());
    lock(&PID_BYTES).clear();
    *b = Bw::default();
}

/// Turn the cumulative per-PID counters into per-app rates (called every sampler tick).
pub fn tick(now: f64) {
    let mut b = lock(&BW);
    if !b.started {
        if !win::is_admin() {
            b.error = "admin".into();
            return;
        }
        match start() {
            Ok(session) => {
                *b = Bw { session, started: true, last_t: now, ..Bw::default() };
            }
            Err(e) => b.error = e,
        }
        return;
    }
    let dt = (now - b.last_t).max(0.2);
    b.last_t = now;
    let snap = lock(&PID_BYTES).clone();
    let names = procs::names();
    let mut rates: BTreeMap<String, [f64; 2]> = BTreeMap::new();
    let mut totals: BTreeMap<String, [u64; 2]> = BTreeMap::new();
    for (&pid, &bytes) in &snap {
        let app = if pid == 0 { "System".to_string() } else { names.get(&pid).cloned().unwrap_or_else(|| format!("pid {pid}")) };
        let before = b.last.get(&pid).copied().unwrap_or(bytes);
        let t = totals.entry(app.clone()).or_default();
        let r = rates.entry(app).or_default();
        for i in 0..2 {
            t[i] += bytes[i];
            r[i] += bytes[i].saturating_sub(before[i]) as f64 / dt;
        }
    }
    b.last = snap;
    b.rates = rates;
    b.totals = totals;
}

pub fn payload() -> Value {
    if !win::is_admin() {
        return json!({"available": false, "reason": "admin", "apps": []});
    }
    let b = lock(&BW);
    if !b.started {
        return json!({"available": false, "reason": if b.error.is_empty() { "starting" } else { &b.error }, "apps": []});
    }
    let apps: Vec<Value> = b
        .totals
        .iter()
        .map(|(name, t)| {
            let r = b.rates.get(name).copied().unwrap_or_default();
            json!({"name": name, "down": r[0].round(), "up": r[1].round(), "rx": t[0], "tx": t[1]})
        })
        .collect();
    json!({"available": true, "reason": "", "apps": apps})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_counted_once_and_loopback_ignored() {
        let mut d = vec![0u8; 24];
        d[0] = 7;
        d[4] = 100;
        d[8] = 8;
        assert_eq!(parse(10, &d), Some((7, 100, true)));
        assert_eq!(parse(11, &d), Some((7, 100, false)));
        assert_eq!(parse(12, &d), None);
        d[8] = 127;
        assert_eq!(parse(10, &d), None);
        d[8..24].fill(0);
        d[23] = 1;
        assert_eq!(parse(26, &d), None);
        assert_eq!(parse(10, &d[..4]), None);
    }
}
