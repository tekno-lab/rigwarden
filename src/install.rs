//! RigWarden.exe stays fully portable. It can also install itself: copy itself to Program Files, add Start menu / desktop
//! shortcuts, an "Apps & features" uninstall entry and (optionally) start with Windows.
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows_sys::core::GUID;
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE};

use crate::store::{self, install_dir, paths, same_path, OLD_NAME};
use crate::win;

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RigWarden";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const PROGRAMS: &str = r"Microsoft\Windows\Start Menu\Programs";

pub fn install_exe() -> PathBuf {
    install_dir().join("RigWarden.exe")
}

pub fn is_installed_copy() -> bool {
    same_path(&paths().app_dir, &install_dir())
}

// ---------------------------------------------------------------- shortcuts
pub fn shortcut_path(place: &str) -> PathBuf {
    let base = if place == "start" {
        PathBuf::from(win::env("APPDATA")).join(PROGRAMS)
    } else {
        let profile = PathBuf::from(win::env("USERPROFILE"));
        let desktop = profile.join("Desktop");
        if desktop.is_dir() {
            desktop
        } else {
            profile.join(r"OneDrive\Desktop")
        }
    };
    base.join("RigWarden.lnk")
}

pub fn shortcut_state() -> Value {
    let start = shortcut_path("start");
    json!({"start": start.exists(), "desktop": shortcut_path("desktop").exists(), "frozen": true, "start_dir": start.parent()})
}

