//! Drives, and the "what takes the space" scan (read-only).
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};

use serde_json::{json, Value};
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW};

use crate::store::{lock, MB};
use crate::win;

/// (mount point "C:\", file system) of local drives that have a readable file system.
pub fn partitions() -> Vec<(String, String)> {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
    let mut out = Vec::new();
    for root in buf[..n.min(buf.len())].split(|&c| c == 0).filter(|s| !s.is_empty()) {
        let root = String::from_utf16_lossy(root);
        let w = win::wide(&root);
        // unknown, no root, network, CD-ROM and RAM drives are left out
        if matches!(unsafe { GetDriveTypeW(w.as_ptr()) }, 0 | 1 | 4 | 5 | 6) {
            continue;
        }
        let mut fs = [0u16; 64];
        let ok = unsafe { GetVolumeInformationW(w.as_ptr(), null_mut(), 0, null_mut(), null_mut(), null_mut(), fs.as_mut_ptr(), fs.len() as u32) };
        if ok != 0 {
            out.push((root, win::from_wide(&fs)));
        }
    }
    out
}

/// (total, free) bytes.
pub fn usage(mount: &str) -> Option<(u64, u64)> {
    let w = win::wide(mount);
    let (mut mine, mut total, mut free) = (0u64, 0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut mine, &mut total, &mut free) };
    (ok != 0).then_some((total, free))
}

pub fn drives() -> Value {
    Value::Array(
        partitions()
            .into_iter()
            .filter_map(|(path, fs)| usage(&path).map(|(total, free)| json!({"path": path, "fs": fs, "total": total, "used": total - free, "free": free})))
            .collect(),
    )
}

/// Is `path` the folder `root` or inside it? Compared by path component, ignoring case.
pub fn within(path: &Path, root: &Path) -> bool {
    let parts = |p: &Path| -> Vec<String> {
        p.components().filter(|c| !matches!(c, Component::CurDir)).map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
    };
    let (p, r) = (parts(path), parts(root));
    !r.is_empty() && p.len() >= r.len() && p[..r.len()] == r[..]
}

pub struct Node {
    n: String,
    s: u64,
    f: u64,
    fb: u64,
    sm: u64,
    c: Vec<Node>,
}

#[derive(Default)]
struct Totals {
    top: BinaryHeap<Reverse<(u64, String)>>,
    types: HashMap<String, (u64, u64)>,
}

#[derive(Default)]
struct Scan {
    root: String,
    current: String,
    started: f64,
    finished: f64,
    tree: Option<Node>,
    totals: Totals,
}

static SCAN: LazyLock<Mutex<Scan>> = LazyLock::new(Default::default);
static RUNNING: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);
static FILES: AtomicU64 = AtomicU64::new(0);
static DIRS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static ERRORS: AtomicU64 = AtomicU64::new(0);

const PRUNE: u64 = MB;
const REPARSE: u32 = 0x400;

fn walk(path: &Path, name: String, totals: &mut Totals) -> Node {
    let mut node = Node { n: name, s: 0, f: 0, fb: 0, sm: 0, c: Vec::new() };
    DIRS.fetch_add(1, Relaxed);
    lock(&SCAN).current = path.to_string_lossy().into_owned();
    let Ok(entries) = std::fs::read_dir(path) else {
        ERRORS.fetch_add(1, Relaxed);
        return node;
    };
    for entry in entries {
        if CANCEL.load(Relaxed) {
            break;
        }
        let Ok((entry, meta)) = entry.and_then(|e| e.metadata().map(|m| (e, m))) else {
            ERRORS.fetch_add(1, Relaxed);
            continue;
        };
        if meta.file_attributes() & REPARSE != 0 {
            continue; // links and junctions would count things twice or loop
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if meta.is_dir() {
            let child = walk(&entry.path(), name, totals);
            node.s += child.s;
            node.f += child.f;
            if child.s >= PRUNE {
                node.c.push(child);
            } else {
                node.sm += child.s;
            }
            continue;
        }
        let size = meta.len();
        node.s += size;
        node.fb += size;
        node.f += 1;
        FILES.fetch_add(1, Relaxed);
        BYTES.fetch_add(size, Relaxed);
        let ext = Path::new(&name).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_else(|| "(none)".into());
        let t = totals.types.entry(ext).or_default();
        t.0 += size;
        t.1 += 1;
        if totals.top.len() < 200 {
            totals.top.push(Reverse((size, entry.path().to_string_lossy().into_owned())));
        } else if totals.top.peek().is_some_and(|m| size > m.0 .0) {
            totals.top.pop();
            totals.top.push(Reverse((size, entry.path().to_string_lossy().into_owned())));
        }
    }
    node.c.sort_by_key(|c| Reverse(c.s));
    node
}

pub fn start(root: PathBuf) -> bool {
    if RUNNING.swap(true, Relaxed) {
        return false;
    }
    CANCEL.store(false, Relaxed);
    for c in [&FILES, &DIRS, &BYTES, &ERRORS] {
        c.store(0, Relaxed);
    }
    let name = root.to_string_lossy().into_owned();
    *lock(&SCAN) = Scan { root: name.clone(), started: win::now(), ..Scan::default() };
    // deep folder trees recurse deeply, hence the large stack
    let spawned = std::thread::Builder::new().stack_size(32 * 1024 * 1024).spawn(move || {
        let mut totals = Totals::default();
        let tree = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| walk(&root, name, &mut totals))).ok();
        let mut s = lock(&SCAN);
        s.tree = tree;
        s.totals = totals;
        s.finished = win::now();
        RUNNING.store(false, Relaxed);
    });
    if spawned.is_err() {
        RUNNING.store(false, Relaxed);
    }
    spawned.is_ok()
}

