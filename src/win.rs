//! Small Win32 helpers shared by the other modules.
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_SETFOREGROUND};

pub const NO_WINDOW: u32 = 0x0800_0000;
pub const NEW_GROUP: u32 = 0x0000_0200;
pub const DETACHED: u32 = 0x0000_0008 | NEW_GROUP;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 up to the first NUL.
pub fn from_wide(b: &[u16]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n])
}

/// # Safety
/// `p` must be null or point at a NUL-terminated UTF-16 string.
pub unsafe fn pw(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

pub fn env_or(name: &str, default: &str) -> String {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => v,
        _ => default.to_string(),
    }
}

/// %VAR% and a leading ~ expanded.
pub fn expand(s: &str) -> String {
    let mut s = s.to_string();
    if s == "~" || s.starts_with("~\\") || s.starts_with("~/") {
        s = format!("{}{}", env("USERPROFILE"), &s[1..]);
    }
    let src = wide(&s);
    let mut out = vec![0u16; 32768];
    let n = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), out.as_mut_ptr(), out.len() as u32) };
    if n == 0 || n as usize > out.len() {
        s
    } else {
        from_wide(&out)
    }
}

pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("RigWarden.exe"))
}

pub struct Handle(pub HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    unsafe { BCryptGenRandom(null_mut(), b.as_mut_ptr(), N as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    b
}

pub fn hex_id() -> String {
    random::<4>().iter().map(|b| format!("{b:02x}")).collect()
}

/// Unix time of 00:00 local time on that day; None for a date that doesn't exist.
pub fn local_midnight(year: u16, month: u16, day: u16) -> Option<f64> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
    let local = SYSTEMTIME { wYear: year, wMonth: month, wDayOfWeek: 0, wDay: day, wHour: 0, wMinute: 0, wSecond: 0, wMilliseconds: 0 };
    let mut utc = local;
    let mut ft = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let ok = unsafe { TzSpecificLocalTimeToSystemTime(null(), &local, &mut utc) != 0 && SystemTimeToFileTime(&utc, &mut ft) != 0 };
    ok.then(|| filetime_unix(((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64))
}

// ---------------------------------------------------------------- registry
pub enum RegValue {
    Sz(String),
    Num(u64),
    Binary(Vec<u8>),
}

impl RegValue {
    pub fn text(&self) -> String {
        match self {
            RegValue::Sz(s) => s.clone(),
            RegValue::Num(n) => n.to_string(),
            RegValue::Binary(b) => {
                let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                from_wide(&w)
            }
        }
    }
    pub fn number(&self) -> u64 {
        match self {
            RegValue::Num(n) => *n,
            RegValue::Sz(s) => s.trim().parse().unwrap_or(0),
            RegValue::Binary(b) => b.iter().take(8).rev().fold(0, |a, &x| (a << 8) | x as u64),
        }
    }
}

pub struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    pub fn open(hive: HKEY, path: &str, access: REG_SAM_FLAGS) -> Option<Key> {
        let mut h: HKEY = null_mut();
        let p = wide(path);
        let r = unsafe { RegOpenKeyExW(hive, p.as_ptr(), 0, access, &mut h) };
        (r == 0).then_some(Key(h))
    }
    pub fn read(hive: HKEY, path: &str) -> Option<Key> {
        Key::open(hive, path, KEY_READ)
    }
    pub fn create(hive: HKEY, path: &str) -> std::io::Result<Key> {
        let mut h: HKEY = null_mut();
        let p = wide(path);
        let r = unsafe { RegCreateKeyExW(hive, p.as_ptr(), 0, null(), 0, KEY_SET_VALUE, null(), &mut h, null_mut()) };
        if r == 0 {
            Ok(Key(h))
        } else {
            Err(std::io::Error::from_raw_os_error(r as i32))
        }
    }
    pub fn subkeys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0.. {
            let mut name = [0u16; 512];
            let mut n = name.len() as u32;
            let r = unsafe { RegEnumKeyExW(self.0, i, name.as_mut_ptr(), &mut n, null(), null_mut(), null_mut(), null_mut()) };
            if r != 0 {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..n as usize]));
        }
        out
    }
    pub fn value_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0.. {
            let mut name = vec![0u16; 16384];
            let mut n = name.len() as u32;
            let r = unsafe { RegEnumValueW(self.0, i, name.as_mut_ptr(), &mut n, null(), null_mut(), null_mut(), null_mut()) };
            if r != 0 {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..n as usize]));
        }
        out
    }
    pub fn value(&self, name: &str) -> Option<RegValue> {
        let name = wide(name);
        let (mut kind, mut size) = (0u32, 0u32);
        unsafe {
            if RegQueryValueExW(self.0, name.as_ptr(), null(), &mut kind, null_mut(), &mut size) != 0 {
                return None;
            }
            let mut data = vec![0u8; size as usize];
            if RegQueryValueExW(self.0, name.as_ptr(), null(), &mut kind, data.as_mut_ptr(), &mut size) != 0 {
                return None;
            }
            data.truncate(size as usize);
            Some(match kind {
                REG_SZ | REG_EXPAND_SZ => {
                    let w: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    RegValue::Sz(from_wide(&w))
                }
                REG_DWORD | REG_QWORD => RegValue::Num(data.iter().rev().fold(0, |a, &x| (a << 8) | x as u64)),
                _ => RegValue::Binary(data),
            })
        }
    }
    pub fn string(&self, name: &str) -> String {
        self.value(name).map(|v| v.text()).unwrap_or_default()
    }
    /// When the key was last written, as a Unix time.
    pub fn last_write(&self) -> f64 {
        let mut ft = windows_sys::Win32::Foundation::FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        unsafe {
            RegQueryInfoKeyW(self.0, null_mut(), null_mut(), null(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), &mut ft)
        };
        filetime_unix(((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64)
    }
    pub fn set_string(&self, name: &str, value: &str) -> bool {
        let (n, v) = (wide(name), wide(value));
        unsafe { RegSetValueExW(self.0, n.as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32) == 0 }
    }
    pub fn set_dword(&self, name: &str, value: u32) -> bool {
        let n = wide(name);
        unsafe { RegSetValueExW(self.0, n.as_ptr(), 0, REG_DWORD, value.to_le_bytes().as_ptr(), 4) == 0 }
    }
    pub fn delete_value(&self, name: &str) {
        let n = wide(name);
        unsafe { RegDeleteValueW(self.0, n.as_ptr()) };
    }
}

pub fn delete_key(hive: HKEY, path: &str) {
    let p = wide(path);
    unsafe { RegDeleteKeyW(hive, p.as_ptr()) };
}

pub fn filetime_unix(ft: u64) -> f64 {
    ft as f64 / 10_000_000.0 - 11_644_473_600.0
}

// ---------------------------------------------------------------- processes we start
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run a command hidden, collect its output, and give up (killing it) after `timeout`.
pub fn run(mut cmd: Command, timeout: Duration) -> Option<Output> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(NO_WINDOW).spawn().ok()?;
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut b);
            }
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let out = drain(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let end = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    Some(Output { ok: status.success(), stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

pub fn command(program: &str, args: &[&str]) -> Command {
    let mut c = Command::new(program);
    c.args(args);
    c
}

pub fn spawn(mut cmd: Command, flags: u32) -> bool {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(flags).spawn().is_ok()
}

/// The full path of a program found on PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    let with_ext = if name.to_ascii_lowercase().ends_with(".exe") { name.to_string() } else { format!("{name}.exe") };
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&with_ext)).find(|p| p.is_file())
}

