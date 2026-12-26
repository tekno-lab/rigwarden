//! "Devices on your network": ping sweep of the own /24, the neighbour (ARP) table, and best-effort identification
//! with vendor database, DNS / mDNS / NetBIOS / UPnP lookups and a light port fingerprint.
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{json, Value};
use windows_sys::Win32::NetworkManagement::IpHelper::*;

use crate::net::{self, NET, SCANNING};
use crate::store::{self, lock};
use crate::win;

static OUI: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let mut text = String::new();
    let _ = flate2::read::GzDecoder::new(&include_bytes!("../assets/oui.json.gz")[..]).read_to_string(&mut text);
    serde_json::from_str(&text).unwrap_or_default()
});

fn vendor(mac: &str) -> String {
    let prefix: String = mac.chars().filter(|&c| c != '-').take(6).collect();
    OUI.get(&prefix.to_lowercase()).cloned().unwrap_or_default()
}

/// Phones and laptops often use a randomised ("locally administered") address.
fn random_mac(mac: &str) -> bool {
    mac.get(..2).and_then(|b| u8::from_str_radix(b, 16).ok()).is_some_and(|b| b & 2 != 0)
}

/// Run `f` over `items` on up to `threads` threads, keeping the order.
fn parallel<T: Sync, R: Send>(items: &[T], threads: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::with_capacity(items.len()));
    std::thread::scope(|s| {
        for _ in 0..threads.min(items.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Relaxed);
                let Some(item) = items.get(i) else { break };
                let r = f(item);
                lock(&results).push((i, r));
            });
        }
    });
    let mut results = results.into_inner().unwrap_or_else(|e| e.into_inner());
    results.sort_by_key(|r| r.0);
    results.into_iter().map(|r| r.1).collect()
}

fn ping(ip: Ipv4Addr) {
    unsafe {
        let h = IcmpCreateFile();
        if h as isize == -1 {
            return;
        }
        let data = [0u8; 32];
        let mut reply = [0u64; 32];
        IcmpSendEcho(h, u32::from_le_bytes(ip.octets()), data.as_ptr() as *const _, data.len() as u16, std::ptr::null(), reply.as_mut_ptr() as *mut _, 256, 300);
        IcmpCloseHandle(h);
    }
}

/// (mac, ip) of neighbours Windows learned on that adapter (not the static entries).
fn neighbours(index: u32) -> Vec<(String, Ipv4Addr)> {
    let mut out = Vec::new();
    unsafe {
        let mut table: *mut MIB_IPNET_TABLE2 = std::ptr::null_mut();
        if GetIpNetTable2(2, &mut table) != 0 || table.is_null() {
            return out;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        for r in rows {
            // probe, delay, stale, reachable
            if r.InterfaceIndex != index || !(2..=5).contains(&r.State) || r.PhysicalAddressLength != 6 {
                continue;
            }
            let ip = Ipv4Addr::from(r.Address.Ipv4.sin_addr.S_un.S_addr.to_le_bytes());
            let mac = r.PhysicalAddress[..6].iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join("-");
            out.push((mac, ip));
        }
        FreeMibTable(table as *const _);
    }
    out
}

/// The first real (else any) adapter with a usable IPv4 address: (address, /24-or-smaller subnet, adapter).
fn local_net() -> Option<(Ipv4Addr, u8, net::Adapter)> {
    let virt = Regex::new(r"(?i)vethernet|vmware|virtualbox|loopback|bluetooth|wsl|hyper-v|docker").ok()?;
    for allow_virtual in [false, true] {
        for a in net::adapters() {
            if !a.up || (virt.is_match(&a.name) && !allow_virtual) {
                continue;
            }
            let usable = a.ipv4.iter().find(|(ip, len)| !ip.is_loopback() && !ip.is_link_local() && *len > 0 && *len <= 32).copied();
            if let Some((ip, len)) = usable {
                return Some((ip, len.max(24), a));
            }
        }
    }
    None
}

fn mask(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    }
}

