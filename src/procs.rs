//! What psutil did for the Python version: processes, memory, CPU load, battery, services.
use std::collections::HashMap;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, GlobalMemoryStatusEx, RelationProcessorCore, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::*;

use crate::win::{self, Handle};

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum: u16,
    buffer: *const u16,
}

#[repr(C)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    reserved: [u64; 3],
    create_time: u64,
    user_time: u64,
    kernel_time: u64,
    image_name: UnicodeString,
    base_priority: i32,
    pid: usize,
    parent_pid: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged: usize,
    quota_paged: usize,
    quota_peak_non_paged: usize,
    quota_non_paged: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, buf: *mut u8, len: u32, ret: *mut u32) -> i32;
    fn NtQueryInformationProcess(h: *mut core::ffi::c_void, class: u32, buf: *mut u8, len: u32, ret: *mut u32) -> i32;
}

#[derive(Clone)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub rss: u64,
    pub private: u64,
    /// FILETIME units; identifies a PID that has been reused.
    pub created: u64,
    pub threads: u32,
}

/// Every process, without opening any of them (so protected ones are included too).
pub fn list() -> Vec<Proc> {
    let mut buf: Vec<u64> = vec![0; 128 * 1024];
    loop {
        let mut need = 0u32;
        let bytes = (buf.len() * 8) as u32;
        let status = unsafe { NtQuerySystemInformation(5, buf.as_mut_ptr() as *mut u8, bytes, &mut need) };
        if status == 0 {
            break;
        }
        if status as u32 != 0xC000_0004 || buf.len() > 8 * 1024 * 1024 {
            return Vec::new();
        }
        buf.resize((need as usize / 8).max(buf.len()) + 8 * 1024, 0);
    }
    let base = buf.as_ptr() as *const u8;
    let mut offset = 0usize;
    let mut out = Vec::with_capacity(512);
    loop {
        // SAFETY: the kernel filled the buffer with records chained by next_entry_offset.
        let p = unsafe { &*(base.add(offset) as *const SystemProcessInformation) };
        let pid = p.pid as u32;
        let name = if p.image_name.buffer.is_null() {
            "System Idle Process".to_string()
        } else {
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p.image_name.buffer, p.image_name.length as usize / 2) })
        };
        out.push(Proc {
            pid,
            ppid: p.parent_pid as u32,
            // the name the Python version (psutil) recorded, so old history and rules still match
            name: if name == "Memory Compression" { "MemCompression".into() } else { name },
            rss: p.working_set_size as u64,
            private: p.private_page_count as u64,
            created: p.create_time,
            threads: p.number_of_threads,
        });
        if p.next_entry_offset == 0 {
            break;
        }
        offset += p.next_entry_offset as usize;
    }
    out
}

pub fn names() -> HashMap<u32, String> {
    list().into_iter().map(|p| (p.pid, p.name)).collect()
}

/// The processes WebView2 runs to draw our window.
pub fn webview_children(all: &[Proc]) -> Vec<u32> {
    let mut found = descendants(all, std::process::id());
    found.retain(|pid| all.iter().any(|p| p.pid == *pid && p.name.eq_ignore_ascii_case("msedgewebview2.exe")));
    found
}

/// All descendants of `root`; a child must be younger than its parent (PIDs get reused).
pub fn descendants(all: &[Proc], root: u32) -> Vec<u32> {
    let Some(top) = all.iter().find(|p| p.pid == root) else { return Vec::new() };
    let mut found = vec![(root, top.created)];
    let mut i = 0;
    while i < found.len() {
        let (pid, born) = found[i];
        for p in all {
            if p.ppid == pid && p.pid != pid && p.created >= born && !found.iter().any(|f| f.0 == p.pid) {
                found.push((p.pid, p.created));
            }
        }
        i += 1;
    }
    found.into_iter().skip(1).map(|f| f.0).collect()
}

pub fn open(pid: u32, access: u32) -> Option<Handle> {
    let h = unsafe { OpenProcess(access, 0, pid) };
    (!h.is_null()).then_some(Handle(h))
}

/// FILETIME the process started, or None when it is gone / not ours to see.
pub fn created(pid: u32) -> Option<u64> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    times(h.0).map(|t| t.0)
}

/// (created, kernel, user)
fn times(h: *mut core::ffi::c_void) -> Option<(u64, u64, u64)> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u) = (zero, zero, zero, zero);
    let ok = unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) };
    let v = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    (ok != 0).then(|| (v(c), v(k), v(u)))
}

/// (working set, private bytes) of one process.
pub fn memory(pid: u32) -> Option<(u64, u64)> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut m: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let ok = unsafe { K32GetProcessMemoryInfo(h.0, &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, m.cb) };
    (ok != 0).then_some((m.WorkingSetSize as u64, m.PrivateUsage as u64))
}

pub fn exe(pid: u32) -> Option<String> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buf = vec![0u16; 32768];
    let mut n = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut n) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
}

pub fn cmdline(pid: u32) -> Option<String> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buf = vec![0u64; 9000];
    let mut need = 0u32;
    let status = unsafe { NtQueryInformationProcess(h.0, 60, buf.as_mut_ptr() as *mut u8, (buf.len() * 8) as u32, &mut need) };
    if status != 0 {
        return None;
    }
    // SAFETY: on success the buffer starts with a UNICODE_STRING that points into the same buffer.
    let s = unsafe { &*(buf.as_ptr() as *const UnicodeString) };
    if s.buffer.is_null() {
        return Some(String::new());
    }
    Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s.buffer, s.length as usize / 2) }))
}

