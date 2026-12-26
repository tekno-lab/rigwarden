//! Quitting, restarting (also elevated) and moving the data folder.
use std::path::Path;
use std::time::Duration;

use crate::store::{self, cfg, paths};
use crate::{bandwidth, monitor, tray, win, window};

/// Release hard caps, flush the DB and exit. A restart passes close_window = false: the window stays open showing
/// "restarting…" and reloads itself as soon as the new copy answers.
pub fn quit(close_window: bool) -> ! {
    if close_window {
        window::close(); // the dashboard window goes away with the app
    }
    tray::remove();
    bandwidth::stop();
    monitor::release_caps();
    store::close_db();
    std::process::exit(0)
}

pub fn quit_later(milliseconds: u64, close_window: bool) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(milliseconds));
        quit(close_window);
    });
}

/// Our own arguments, plus `extra`, for the copy that replaces us.
fn relaunch_args(args: &[String], extra: &[&str], keep_data: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if ["--admin", "--takeover", "--no-open"].contains(&a.as_str()) {
        } else if !keep_data && a == "--data" {
            skip = true; // drop --data so a freshly written pointer file takes effect
        } else if keep_data || !a.starts_with("--data=") {
            out.push(a.clone());
        }
    }
    out.extend(extra.iter().map(|s| s.to_string()));
    out
}

fn args(extra: &[&str], keep_data: bool) -> Vec<String> {
    relaunch_args(&std::env::args().skip(1).collect::<Vec<_>>(), extra, keep_data)
}

/// Start an elevated copy (UAC prompt). True if the user accepted.
pub fn relaunch_elevated(extra: &[&str]) -> bool {
    win::shell_execute("runas", &paths().exe.to_string_lossy(), &win::list2cmdline(&args(extra, true)), 1)
}

pub fn relaunch_normal(extra: &[&str], keep_data: bool) -> bool {
    let mut c = std::process::Command::new(&paths().exe);
    c.args(args(extra, keep_data));
    win::spawn(c, win::DETACHED)
}

/// Remember the data folder (or forget it, when it is the program's own folder).
fn set_pointer(path: &Path) -> Result<(), String> {
    let pointers = store::pointers(&paths().app_dir);
    for p in &pointers {
        let _ = std::fs::remove_file(p);
    }
    if store::same_path(path, &paths().app_dir) {
        return Ok(());
    }
    for p in &pointers {
        let written = p.parent().map(std::fs::create_dir_all).is_some_and(|r| r.is_ok()) && std::fs::write(p, path.to_string_lossy().as_bytes()).is_ok();
        if written {
            return Ok(());
        }
    }
    Err("could not save the data folder setting".into())
}

/// Copy history + config into `path` (never overwriting data already there) and point RigWarden at it.
pub fn relocate(path: &str) -> Result<(String, Vec<String>), String> {
    let dest = store::absolute(Path::new(&win::expand(path)));
    if store::same_path(&dest, &paths().data_dir) {
        return Err("That is already the current data folder".into());
    }
    let io = |e: std::io::Error| e.to_string();
    std::fs::create_dir_all(&dest).map_err(io)?;
    let probe = dest.join(".rigwarden_write_test");
    std::fs::write(&probe, "x").map_err(io)?;
    std::fs::remove_file(&probe).map_err(io)?;
    let mut note = Vec::new();
    let (db, cfg_file) = (dest.join("history.db"), dest.join("config.json"));
    if db.exists() {
        note.push("kept the history already in that folder".to_string());
    } else {
        store::with_db(|source| Ok(store::backup_whole(source, &db)))??;
    }
    if !cfg_file.exists() {
        store::save_cfg(&cfg()).map_err(io)?;
        store::write_whole(&cfg_file, &std::fs::read(&paths().cfg).map_err(io)?).map_err(io)?;
    }
    set_pointer(&dest)?;
    Ok((dest.to_string_lossy().into_owned(), note))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_arguments() {
        let a: Vec<String> = ["--data", "X", "--no-open", "--no-tray", "--data=Y"].map(String::from).to_vec();
        assert_eq!(relaunch_args(&a, &["--takeover"], true), ["--data", "X", "--no-tray", "--data=Y", "--takeover"]);
        assert_eq!(relaunch_args(&a, &[], false), ["--no-tray"]);
    }
}
