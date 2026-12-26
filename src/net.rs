//! Network module: what the machine and each app is talking to, the throughput graph and the per-app limits.
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::Networking::WinSock::{GetNameInfoW, WSAStartup, SOCKADDR, WSADATA};

use crate::store::{self, cfg, lock};
use crate::{bandwidth, devices, procs, win};

/// Read by the sampler; the page shows the last 5 minutes.
#[derive(Default)]
pub struct Net {
    rate: VecDeque<(f64, f64, f64)>,
    last_io: Option<(f64, u64, u64)>,
    last_scan: f64,
    pub scan_finished: f64,
    pub online: HashSet<String>,
    pub subnet: String,
    pub my_ip: String,
    pub gateway: String,
    /// manual "Scan now": identify every device again
    pub force_ident: bool,
}

pub static NET: LazyLock<Mutex<Net>> = LazyLock::new(Default::default);
pub static SCANNING: AtomicBool = AtomicBool::new(false);
static STATUS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);
/// One rule change at a time (PowerShell takes seconds; the sampler must not wait for it).
static RULES: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------- adapters
pub struct Adapter {
    pub name: String,
    pub up: bool,
    pub index: u32,
    pub mac: String,
    pub ipv4: Vec<(Ipv4Addr, u8)>,
    pub gateways: Vec<Ipv4Addr>,
}

unsafe fn ipv4_of(sa: *const SOCKADDR) -> Option<Ipv4Addr> {
    if sa.is_null() || (*sa).sa_family != 2 {
        return None;
    }
    let b = sa as *const u8;
    Some(Ipv4Addr::new(*b.add(4), *b.add(5), *b.add(6), *b.add(7)))
}

pub fn adapters() -> Vec<Adapter> {
    // gateways; no anycast / multicast / DNS lists
    let flags = 0x80 | 0x2 | 0x4 | 0x8;
    let mut len = 32 * 1024u32;
    let mut buf: Vec<u64>;
    loop {
        buf = vec![0; len as usize / 8 + 1];
        let r = unsafe { GetAdaptersAddresses(0, flags, null(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut len) };
        match r {
            0 => break,
            111 if len < 4 << 20 => continue, // buffer too small: len now says how big
            _ => return Vec::new(),
        }
    }
    let mut out = Vec::new();
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    // SAFETY: Windows filled the buffer with linked lists that stay inside it.
    unsafe {
        while !p.is_null() {
            let a = &*p;
            let mut ipv4 = Vec::new();
            let mut u = a.FirstUnicastAddress;
            while !u.is_null() {
                if let Some(ip) = ipv4_of((*u).Address.lpSockaddr) {
                    ipv4.push((ip, (*u).OnLinkPrefixLength));
                }
                u = (*u).Next;
            }
            let mut gateways = Vec::new();
            let mut g = a.FirstGatewayAddress;
            while !g.is_null() {
                gateways.extend(ipv4_of((*g).Address.lpSockaddr));
                g = (*g).Next;
            }
            let mac = a.PhysicalAddress[..(a.PhysicalAddressLength as usize).min(8)].iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join("-");
            out.push(Adapter { name: win::pw(a.FriendlyName), up: a.OperStatus == 1, index: a.Anonymous1.Anonymous.IfIndex, mac, ipv4, gateways });
            p = a.Next;
        }
    }
    out
}

/// Bytes (received, sent) by the whole machine since boot.
pub fn io_counters() -> (u64, u64) {
    let (mut rx, mut tx) = (0u64, 0u64);
    for a in adapters() {
        let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
        row.InterfaceIndex = a.index;
        if unsafe { GetIfEntry2(&mut row) } == 0 {
            rx += row.InOctets;
            tx += row.OutOctets;
        }
    }
    (rx, tx)
}

pub fn tick(now: f64) {
    let (rx, tx) = io_counters();
    let scan_due = {
        let mut n = lock(&NET);
        if let Some((t0, r0, s0)) = n.last_io {
            let dt = (now - t0).max(0.1);
            n.rate.push_back((now, rx.saturating_sub(r0) as f64 / dt, tx.saturating_sub(s0) as f64 / dt));
            if n.rate.len() > 150 {
                n.rate.pop_front();
            }
        }
        n.last_io = Some((now, rx, tx));
        let due = !SCANNING.load(Relaxed) && now - n.last_scan > 120.0;
        if due {
            n.last_scan = now;
        }
        due
    };
    bandwidth::tick(now);
    if scan_due {
        std::thread::spawn(devices::scan);
    }
}

/// The module was switched off.
pub fn reset() {
    bandwidth::stop();
    let mut n = lock(&NET);
    n.last_io = None;
    n.rate.clear();
    n.last_scan = 0.0;
}

pub fn scan_now() {
    if SCANNING.load(Relaxed) {
        return;
    }
    {
        let mut n = lock(&NET);
        n.last_scan = win::now();
        n.force_ident = true;
    }
    std::thread::spawn(devices::scan);
}

// ---------------------------------------------------------------- connections
fn scope(ip: IpAddr) -> &'static str {
    let lan = match ip {
        IpAddr::V4(a) => {
            if a.is_loopback() {
                return "local";
            }
            a.is_private() || a.is_link_local() || a.is_unspecified() || a.is_broadcast() || a.is_documentation()
        }
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return scope(IpAddr::V4(v4));
            }
            if a.is_loopback() {
                return "local";
            }
            a.is_unique_local() || a.is_unicast_link_local() || a.is_unspecified()
        }
    };
    if lan {
        "lan"
    } else {
        "net"
    }
}