pub fn cancel() {
    CANCEL.store(true, Relaxed);
}

/// Cancel and forget the result (the module was switched off).
pub fn free() {
    cancel();
    if !RUNNING.load(Relaxed) {
        let mut s = lock(&SCAN);
        s.tree = None;
        s.totals = Totals::default();
    }
}

pub fn root() -> String {
    lock(&SCAN).root.clone()
}

pub fn status() -> Value {
    let running = RUNNING.load(Relaxed);
    let s = lock(&SCAN);
    json!({"root": s.root, "running": running, "files": FILES.load(Relaxed), "dirs": DIRS.load(Relaxed), "bytes": BYTES.load(Relaxed),
           "errors": ERRORS.load(Relaxed), "current": if running { s.current.as_str() } else { "" }, "started": s.started,
           "finished": s.finished, "has_result": s.tree.is_some()})
}

/// The folder at "a|b|c" below the scanned root.
pub fn node(path: &str) -> Option<Value> {
    let s = lock(&SCAN);
    let mut node = s.tree.as_ref()?;
    for part in path.split('|').filter(|p| !p.is_empty()) {
        node = node.c.iter().find(|c| c.n == part)?;
    }
    let children: Vec<Value> = node.c.iter().take(300).map(|c| json!({"n": c.n, "s": c.s, "f": c.f, "has": !c.c.is_empty()})).collect();
    Some(json!({"n": node.n, "s": node.s, "f": node.f, "fb": node.fb, "sm": node.sm, "c": children}))
}

pub fn summary() -> Value {
    let s = lock(&SCAN);
    let mut types: Vec<_> = s.totals.types.iter().collect();
    types.sort_by_key(|t| Reverse(t.1 .0));
    let mut top: Vec<_> = s.totals.top.iter().map(|r| &r.0).collect();
    top.sort_by(|a, b| b.cmp(a));
    json!({"top": top.iter().take(100).map(|(size, path)| json!({"path": path, "size": size})).collect::<Vec<_>>(),
           "types": types.iter().take(15).map(|(ext, v)| json!({"ext": ext, "bytes": v.0, "count": v.1})).collect::<Vec<_>>()})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containment_is_by_component() {
        let w = |a: &str, b: &str| within(Path::new(a), Path::new(b));
        assert!(w(r"C:\Data\x", r"c:\data") && w(r"C:\Data", r"C:\Data\"));
        assert!(!w(r"C:\Database", r"C:\Data") && !w(r"C:\", r"C:\Data") && !w(r"D:\Data", r"C:\Data") && !w(r"C:\x", ""));
    }

    #[test]
    fn scan_totals() {
        let dir = std::env::temp_dir().join(format!("rc-scan-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("big")).unwrap();
        std::fs::write(dir.join("big/a.bin"), vec![0u8; 2 * MB as usize]).unwrap();
        std::fs::write(dir.join("b.txt"), b"hello").unwrap();
        assert!(start(dir.clone()));
        while RUNNING.load(Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let n = node("").unwrap();
        assert_eq!((n["f"].as_u64(), n["fb"].as_u64(), n["c"][0]["n"].as_str()), (Some(2), Some(5), Some("big")));
        assert_eq!(summary()["types"][0]["ext"], ".bin");
        assert!(node("big").is_some() && node("nope").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