// ---------------------------------------------------------------- name lookups
/// A DNS name at `o` (with compression): (name, offset after it).
fn read_name(b: &[u8], mut o: usize) -> Option<(String, usize)> {
    let mut parts = Vec::new();
    let mut end = None;
    for _ in 0..64 {
        let n = *b.get(o)? as usize;
        if n == 0 {
            return Some((parts.join("."), end.unwrap_or(o + 1)));
        }
        if n & 0xC0 == 0xC0 {
            end.get_or_insert(o + 2);
            o = ((n & 0x3F) << 8) | *b.get(o + 1)? as usize;
            continue;
        }
        parts.push(String::from_utf8_lossy(b.get(o + 1..o + 1 + n)?).into_owned());
        o += 1 + n;
    }
    None // a loop of pointers
}

fn be16(b: &[u8], o: usize) -> Option<usize> {
    Some(u16::from_be_bytes([*b.get(o)?, *b.get(o + 1)?]) as usize)
}

fn ptr_answer(resp: &[u8]) -> Option<String> {
    let (questions, answers) = (be16(resp, 4)?, be16(resp, 6)?);
    let mut o = 12;
    for _ in 0..questions {
        o = read_name(resp, o)?.1 + 4;
    }
    for _ in 0..answers {
        o = read_name(resp, o)?.1;
        let (kind, len) = (be16(resp, o)?, be16(resp, o + 8)?);
        o += 10;
        if kind == 12 {
            return Some(read_name(resp, o)?.0);
        }
        o += len;
    }
    None
}

fn udp_ask(to: (Ipv4Addr, u16), packet: &[u8]) -> Option<Vec<u8>> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    s.send_to(packet, to).ok()?;
    let mut buf = [0u8; 2048];
    let (n, _) = s.recv_from(&mut buf).ok()?;
    Some(buf[..n].to_vec())
}

fn header(id: u16, flags: u16) -> Vec<u8> {
    [id, flags, 1, 0, 0, 0].iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// Reverse (PTR) lookup of `ip` sent straight to a DNS server, or to the device itself for mDNS.
fn ptr_query(ip: Ipv4Addr, server: Ipv4Addr, port: u16, mdns: bool) -> Option<String> {
    let o = ip.octets();
    let mut p = header(if mdns { 0 } else { u16::from_le_bytes(win::random()) | 1 }, if mdns { 0 } else { 0x0100 });
    for part in format!("{}.{}.{}.{}.in-addr.arpa", o[3], o[2], o[1], o[0]).split('.') {
        p.push(part.len() as u8);
        p.extend(part.bytes());
    }
    p.push(0);
    p.extend(12u16.to_be_bytes());
    p.extend(if mdns { 0x8001u16 } else { 1 }.to_be_bytes()); // 0x8001 = IN + "answer me directly"
    ptr_answer(&udp_ask((server, port), &p)?)
}

fn nbstat_name(resp: &[u8]) -> Option<String> {
    let o = read_name(resp, 12)?.1 + 10;
    let count = *resp.get(o)? as usize;
    (0..count).find_map(|i| {
        let e = resp.get(o + 1 + i * 18..o + 1 + (i + 1) * 18)?;
        (e[15] == 0 && e[16] & 0x80 == 0).then(|| String::from_utf8_lossy(&e[..15]).trim().to_string()) // unique workstation name
    })
}

/// NetBIOS name query (UDP 137): answered by Windows PCs, NAS boxes, printers, some Samba devices.
fn nbstat(ip: Ipv4Addr) -> Option<String> {
    let mut p = header(u16::from_le_bytes(win::random()) | 1, 0);
    p.push(32);
    for c in std::iter::once(b'*').chain([0u8; 15]) {
        p.extend([0x41 + (c >> 4), 0x41 + (c & 15)]);
    }
    p.push(0);
    p.extend([0, 0x21, 0, 1]);
    nbstat_name(&udp_ask((ip, 137), &p)?)
}

/// UPnP discovery: TVs, consoles, speakers, routers and printers answer with a description URL.
fn ssdp(my_ip: Ipv4Addr) -> HashMap<Ipv4Addr, String> {
    let mut found = HashMap::new();
    let Ok(s) = UdpSocket::bind((my_ip, 0)) else { return found };
    let _ = s.set_multicast_ttl_v4(2);
    let _ = s.set_read_timeout(Some(Duration::from_millis(400)));
    let msg = b"M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: ssdp:all\r\n\r\n";
    for _ in 0..2 {
        let _ = s.send_to(msg, "239.255.255.250:1900");
    }
    let end = Instant::now() + Duration::from_millis(2500);
    let mut buf = [0u8; 4096];
    while Instant::now() < end {
        let Ok((n, from)) = s.recv_from(&mut buf) else { continue };
        let IpAddr::V4(ip) = from.ip() else { continue };
        let text = String::from_utf8_lossy(&buf[..n]);
        let location = text.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case("location")).map(|(_, v)| v.trim().to_string());
        let slot: &mut String = found.entry(ip).or_default();
        if slot.is_empty() {
            *slot = location.unwrap_or_default();
        }
    }
    found
}