struct Conn {
    tcp: bool,
    local: (IpAddr, u16),
    remote: Option<(IpAddr, u16)>,
    state: &'static str,
    pid: u32,
}

const TCP_STATES: [&str; 13] =
    ["", "CLOSE", "LISTEN", "SYN_SENT", "SYN_RECV", "ESTABLISHED", "FIN_WAIT1", "FIN_WAIT2", "CLOSE_WAIT", "CLOSING", "LAST_ACK", "TIME_WAIT", "DELETE_TCB"];

/// One of the four owner-pid tables as raw rows.
fn table<T: Copy>(get: impl Fn(*mut core::ffi::c_void, *mut u32) -> u32) -> Vec<T> {
    let mut size = 64 * 1024u32;
    for _ in 0..5 {
        let mut buf = vec![0u32; size as usize / 4 + 1];
        match get(buf.as_mut_ptr() as *mut _, &mut size) {
            0 => {
                let n = buf[0] as usize;
                let max = (buf.len() - 1) * 4 / std::mem::size_of::<T>();
                // SAFETY: the rows follow the 4-byte count; n is clamped to the buffer.
                return unsafe { std::slice::from_raw_parts(buf.as_ptr().add(1) as *const T, n.min(max)) }.to_vec();
            }
            122 => size += 32 * 1024,
            _ => break,
        }
    }
    Vec::new()
}

fn port(dw: u32) -> u16 {
    u16::from_be(dw as u16)
}

fn connections_raw() -> Vec<Conn> {
    let v4 = |dw: u32| IpAddr::V4(Ipv4Addr::from(dw.to_le_bytes()));
    let v6 = |b: [u8; 16]| IpAddr::V6(Ipv6Addr::from(b));
    let state = |s: u32| TCP_STATES.get(s as usize).copied().unwrap_or("NONE");
    let remote = |ip: IpAddr, p: u16| (p != 0).then_some((ip, p));
    let mut out = Vec::new();
    for r in table::<MIB_TCPROW_OWNER_PID>(|b, n| unsafe { GetExtendedTcpTable(b, n, 0, 2, TCP_TABLE_OWNER_PID_ALL, 0) }) {
        out.push(Conn { tcp: true, local: (v4(r.dwLocalAddr), port(r.dwLocalPort)), remote: remote(v4(r.dwRemoteAddr), port(r.dwRemotePort)), state: state(r.dwState), pid: r.dwOwningPid });
    }
    for r in table::<MIB_TCP6ROW_OWNER_PID>(|b, n| unsafe { GetExtendedTcpTable(b, n, 0, 23, TCP_TABLE_OWNER_PID_ALL, 0) }) {
        out.push(Conn { tcp: true, local: (v6(r.ucLocalAddr), port(r.dwLocalPort)), remote: remote(v6(r.ucRemoteAddr), port(r.dwRemotePort)), state: state(r.dwState), pid: r.dwOwningPid });
    }
    for r in table::<MIB_UDPROW_OWNER_PID>(|b, n| unsafe { GetExtendedUdpTable(b, n, 0, 2, UDP_TABLE_OWNER_PID, 0) }) {
        out.push(Conn { tcp: false, local: (v4(r.dwLocalAddr), port(r.dwLocalPort)), remote: None, state: "", pid: r.dwOwningPid });
    }
    for r in table::<MIB_UDP6ROW_OWNER_PID>(|b, n| unsafe { GetExtendedUdpTable(b, n, 0, 23, UDP_TABLE_OWNER_PID, 0) }) {
        out.push(Conn { tcp: false, local: (v6(r.ucLocalAddr), port(r.dwLocalPort)), remote: None, state: "", pid: r.dwOwningPid });
    }
    out
}