pub fn kill(pid: u32) -> bool {
    open(pid, PROCESS_TERMINATE).is_some_and(|h| unsafe { TerminateProcess(h.0, 1) != 0 })
}

// ---------------------------------------------------------------- whole machine
pub struct Memory {
    pub total: u64,
    pub avail: u64,
    pub commit_total: u64,
    pub commit_avail: u64,
}

pub fn memory_status() -> Memory {
    let mut s: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    unsafe { GlobalMemoryStatusEx(&mut s) };
    Memory { total: s.ullTotalPhys, avail: s.ullAvailPhys, commit_total: s.ullTotalPageFile, commit_avail: s.ullAvailPageFile }
}

/// (idle, total) in 100 ns units.
fn system_times() -> (u64, u64) {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut i, mut k, mut u) = (zero, zero, zero);
    unsafe { GetSystemTimes(&mut i, &mut k, &mut u) };
    let v = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    (v(i), v(k) + v(u)) // kernel time includes idle
}

/// Whole-machine CPU load between two calls (0-100).
pub struct CpuLoad((u64, u64));

impl CpuLoad {
    pub fn start() -> CpuLoad {
        CpuLoad(system_times())
    }
    pub fn read(&mut self) -> f64 {
        let next = system_times();
        let (idle, total) = (next.0.saturating_sub(self.0 .0), next.1.saturating_sub(self.0 .1));
        self.0 = next;
        if total == 0 {
            0.0
        } else {
            (100.0 * (1.0 - idle as f64 / total as f64)).clamp(0.0, 100.0)
        }
    }
    pub fn over(seconds: f64) -> f64 {
        let mut c = CpuLoad::start();
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
        c.read()
    }
}

/// CPU use of our own processes between two calls, as a share of the whole machine.
pub struct SelfCpu {
    at: f64,
    busy: std::collections::HashMap<u32, u64>,
}

impl SelfCpu {
    pub fn new() -> SelfCpu {
        let mut meter = SelfCpu { at: win::now(), busy: Default::default() };
        meter.read(&[std::process::id()]);
        meter
    }
    /// A process seen for the first time counts from the next call.
    pub fn read(&mut self, pids: &[u32]) -> f64 {
        let busy: std::collections::HashMap<u32, u64> = pids
            .iter()
            .filter_map(|&pid| Some((pid, times(open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?.0).map(|t| t.1 + t.2)?)))
            .collect();
        let used: u64 = busy.iter().filter_map(|(pid, now)| Some(now.saturating_sub(*self.busy.get(pid)?))).sum();
        let (at, dt) = (win::now(), win::now() - self.at);
        self.at = at;
        self.busy = busy;
        if dt <= 0.0 {
            0.0
        } else {
            100.0 * (used as f64 / 1e7) / dt / logical_cpus() as f64
        }
    }
}

pub fn logical_cpus() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

pub fn physical_cpus() -> usize {
    let mut len = 0u32;
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, null_mut(), &mut len) };
    let mut buf = vec![0u64; len as usize / 8 + 1];
    if unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, buf.as_mut_ptr() as *mut _, &mut len) } == 0 {
        return logical_cpus();
    }
    let base = buf.as_ptr() as *const u8;
    let (mut off, mut n) = (0usize, 0usize);
    while off + 8 <= len as usize {
        // each record starts with { Relationship: u32, Size: u32 }
        let size = unsafe { *(base.add(off + 4) as *const u32) } as usize;
        if size == 0 {
            break;
        }
        off += size;
        n += 1;
    }
    n.max(1)
}

pub struct Battery {
    pub percent: f64,
    pub plugged: Option<bool>,
}

/// None on a PC without a battery.
pub fn battery() -> Option<Battery> {
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 || s.BatteryFlag & 128 != 0 || s.BatteryLifePercent == 255 {
        return None;
    }
    let plugged = match s.ACLineStatus {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    Some(Battery { percent: s.BatteryLifePercent as f64, plugged })
}

/// (service name, process id) of every Win32 service that is running.
pub fn services() -> Vec<(String, u32)> {
    let mut out = Vec::new();
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ENUMERATE_SERVICE);
        if scm.is_null() {
            return out;
        }
        let mut buf = vec![0u64; 32 * 1024];
        let mut resume = 0u32;
        loop {
            let (mut need, mut count) = (0u32, 0u32);
            let ok = EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_ACTIVE, buf.as_mut_ptr() as *mut u8, (buf.len() * 8) as u32, &mut need, &mut count, &mut resume, null());
            let more = ok == 0 && windows_sys::Win32::Foundation::GetLastError() == 234;
            if ok == 0 && !more {
                break;
            }
            let items = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize);
            for s in items {
                out.push((win::pw(s.lpServiceName), s.ServiceStatusProcess.dwProcessId));
            }
            if !more || count == 0 {
                break;
            }
        }
        CloseServiceHandle(scm);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sees_this_process() {
        let all = list();
        let me = all.iter().find(|p| p.pid == std::process::id()).expect("own process");
        assert!(me.name.to_lowercase().starts_with("rigwarden") && me.rss > 100_000 && me.private > 0 && me.threads > 0);
        assert!(all.iter().any(|p| p.pid == 4 && p.name == "System"));
        assert!(cmdline(me.pid).is_some_and(|c| !c.is_empty()) && exe(me.pid).is_some());
        assert!(physical_cpus() >= 1 && physical_cpus() <= logical_cpus() && memory_status().total > 0);
    }
}