pub fn set_shortcut(place: &str, on: bool) -> Result<(), String> {
    let path = shortcut_path(place);
    if !on {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    let exe = &paths().exe;
    make_link(&path, exe, &paths().app_dir, exe, "")
}

type Com = *mut *const usize;

/// Call entry `index` of a COM object's vtable with up to two pointer-sized arguments.
unsafe fn method<F: Copy>(object: Com, index: usize) -> F {
    let entry = (*object).add(index);
    std::mem::transmute_copy::<usize, F>(&*entry)
}

fn check(hr: i32) -> Result<(), String> {
    if hr < 0 {
        Err(format!("shell link call failed (0x{:08X})", hr as u32))
    } else {
        Ok(())
    }
}

type SetText = unsafe extern "system" fn(Com, *const u16) -> i32;
type SetIcon = unsafe extern "system" fn(Com, *const u16, i32) -> i32;
type Query = unsafe extern "system" fn(Com, *const GUID, *mut Com) -> i32;
type Save = unsafe extern "system" fn(Com, *const u16, i32) -> i32;
type Release = unsafe extern "system" fn(Com) -> u32;

/// Create a .lnk with the Windows shell API (IShellLink / IPersistFile) - no PowerShell, no scripts.
fn make_link(path: &Path, target: &Path, workdir: &Path, icon: &Path, args: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let w = |p: &Path| win::wide(&p.to_string_lossy());
    let clsid = GUID::from_u128(0x00021401_0000_0000_C000_000000000046);
    let shell_link = GUID::from_u128(0x000214F9_0000_0000_C000_000000000046);
    let persist_file = GUID::from_u128(0x0000010B_0000_0000_C000_000000000046);
    unsafe {
        let initialised = CoInitializeEx(null(), 2) >= 0;
        let mut link: Com = null_mut();
        let mut file: Com = null_mut();
        let result = (|| {
            check(CoCreateInstance(&clsid, null_mut(), 1, &shell_link, &mut link as *mut _ as *mut _))?;
            check(method::<SetText>(link, 20)(link, w(target).as_ptr()))?; // SetPath
            check(method::<SetText>(link, 9)(link, w(workdir).as_ptr()))?; // SetWorkingDirectory
            check(method::<SetText>(link, 11)(link, win::wide(args).as_ptr()))?; // SetArguments
            check(method::<SetText>(link, 7)(link, win::wide("RigWarden - PC monitor, limiter and health check").as_ptr()))?; // SetDescription
            check(method::<SetIcon>(link, 17)(link, w(icon).as_ptr(), 0))?; // SetIconLocation
            check(method::<Query>(link, 0)(link, &persist_file, &mut file))?; // QueryInterface(IPersistFile)
            check(method::<Save>(file, 6)(file, w(path).as_ptr(), 1))
        })();
        for object in [file, link] {
            if !object.is_null() {
                method::<Release>(object, 2)(object);
            }
        }
        if initialised {
            CoUninitialize();
        }
        result
    }
}

// ---------------------------------------------------------------- start with Windows
/// The Run entry older RamCapper versions used to start with Windows.
fn run_value() -> Option<String> {
    win::Key::read(HKEY_CURRENT_USER, RUN_KEY)?.value(OLD_NAME).map(|v| v.text())
}

pub fn startup_link() -> PathBuf {
    PathBuf::from(win::env("APPDATA")).join(PROGRAMS).join(r"Startup\RigWarden.lnk")
}

fn startup_enabled() -> bool {
    startup_link().exists()
}

/// Start RigWarden (hidden, in the tray) at sign-in: a shortcut in the Startup folder.
/// (RamCapper's old Run registry entry is removed here.)
pub fn set_startup(on: bool, exe: Option<&Path>) -> Result<(), String> {
    if let Some(k) = win::Key::open(HKEY_CURRENT_USER, RUN_KEY, KEY_SET_VALUE) {
        k.delete_value(OLD_NAME);
    }
    if !on {
        let _ = std::fs::remove_file(startup_link());
        return Ok(());
    }
    let exe = exe.unwrap_or(&paths().exe);
    make_link(&startup_link(), exe, exe.parent().unwrap_or(exe), exe, "--no-open")
}

pub fn info() -> Value {
    json!({"frozen": true, "dir": install_dir(), "installed": install_exe().exists(), "running_installed": is_installed_copy(),
           "startup": startup_enabled(), "version": store::VERSION})
}

// ---------------------------------------------------------------- install / uninstall
fn link_places() -> [PathBuf; 4] {
    [
        PathBuf::from(win::env_or("ProgramData", r"C:\ProgramData")).join(PROGRAMS).join("RigWarden.lnk"), // start menu, everyone
        shortcut_path("start"),
        shortcut_path("desktop"),
        PathBuf::from(win::env_or("PUBLIC", r"C:\Users\Public")).join(r"Desktop\RigWarden.lnk"),
    ]
}

/// Ask a running RigWarden to quit and wait until its port is free (so its exe can be replaced / removed).
fn wait_instance_gone() {
    let end = Instant::now() + Duration::from_secs(20);
    let mut asked = false;
    while Instant::now() < end && crate::instance::info().is_some() {
        if !asked {
            asked = true;
            crate::instance::ask("/api/quit");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn do_install(desktop: bool, startup: bool) -> Result<(), String> {
    wait_instance_gone();
    let io = |e: std::io::Error| e.to_string();
    let (dir, target) = (install_dir(), install_exe());
    std::fs::create_dir_all(&dir).map_err(io)?;
    if !same_path(&paths().exe, &target) {
        for attempt in 1.. {
            match std::fs::copy(&paths().exe, &target) {
                Ok(_) => break,
                Err(e) if attempt == 30 => return Err(e.to_string()),
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
    }
    // the installed copy keeps its data in %APPDATA%\RigWarden (Program Files is read-only for normal users): bring the history along
    let appdata = PathBuf::from(win::env_or("APPDATA", &dir.to_string_lossy()));
    let dest = appdata.join("RigWarden");
    if !same_path(&paths().data_dir, &dest) {
        store::copy_data(&paths().data_dir, &dest).map_err(io)?;
    }
    store::import_data(&appdata.join(OLD_NAME), &dest).map_err(io)?; // --install straight from the download
    let size = (std::fs::metadata(&target).map_err(io)?.len() / 1024).max(1) as u32;
    let exe = target.to_string_lossy().into_owned();
    // machine-wide when elevated, else just this user
    let key = win::Key::create(HKEY_LOCAL_MACHINE, UNINSTALL_KEY).or_else(|_| win::Key::create(HKEY_CURRENT_USER, UNINSTALL_KEY)).map_err(io)?;
    for (name, value) in [("DisplayName", "RigWarden".to_string()), ("DisplayVersion", store::VERSION.to_string()), ("Publisher", "tekno-lab".to_string()),
        ("InstallLocation", dir.to_string_lossy().into_owned()), ("DisplayIcon", exe.clone()), ("UninstallString", format!("\"{exe}\" --uninstall")),
        ("URLInfoAbout", "https://github.com/tekno-lab/rigwarden".to_string())]
    {
        key.set_string(name, &value);
    }
    for (name, value) in [("NoModify", 1), ("NoRepair", 1), ("EstimatedSize", size)] {
        key.set_dword(name, value);
    }
    let [start_all, start_user, desktop_user, _] = link_places();
    // Start menu: for all users when we may, else this user only
    match make_link(&start_all, &target, &dir, &target, "") {
        Ok(()) => {
            let _ = std::fs::remove_file(start_user);
        }
        Err(_) => make_link(&start_user, &target, &dir, &target, "")?,
    }
    if desktop {
        make_link(&desktop_user, &target, &dir, &target, "")?;
    } else {
        let _ = std::fs::remove_file(desktop_user);
    }
    let startup = startup || old_startup_link().exists() || run_value().is_some(); // keep "start with Windows" on
    set_startup(startup, Some(&target))?;
    remove_old_install(); // last, so a failure above leaves RamCapper usable
    Ok(())
}

fn old_startup_link() -> PathBuf {
    startup_link().with_file_name(format!("{OLD_NAME}.lnk"))
}

/// RamCapper's program folder, shortcuts and "Apps & features" entry. Its data folder is left as a backup.
fn remove_old_install() {
    let link = format!("{OLD_NAME}.lnk");
    for new in link_places() {
        let _ = std::fs::remove_file(new.with_file_name(&link));
    }
    let _ = std::fs::remove_file(old_startup_link());
    let key = format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{OLD_NAME}");
    win::delete_key(HKEY_LOCAL_MACHINE, &key);
    win::delete_key(HKEY_CURRENT_USER, &key);
    let old = install_dir().with_file_name(OLD_NAME);
    if old.join(format!("{OLD_NAME}.exe")).exists() {
        let _ = std::fs::remove_dir_all(old);
    }
}

fn do_uninstall(purge: bool) {
    wait_instance_gone();
    for link in link_places() {
        let _ = std::fs::remove_file(link);
    }
    let _ = set_startup(false, None);
    win::delete_key(HKEY_LOCAL_MACHINE, UNINSTALL_KEY);
    win::delete_key(HKEY_CURRENT_USER, UNINSTALL_KEY);
    if purge {
        let appdata = win::env("APPDATA");
        if !appdata.is_empty() {
            let _ = std::fs::remove_dir_all(Path::new(&appdata).join("RigWarden"));
        }
        let local = win::env("LOCALAPPDATA");
        if !local.is_empty() {
            let _ = std::fs::remove_dir_all(Path::new(&local).join("RigWarden")); // what 2.0's web view kept
        }
    }
    let dir = install_dir();
    let ours = dir.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("rigwarden"));
    if ours && dir.is_dir() {
        let _ = std::env::set_current_dir(std::env::temp_dir()); // the folder we were started in cannot be removed
        remove_program_dir(&dir);
    }
}

/// Delete the program folder. A running exe cannot be deleted but can be moved, so it is set aside next to
/// the folder and Windows deletes it at the next restart.
fn remove_program_dir(dir: &Path) {
    let exe = dir.join("RigWarden.exe");
    if std::fs::remove_file(&exe).is_err() && exe.exists() {
        let aside = dir.with_file_name(format!("RigWarden-removed-{}.tmp", std::process::id()));
        if std::fs::rename(&exe, &aside).is_ok() {
            let from = win::wide(&aside.to_string_lossy());
            unsafe { MoveFileExW(from.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Run this exe with `args`, elevated unless already admin. False if the UAC prompt was declined.
pub fn spawn_with_args(args: &[String]) -> bool {
    if win::is_admin() {
        let mut c = std::process::Command::new(&paths().exe);
        c.args(args);
        return win::spawn(c, win::DETACHED);
    }
    win::shell_execute("runas", &paths().exe.to_string_lossy(), &win::list2cmdline(args), 0)
}

fn explorer(path: &Path) {
    let mut c = std::process::Command::new("explorer.exe");
    c.arg(path);
    win::spawn(c, 0);
}

/// --install / --uninstall (also what Settings and Windows' "Apps & features" run).
pub fn command_line() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    let test = !win::env("RIGWARDEN_INSTALL_DIR").is_empty();
    if !win::is_admin() && !test {
        if !win::shell_execute("runas", &paths().exe.to_string_lossy(), &win::list2cmdline(&args), 1) {
            win::message_box("Administrator permission is needed to install or remove RigWarden in Program Files.", "RigWarden", 0x30);
        }
        return;
    }
    let silent = has("--silent");
    let from = args.iter().position(|a| a == "--from").and_then(|i| args.get(i + 1)).map(PathBuf::from);
    let ask = |text: &str, title: &str| win::message_box(text, title, 0x24) == 6; // Yes/No + question icon
    if has("--uninstall") {
        let mut purge = has("--purge");
        if !silent {
            if !ask("Remove RigWarden from this PC?", "Uninstall RigWarden") {
                return;
            }
            purge = ask("Also delete your history and settings?\n\n(Choose No to keep them in case you reinstall.)", "Uninstall RigWarden");
        }
        do_uninstall(purge);
        if !silent {
            win::message_box("RigWarden was uninstalled.", "RigWarden", 0x40);
        }
        return;
    }
    if !silent && !ask(&format!("Install RigWarden to\n{}?", install_dir().display()), "Install RigWarden") {
        return;
    }
    if let Err(e) = do_install(!has("--no-desktop"), has("--startup")) {
        win::message_box(&format!("Could not install RigWarden:\n{e}"), "RigWarden", 0x10);
        if let Some(src) = from.filter(|p| p.exists()) {
            if !has("--no-launch") {
                explorer(&src); // bring the portable copy back
            }
        }
        return;
    }
    if !has("--no-launch") {
        explorer(&install_exe()); // explorer starts it without our elevation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "helper for removes_the_folder_of_a_running_program"]
    fn stays_running() {
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn removes_the_folder_of_a_running_program() {
        let base = std::env::temp_dir().join(format!("rw-remove-{}", std::process::id()));
        let dir = base.join("RigWarden");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("other.txt"), "x").unwrap();
        std::fs::copy(win::exe_path(), dir.join("RigWarden.exe")).unwrap();
        let mut running = std::process::Command::new(dir.join("RigWarden.exe"))
            .args(["install::tests::stays_running", "--exact", "--ignored"])
            .current_dir(&base)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        remove_program_dir(&dir);
        let gone = !dir.exists();
        let _ = running.kill();
        let _ = running.wait();
        assert!(gone, "the program folder is still there");
        let _ = std::fs::remove_dir_all(base); // also the exe that was set aside
    }

    #[test]
    fn creates_a_shortcut() {
        let dir = std::env::temp_dir().join(format!("rc-lnk-{}", std::process::id()));
        let exe = win::exe_path();
        let link = dir.join("t.lnk");
        make_link(&link, &exe, &dir, &exe, "--no-open").unwrap();
        assert!(std::fs::metadata(&link).unwrap().len() > 100);
        let _ = std::fs::remove_dir_all(dir);
    }
}