/// A plain-HTTP GET from a device on the network: status 200 only, at most `max` bytes.
fn http_get(url: &str, timeout: Duration, max: usize) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    if host.is_empty() || host.contains('@') || path.contains(['\r', '\n', ' ']) {
        return None;
    }
    let authority = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let addr: SocketAddr = authority.to_socket_addrs().ok()?.next()?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    write!(s, "GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: RigWarden\r\nConnection: close\r\n\r\n").ok()?;
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = Instant::now() + timeout;
    while data.len() < max + 4096 && Instant::now() < end {
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&chunk[..n]),
        }
    }
    let text = String::from_utf8_lossy(&data);
    let (head, body) = text.split_once("\r\n\r\n")?;
    head.lines().next()?.contains(" 200").then(|| body.chars().take(max).collect())
}

fn tag(xml: &str, name: &str) -> String {
    let re = Regex::new(&format!("<{name}>([^<]{{1,80}})</{name}>")).ok();
    re.and_then(|r| r.captures(xml).map(|c| c[1].trim().to_string())).unwrap_or_default()
}

struct Upnp {
    name: String,
    maker: String,
    model: String,
}

/// Only fetched from the device itself, never from another address it names.
fn upnp_info(ip: Ipv4Addr, location: &str) -> Option<Upnp> {
    let host = location.strip_prefix("http://")?.split('/').next()?.split(':').next()?;
    if host != ip.to_string() {
        return None;
    }
    let xml = http_get(location, Duration::from_secs(2), 65536)?;
    Some(Upnp { name: tag(&xml, "friendlyName"), maker: tag(&xml, "manufacturer"), model: tag(&xml, "modelName") })
}

fn http_title(ip: Ipv4Addr) -> String {
    let Some(html) = http_get(&format!("http://{ip}/"), Duration::from_millis(1500), 16384) else { return String::new() };
    let title = Regex::new(r"(?i)<title[^>]*>([^<]{1,60})</title>").ok().and_then(|r| r.captures(&html).map(|c| c[1].trim().to_string())).unwrap_or_default();
    let dull = Regex::new(r"(?i)^(index|home|login|welcome|untitled)?( page)?$").map(|r| r.is_match(&title)).unwrap_or(false);
    if dull {
        String::new()
    } else {
        title
    }
}

const PROBE_PORTS: [u16; 13] = [22, 80, 443, 445, 3389, 5000, 8008, 8009, 8080, 9100, 515, 554, 62078];
const VENDOR_KINDS: [(&str, &str); 37] = [("apple", "Apple device"), ("samsung", "Samsung device"), ("espressif", "Smart-home / IoT device"),
    ("raspberry", "Raspberry Pi"), ("amazon", "Amazon device (Echo / Fire)"), ("google", "Google / Nest device"),
    ("sonos", "Sonos speaker"), ("roku", "Roku streamer"), ("nintendo", "Nintendo console"), ("sony", "Sony device"),
    ("microsoft", "Microsoft device"), ("xiaomi", "Xiaomi device"), ("huawei", "Huawei device"), ("tp-link", "Network equipment"),
    ("netgear", "Network equipment"), ("ubiquiti", "Network equipment"), ("zyxel", "Network equipment"), ("d-link", "Network equipment"),
    ("tuya", "Smart-home / IoT device"), ("meross", "Smart plug / IoT device"), ("ring", "Ring camera / doorbell"),
    ("high-flying", "IoT Wi-Fi module"), ("icomm", "IoT Wi-Fi module"), ("shelly", "Smart-home / IoT device"),
    ("wyze", "Wyze camera / IoT"), ("eufy", "Eufy / Anker device"), ("philips", "Philips device (Hue / TV)"), ("hikvision", "IP camera"), ("dahua", "IP camera"), ("lg", "LG device (TV / phone)"),
    ("intel", "Computer"), ("realtek", "Computer / network adapter"), ("hewlett", "HP device / printer"), ("canon", "Printer"),
    ("epson", "Printer"), ("brother", "Printer"), ("vmware", "Virtual machine")];