// ---------------------------------------------------------------- reverse DNS
pub fn reverse_dns(ip: IpAddr) -> String {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let mut data: WSADATA = unsafe { std::mem::zeroed() };
        unsafe { WSAStartup(0x0202, &mut data) };
    });
    let mut sa = [0u32; 7];
    let bytes = unsafe { std::slice::from_raw_parts_mut(sa.as_mut_ptr() as *mut u8, 28) };
    let len = match ip {
        IpAddr::V4(a) => {
            bytes[0] = 2;
            bytes[4..8].copy_from_slice(&a.octets());
            16
        }
        IpAddr::V6(a) => {
            bytes[0] = 23;
            bytes[8..24].copy_from_slice(&a.octets());
            28
        }
    };
    let mut host = [0u16; 1025];
    let r = unsafe { GetNameInfoW(sa.as_ptr() as *const SOCKADDR, len, host.as_mut_ptr(), host.len() as u32, null_mut(), 0, 4) };
    if r == 0 {
        win::from_wide(&host)
    } else {
        String::new()
    }
}

struct Resolver {
    names: Arc<Mutex<HashMap<IpAddr, Option<String>>>>,
    queue: mpsc::Sender<IpAddr>,
}

/// Look names up in the background so the page never waits for DNS.
static RESOLVER: LazyLock<Resolver> = LazyLock::new(|| {
    let names: Arc<Mutex<HashMap<IpAddr, Option<String>>>> = Default::default();
    let (tx, rx) = mpsc::channel::<IpAddr>();
    let rx = Arc::new(Mutex::new(rx));
    for _ in 0..4 {
        let (rx, names) = (rx.clone(), names.clone());
        std::thread::spawn(move || loop {
            let next = lock(&rx).recv();
            let Ok(ip) = next else { break };
            let name = reverse_dns(ip);
            lock(&names).insert(ip, Some(name));
        });
    }
    Resolver { names, queue: tx }
});

fn cached_name(ip: IpAddr) -> String {
    let mut names = lock(&RESOLVER.names);
    match names.get(&ip) {
        Some(n) => n.clone().unwrap_or_default(),
        None => {
            names.insert(ip, None); // pending
            let _ = RESOLVER.queue.send(ip);
            String::new()
        }
    }
}

fn connections() -> Vec<Value> {
    let names = procs::names();
    connections_raw()
        .into_iter()
        .map(|c| {
            let proc_name = match c.pid {
                0 => "System".to_string(),
                p => names.get(&p).cloned().unwrap_or_else(|| format!("pid {p}")),
            };
            let (r, rp) = c.remote.map(|(ip, p)| (ip.to_string(), p)).unwrap_or_default();
            let scope = c.remote.map(|(ip, _)| scope(ip)).unwrap_or("");
            let host = match c.remote {
                Some((ip, _)) if c.state == "ESTABLISHED" && scope == "net" => cached_name(ip),
                _ => String::new(),
            };
            json!({"proto": if c.tcp { "TCP" } else { "UDP" }, "l": c.local.0.to_string(), "lp": c.local.1, "r": r, "rp": rp, "st": c.state,
                   "pid": c.pid, "proc": proc_name, "scope": scope, "host": host})
        })
        .collect()
}

pub fn payload() -> Result<Value, String> {
    let (rx, tx) = io_counters();
    let conns = connections();
    let devices = devices::list()?;
    let status = lock(&STATUS).clone();
    let rules: Vec<Value> = cfg()["netrules"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let mut r = r.clone();
            let s = status.get(r["id"].as_str().unwrap_or("")).cloned().unwrap_or_default();
            if let Some(o) = r.as_object_mut() {
                o.insert("status".into(), json!(s));
            }
            r
        })
        .collect();
    let n = lock(&NET);
    let rate: Vec<Value> = n.rate.iter().map(|(t, d, u)| json!([t.round(), d, u])).collect();
    Ok(json!({"conns": conns, "rate": rate, "total_down": rx, "total_up": tx, "devices": devices, "scanning": SCANNING.load(Relaxed),
              "scan_finished": n.scan_finished, "subnet": n.subnet, "my_ip": n.my_ip, "admin": win::is_admin(), "bw": bandwidth::payload(),
              "netrules": rules}))
}