/// Quote arguments the way the C runtime splits them again.
pub fn list2cmdline(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if !a.is_empty() && !a.contains([' ', '\t', '"']) {
                return a.clone();
            }
            let mut q = String::from("\"");
            let mut slashes = 0;
            for c in a.chars() {
                match c {
                    '\\' => slashes += 1,
                    '"' => {
                        q.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                        q.push('"');
                        slashes = 0;
                    }
                    _ => {
                        q.extend(std::iter::repeat_n('\\', slashes));
                        q.push(c);
                        slashes = 0;
                    }
                }
            }
            q.extend(std::iter::repeat_n('\\', slashes * 2));
            q.push('"');
            q
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn shell_execute(verb: &str, file: &str, params: &str, show: i32) -> bool {
    let (v, f, p) = (wide(verb), wide(file), wide(params));
    let r = unsafe { ShellExecuteW(null_mut(), v.as_ptr(), f.as_ptr(), p.as_ptr(), null(), show) };
    r as usize > 32
}

pub fn message_box(text: &str, title: &str, flags: u32) -> i32 {
    let (t, c) = (wide(text), wide(title));
    unsafe { MessageBoxW(null_mut(), t.as_ptr(), c.as_ptr(), flags | MB_SETFOREGROUND) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        let a = |s: &str| list2cmdline(&[s.to_string()]);
        assert_eq!(a("plain"), "plain");
        assert_eq!(a("C:\\a b\\"), "\"C:\\a b\\\\\"");
        assert_eq!(a("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(a(""), "\"\"");
    }
}