/// `word` appears in `text` as a whole word.
fn has_word(text: &str, word: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(i, _)| !text[..i].chars().next_back().is_some_and(is_word) && !text[i + word.len()..].chars().next().is_some_and(is_word))
}

struct Clues<'a> {
    ports: &'a [u16],
    vendor: &'a str,
    host: &'a str,
    model: &'a str,
    gateway: bool,
    me: bool,
    random: bool,
}

fn guess_kind(c: &Clues) -> &'static str {
    let (v, h) = (c.vendor.to_lowercase(), c.host.to_lowercase());
    let open = |p: &[u16]| p.iter().any(|p| c.ports.contains(p));
    if c.me {
        return "This PC";
    }
    if c.gateway {
        return "Router / gateway";
    }
    if open(&[62078]) || h.contains("iphone") || h.contains("ipad") {
        return "iPhone / iPad";
    }
    if open(&[8008, 8009]) || h.contains("chromecast") || c.model.to_lowercase().contains("chromecast") {
        return "Chromecast / Google TV";
    }
    if open(&[9100, 515]) {
        return "Printer";
    }
    if open(&[554]) {
        return "IP camera / recorder";
    }
    if let Some((_, label)) = VENDOR_KINDS.iter().find(|(key, _)| has_word(&v, key)) {
        return label;
    }
    if open(&[3389, 445]) {
        return "Windows PC / file server";
    }
    if open(&[5000]) {
        return "NAS / media server";
    }
    if open(&[22]) {
        return "Linux / SSH device";
    }
    if c.random {
        return "Phone / laptop (private MAC)";
    }
    if open(&[80, 443, 8080]) {
        return "Device with a web page";
    }
    ""
}

fn clean_host(n: &str) -> String {
    let n = n.trim().trim_end_matches('.');
    let numeric = Regex::new(r"^[\d.]+(\.in-addr\.arpa)?$").map(|r| r.is_match(n)).unwrap_or(false);
    if n.chars().count() < 3 || numeric {
        return String::new();
    }
    let short = Regex::new(r"(?i)\.(local|lan|home|localdomain|fritz\.box|router|internal|gateway)$").map(|r| r.replace(n, "").into_owned()).unwrap_or_else(|_| n.into());
    short.chars().take(48).collect()
}

#[derive(Default, Clone)]
struct Info {
    host: String,
    vendor: String,
    kind: String,
}