// ---------------------------------------------------------------- limits: upload throttle (QoS policy) and internet block (firewall)
fn ps(script: &str) -> Result<String, String> {
    let c = win::command("powershell", &["-NoProfile", "-NonInteractive", "-Command", script]);
    let r = win::run(c, Duration::from_secs(40)).ok_or("PowerShell did not answer")?;
    if r.ok {
        return Ok(r.stdout);
    }
    let text = if r.stderr.trim().is_empty() { r.stdout } else { r.stderr };
    Err(text.trim().lines().next().unwrap_or("PowerShell failed").to_string())
}

fn quote(s: &str) -> String {
    // PowerShell also treats the curly single quotes as quotes
    let mut out = String::from("'");
    for c in s.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

fn safe_exe(name: &str) -> bool {
    static R: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._\- ()]{1,80}$").unwrap());
    R.is_match(name)
}

fn exe_paths(name: &str) -> Vec<String> {
    let name = name.to_lowercase();
    let set: BTreeSet<String> = procs::list().into_iter().filter(|p| p.name.to_lowercase() == name).filter_map(|p| procs::exe(p.pid)).collect();
    set.into_iter().collect()
}

fn remove_rule(id: &str) -> Result<(), String> {
    let n = quote(&format!("RigWarden-{id}"));
    let old = quote(&format!("{}-{id}", store::OLD_NAME));
    let firewall = [&format!("RigWarden-{id}"), &format!("{}-{id}", store::OLD_NAME)].map(|name| format!("{},{}", quote(name), quote(&format!("{name}-*")))).join(",");
    ps(&format!(
        "foreach ($n in {n},{old}) {{ Get-NetQosPolicy -PolicyStore ActiveStore -Name $n -ErrorAction SilentlyContinue | Remove-NetQosPolicy -PolicyStore ActiveStore -Confirm:$false }}; \
         Get-NetFirewallRule -Name {firewall} -ErrorAction SilentlyContinue | Remove-NetFirewallRule"
    ))
    .map(|_| ())
}

/// (Re)create the Windows policy for one rule; a block rule remembers the program path.
fn apply_rule(rule: &mut Value) -> Result<(), String> {
    if !win::is_admin() {
        return Err("Administrator rights are required - use 'Restart as administrator'".into());
    }
    let (id, name) = (store::text(&rule["id"]), store::text(&rule["name"]));
    if !safe_exe(&name) {
        return Err("Unsupported app name".into());
    }
    remove_rule(&id)?;
    if rule["mode"] == "throttle" {
        let bps = rule["kbps"].as_u64().unwrap_or(1000) * 1000;
        ps(&format!(
            "New-NetQosPolicy -Name {} -AppPathNameMatchCondition {} -ThrottleRateActionBitsPerSecond {bps} -PolicyStore ActiveStore | Out-Null",
            quote(&format!("RigWarden-{id}")),
            quote(&name)
        ))?;
        return Ok(());
    }
    let mut paths = exe_paths(&name);
    let saved = store::text(&rule["path"]);
    if paths.is_empty() && !saved.is_empty() {
        paths.push(saved);
    }
    let Some(first) = paths.first().cloned() else { return Err("Start the app once so RigWarden can find its program file".into()) };
    rule["path"] = json!(first);
    for (i, p) in paths.iter().enumerate() {
        let suffix = if i == 0 { String::new() } else { format!("-{i}") };
        ps(&format!(
            "New-NetFirewallRule -Name {} -DisplayName {} -Program {} -Direction Outbound -Action Block | Out-Null",
            quote(&format!("RigWarden-{id}{suffix}")),
            quote(&format!("RigWarden block {name}")),
            quote(p)
        ))?;
    }
    Ok(())
}