/// Best-effort name / vendor / kind of one device. Every lookup is optional and bounded by a short timeout.
fn identify(mac: &str, ip: Ipv4Addr, my_ip: Ipv4Addr, gateway: Option<Ipv4Addr>, found: &HashMap<Ipv4Addr, String>) -> Info {
    let me = ip == my_ip;
    let mut vendor = vendor(mac);
    let mut host = if me {
        win::env("COMPUTERNAME")
    } else {
        let lookups: [Box<dyn Fn() -> Option<String>>; 4] = [
            Box::new(move || nbstat(ip)),                                     // Windows / Samba / NAS
            Box::new(move || ptr_query(ip, ip, 5353, true)),                  // Apple, many Android, Linux (Bonjour / Avahi)
            Box::new(move || ptr_query(ip, gateway?, 53, false)),             // router DNS often knows DHCP host names
            Box::new(move || Some(net::reverse_dns(IpAddr::V4(ip)))),         // system resolver
        ];
        lookups.iter().map(|f| clean_host(&f().unwrap_or_default())).find(|h| !h.is_empty()).unwrap_or_default()
    };
    let ports: Vec<u16> = if me {
        Vec::new()
    } else {
        PROBE_PORTS.iter().copied().filter(|&p| TcpStream::connect_timeout(&SocketAddr::from((ip, p)), Duration::from_millis(300)).is_ok()).collect()
    };
    let upnp = found.get(&ip).filter(|l| !l.is_empty()).and_then(|l| upnp_info(ip, l));
    let model = upnp.as_ref().map(|u| [u.maker.as_str(), &u.model].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    if let Some(u) = &upnp {
        if host.is_empty() {
            host = clean_host(&u.name);
        }
        if vendor.is_empty() {
            vendor = u.maker.chars().take(40).collect();
        }
    }
    let title = if !me && ports.contains(&80) { http_title(ip) } else { String::new() };
    let mut kind = guess_kind(&Clues { ports: &ports, vendor: &vendor, host: &host, model: &model, gateway: Some(ip) == gateway, me, random: random_mac(mac) }).to_string();
    let vague = kind.is_empty() || kind == "Device with a web page";
    if vague && !model.is_empty() {
        kind = model.chars().take(48).collect();
    } else if vague && title.chars().count() > 3 {
        kind = format!("Web page: {title}").chars().take(48).collect();
    }
    Info { host, vendor, kind }
}

// ---------------------------------------------------------------- the scan
/// mac -> when it was last identified in depth
static IDENTIFIED: LazyLock<Mutex<HashMap<String, i64>>> = LazyLock::new(Default::default);

pub fn scan() {
    if SCANNING.swap(true, Relaxed) {
        return;
    }
    if std::panic::catch_unwind(sweep).map(|r| r.map_err(|e| eprintln!("net scan: {e}"))).is_err() {
        eprintln!("net scan failed");
    }
    SCANNING.store(false, Relaxed);
}

fn sweep() -> Result<(), String> {
    let Some((my_ip, prefix, adapter)) = local_net() else { return Ok(()) };
    let base = u32::from(my_ip) & mask(prefix);
    let gateway = adapter.gateways.first().copied();
    let force = {
        let mut n = lock(&NET);
        n.my_ip = my_ip.to_string();
        n.subnet = format!("{}/{prefix}", Ipv4Addr::from(base));
        n.gateway = gateway.map(|g| g.to_string()).unwrap_or_default();
        std::mem::take(&mut n.force_ident)
    };
    let hosts: Vec<Ipv4Addr> = (base + 1..base | !mask(prefix)).map(Ipv4Addr::from).filter(|&h| h != my_ip).collect();
    parallel(&hosts, 64, |&ip| ping(ip));
    let mut found: HashMap<String, Ipv4Addr> = neighbours(adapter.index)
        .into_iter()
        .filter(|(mac, ip)| u32::from(*ip) & mask(prefix) == base && !mac.starts_with("ff-ff") && !mac.starts_with("01-00-5e"))
        .collect();
    if !adapter.mac.is_empty() {
        found.insert(adapter.mac.clone(), my_ip);
    }
    let now = win::now() as i64;
    let old: HashMap<String, String> = store::with_db(|db| {
        db.prepare("SELECT mac,host FROM devices")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?
            .collect()
    })?;
    // deep identification only for new or still-unnamed devices, or on a manual scan
    let due: Vec<String> = {
        let done = lock(&IDENTIFIED);
        found.keys().filter(|m| force || done.get(*m).is_none_or(|t| now - t > 1800 && old.get(*m).is_none_or(String::is_empty))).cloned().collect()
    };
    let upnp = if due.is_empty() { HashMap::new() } else { ssdp(my_ip) };
    let results = parallel(&due, 16, |m| {
        std::panic::catch_unwind(|| identify(m, found[m], my_ip, gateway, &upnp)).unwrap_or_else(|_| Info { vendor: vendor(m), ..Info::default() })
    });
    lock(&IDENTIFIED).extend(due.iter().map(|m| (m.clone(), now)));
    let results: HashMap<String, Info> = due.into_iter().zip(results).collect();
    store::with_db(|db| {
        let tx = db.unchecked_transaction()?;
        for (mac, ip) in &found {
            let r = results.get(mac).cloned().unwrap_or_else(|| Info { vendor: vendor(mac), ..Info::default() });
            let ip = ip.to_string();
            if !old.is_empty() && !old.contains_key(mac) {
                let who = if r.host.is_empty() { &r.vendor } else { &r.host };
                let text = format!("New device on your network: {ip} ({mac}) {who}");
                store::insert_event(&tx, "net", &ip, text.trim_end())?;
            }
            tx.execute(
                "INSERT INTO devices(mac,ip,host,vendor,kind,first_seen,last_seen) VALUES(?,?,?,?,?,?,?) \
                 ON CONFLICT(mac) DO UPDATE SET ip=excluded.ip, last_seen=excluded.last_seen, \
                 host=CASE WHEN excluded.host!='' THEN excluded.host ELSE host END, \
                 vendor=CASE WHEN excluded.vendor!='' THEN excluded.vendor ELSE vendor END, \
                 kind=CASE WHEN excluded.kind!='' THEN excluded.kind ELSE kind END",
                rusqlite::params![mac, ip, r.host, r.vendor, r.kind, now, now],
            )?;
        }
        tx.commit()
    })?;
    let mut n = lock(&NET);
    n.online = found.into_keys().collect::<HashSet<_>>();
    n.scan_finished = win::now();
    Ok(())
}

pub fn list() -> Result<Vec<Value>, String> {
    let db = store::read_db()?;
    let (online, gateway, my_ip) = {
        let n = lock(&NET);
        (n.online.clone(), n.gateway.clone(), n.my_ip.clone())
    };
    let mut rows: Vec<(u32, Value)> = db
        .prepare("SELECT mac,ip,host,vendor,kind,label,first_seen,last_seen FROM devices")
        .and_then(|mut q| {
            q.query_map([], |r| {
                let text = |i: usize| r.get::<_, Option<String>>(i);
                let (mac, ip) = (r.get::<_, String>(0)?, r.get::<_, String>(1)?);
                let key = ip.parse::<Ipv4Addr>().map(u32::from).unwrap_or(0);
                Ok((key, json!({"mac": mac, "ip": ip, "host": text(2)?, "vendor": text(3)?, "kind": text(4)?, "label": text(5)?,
                                "first_seen": r.get::<_, i64>(6)?, "last_seen": r.get::<_, i64>(7)?, "online": online.contains(&mac),
                                "random": random_mac(&mac), "gateway": ip == gateway, "me": ip == my_ip})))
            })?
            .collect()
        })
        .map_err(|e| e.to_string())?;
    rows.sort_by_key(|r| r.0);
    Ok(rows.into_iter().map(|r| r.1).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_and_netbios_answers() {
        // header (1 question, 1 answer), question "a", answer with a pointer back to it and PTR data "pc.lan"
        let mut r = header(1, 0x8180);
        r[7] = 1;
        r.extend([1, b'a', 0, 0, 12, 0, 1]);
        r.extend([0xC0, 12, 0, 12, 0, 1, 0, 0, 0, 0, 0, 8, 2, b'p', b'c', 3, b'l', b'a', b'n', 0]);
        assert_eq!(ptr_answer(&r).as_deref(), Some("pc.lan"));
        assert_eq!(read_name(&[0xC0, 0], 0), None);
        assert_eq!(ptr_answer(&r[..20]), None);
        let mut n = vec![0u8; 12];
        n.extend([0; 11]); // empty name + type, class, ttl, length
        n.push(1);
        n.extend(*b"NASBOX         \0\x04\x00");
        assert_eq!(nbstat_name(&n).as_deref(), Some("NASBOX"));
    }

    #[test]
    fn device_kind_guessing() {
        let base = Clues { ports: &[], vendor: "", host: "", model: "", gateway: false, me: false, random: false };
        assert_eq!(guess_kind(&Clues { ports: &[9100], ..base }), "Printer");
        assert_eq!(guess_kind(&Clues { vendor: "Ring LLC", ..base }), "Ring camera / doorbell");
        assert_eq!(guess_kind(&Clues { vendor: "Spring Ltd", ..base }), "");
        assert_eq!(guess_kind(&Clues { vendor: "LG Electronics", ..base }), "LG device (TV / phone)");
        assert_eq!(guess_kind(&Clues { random: true, ..base }), "Phone / laptop (private MAC)");
        assert_eq!((clean_host("tv.local."), clean_host("10.0.0.1"), clean_host("ab")), ("tv".into(), String::new(), String::new()));
        assert!(random_mac("42-95-43-1a-26-88") && !random_mac("54-db-a2-06-d4-50"));
        assert!(!vendor("00-00-0c-00-00-00").is_empty());
    }

    #[test]
    fn parallel_keeps_order_and_http_refuses_odd_urls() {
        assert_eq!(parallel(&[1, 2, 3, 4, 5], 3, |x| x * 2), [2, 4, 6, 8, 10]);
        assert_eq!(mask(24), 0xFFFF_FF00);
        for url in ["https://x/", "http://a@b/", "file:///c", "http://x/a b"] {
            assert_eq!(http_get(url, Duration::from_millis(100), 10), None, "{url}");
        }
        assert!(upnp_info(Ipv4Addr::new(10, 0, 0, 1), "http://10.0.0.2/x.xml").is_none());
    }
}