fn clean_rule(r: &Value) -> Result<Value, String> {
    let name = store::text(&r["name"]).trim().to_lowercase();
    let mode = r["mode"].as_str().unwrap_or("");
    if name.is_empty() || !["throttle", "block"].contains(&mode) || !safe_exe(&name) {
        return Err("Choose an app and a mode".into());
    }
    let id = store::text(&r["id"]);
    // the id ends up inside PowerShell: letters and digits only
    let id = if id.is_empty() || id.len() > 32 || !id.chars().all(|c| c.is_ascii_alphanumeric()) { win::hex_id() } else { id };
    Ok(json!({"id": id, "name": name, "mode": mode, "enabled": store::truthy(&r["enabled"], true),
              "kbps": store::int(&r["kbps"], 1000)?.clamp(8, 10_000_000), "path": store::text(&r["path"])}))
}

fn rule_list() -> Vec<Value> {
    cfg()["netrules"].as_array().cloned().unwrap_or_default()
}

fn save_rules(rules: &[Value]) -> Result<(), String> {
    let mut c = cfg();
    c["netrules"] = json!(rules);
    store::save_cfg(&c).map_err(|e| e.to_string())
}

/// add / toggle / delete from the page. Ok(None) = no such rule.
pub fn change_rule(body: &Value) -> Result<Option<Vec<Value>>, String> {
    let _one = lock(&RULES);
    let mut rules = rule_list();
    let action = body["action"].as_str().unwrap_or("");
    if action == "add" {
        let mut rule = clean_rule(&body["rule"])?;
        let mut i = 0;
        while i < rules.len() {
            if rules[i]["name"] == rule["name"] && rules[i]["mode"] == rule["mode"] {
                if win::is_admin() {
                    remove_rule(&store::text(&rules[i]["id"]))?;
                }
                rules.remove(i);
            } else {
                i += 1;
            }
        }
        let applied = apply_rule(&mut rule);
        if let Err(e) = applied {
            save_rules(&rules)?;
            return Err(e);
        }
        lock(&STATUS).insert(store::text(&rule["id"]), String::new());
        rules.push(rule);
    } else {
        let Some(i) = rules.iter().position(|r| r["id"] == body["id"]) else { return Ok(None) };
        let id = store::text(&rules[i]["id"]);
        match action {
            "toggle" => {
                let on = store::truthy(&body["enabled"], false);
                if on {
                    apply_rule(&mut rules[i])?;
                } else if win::is_admin() {
                    remove_rule(&id)?;
                } else {
                    return Err("Administrator rights are required to change this limit".into());
                }
                rules[i]["enabled"] = json!(on);
            }
            "delete" => {
                if win::is_admin() {
                    remove_rule(&id)?;
                }
                rules.remove(i);
            }
            _ => {}
        }
    }
    save_rules(&rules)?;
    Ok(Some(rules))
}

/// QoS policies live in the ActiveStore and vanish at reboot; put enabled ones back when RigWarden starts.
pub fn reapply_rules() {
    let _one = lock(&RULES);
    for mut r in rule_list() {
        if store::truthy(&r["enabled"], true) && r["mode"] == "throttle" {
            let result = apply_rule(&mut r).err().unwrap_or_default();
            lock(&STATUS).insert(store::text(&r["id"]), result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_validated() {
        let r = clean_rule(&json!({"name": "Chrome.exe", "mode": "throttle", "kbps": 1, "id": "a';calc;'"})).unwrap();
        assert_eq!((r["name"].as_str(), r["kbps"].as_i64()), (Some("chrome.exe"), Some(8)));
        assert!(r["id"].as_str().unwrap().chars().all(|c| c.is_ascii_alphanumeric()));
        for name in ["", "a'b.exe", "a;b.exe", "..\\x.exe"] {
            assert!(clean_rule(&json!({"name": name, "mode": "block"})).is_err(), "{name}");
        }
        assert!(clean_rule(&json!({"name": "a.exe", "mode": "melt"})).is_err());
        assert_eq!(quote("it's"), "'it''s'");
    }

    #[test]
    fn address_scopes() {
        let s = |a: &str| scope(a.parse().unwrap());
        assert_eq!((s("127.0.0.1"), s("::1"), s("192.168.1.9"), s("fe80::1"), s("8.8.8.8"), s("::ffff:10.0.0.1")), ("local", "local", "lan", "lan", "net", "lan"));
        assert_eq!(port(0x5000), 80);
    }

    #[test]
    fn sees_a_listening_socket() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        assert!(connections_raw().iter().any(|c| c.tcp && c.local.1 == p && c.state == "LISTEN" && c.pid == std::process::id()));
        assert!(!adapters().is_empty());
    }
}
