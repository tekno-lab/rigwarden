//! Settings: install, start with Windows, data folder, administrator, window, stats bar, shortcuts.
use eframe::egui::{self, Align, Layout, Ui};
use serde_json::{json, Value};

use super::widgets::{self, bold, bytes, muted, num, pal, text};
use super::Shell;
use crate::store;

pub struct State {
    desktop: bool,
    startup: bool,
    purge: bool,
    folder: String,
    opacity: Option<u64>,
}

impl Default for State {
    fn default() -> State {
        State { desktop: true, startup: false, purge: false, folder: String::new(), opacity: None }
    }
}

/// A title and explanation with a switch at the right.
fn option(ui: &mut Ui, title: &str, about: &str, mut on: bool) -> Option<bool> {
    let mut changed = None;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width(ui.available_width() - 80.0);
            ui.label(bold(title, 14.0));
            ui.add(egui::Label::new(muted(ui, about)).wrap());
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::switch(ui, &mut on, title).changed() {
                changed = Some(on);
            }
        });
    });
    changed
}

fn install(state: &mut State, ui: &mut Ui, sh: &mut Shell, info: &Value) {
    let n = &info["install"];
    let dir = text(&n["dir"]).to_string();
    let (installed, running_installed) = (n["installed"] == true, n["running_installed"] == true);
    widgets::card(ui, |ui| {
        let about = if running_installed {
            format!(r"RigWarden is installed at {dir}. Your history and settings live in %APPDATA%\RigWarden.")
        } else if installed {
            format!("RigWarden is also installed at {dir}. This is the portable copy: you can update the installed copy from it.")
        } else {
            "You are running the portable version. Install it to Program Files for a Start menu entry, optional auto-start and an uninstaller. The portable file keeps working either way.".to_string()
        };
        widgets::title(ui, "Install RigWarden", &about);
        if !running_installed {
            ui.horizontal(|ui| {
                ui.checkbox(&mut state.desktop, "Desktop shortcut");
                ui.checkbox(&mut state.startup, "Start with Windows");
            });
        }
        ui.horizontal(|ui| {
            if !running_installed && widgets::primary(ui, if installed { "Update installed copy…" } else { "Install to Program Files…" }).clicked() {
                let (desktop, startup) = (state.desktop, state.startup);
                let verb = if installed { "Update the installed copy at" } else { "Install RigWarden to" };
                sh.ask(format!("{verb} {dir}?\n\nWindows will ask for permission. RigWarden restarts from the installed copy and your history is kept."), "Install", move |sh| {
                    sh.act("/api/install", json!({"desktop": desktop, "startup": startup}), |_| "Installing RigWarden…".into());
                });
            }
            if installed && widgets::danger(ui, "Uninstall…").clicked() {
                let purge = state.purge;
                let also = if purge { "\n\nYour history and settings are deleted too." } else { "\n\nYour history and settings are kept." };
                sh.ask(format!("Uninstall RigWarden from Program Files?\n\nShortcuts and the auto-start entry are removed. Windows will ask for permission.{also}"), "Uninstall", move |sh| {
                    sh.act("/api/uninstall", json!({"purge": purge}), |_| "RigWarden is being uninstalled".into());
                });
            }
            if installed {
                ui.checkbox(&mut state.purge, "Also delete my history and settings when uninstalling");
            }
        });
        ui.separator();
        if let Some(on) = option(ui, "Start with Windows", "Adds a RigWarden shortcut to your Windows Startup folder so it opens hidden in the tray when you sign in. Off by default; works for the portable copy too.", n["startup"] == true) {
            sh.act("/api/startup", json!({"enabled": on}), move |_| if on { "Will start with Windows".into() } else { "Will not start with Windows".into() });
        }
    });
}

fn data_folder(state: &mut State, ui: &mut Ui, sh: &mut Shell, info: &Value) {
    let p = pal(ui);
    widgets::card(ui, |ui| {
        widgets::title(ui, "Data folder", "Where RigWarden keeps history.db (memory history, events, devices) and config.json (limits, switches).");
        egui::Frame::new().fill(p.panel2).corner_radius(12).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(muted(ui, "Current location"));
            ui.add(egui::Label::new(bold(text(&info["data_dir"]), 13.0)).wrap());
            ui.label(muted(ui, format!("history.db {}", bytes(num(&info["db_size"])))));
        });
        let source = text(&info["data_source"]);
        if source == "arg" || source == "env" {
            let how = if source == "arg" { "--data option" } else { "RIGWARDEN_DATA variable" };
            ui.add(egui::Label::new(egui::RichText::new(format!("This copy was started with a fixed data folder ({how}), so it can’t be changed from here.")).color(p.warn)).wrap());
            return;
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.folder).hint_text(r"e.g. E:\RigWardenData").desired_width(ui.available_width() - 130.0).margin(egui::Margin::symmetric(10, 6)));
            if widgets::primary(ui, "Move here").clicked() {
                let path = state.folder.trim().to_string();
                if path.is_empty() {
                    sh.toast("Enter a folder path first");
                } else {
                    sh.ask(format!("Move RigWarden's data to:\n{path}\n\nRigWarden will restart."), "Move", move |sh| {
                        sh.act("/api/relocate", json!({"path": path}), |v| format!("Moved to {}. Restarting…", text(&v["dest"])));
                    });
                }
            }
        });
        ui.add(egui::Label::new(muted(ui, "Your history and settings are copied to the new folder (existing data there is never overwritten), then RigWarden restarts itself. The old files are left in place.")).wrap());
        if ui.button("Reset to default (next to the program)").clicked() {
            sh.ask("Use the default data folder (next to the program)? RigWarden will restart.", "Reset", |sh| {
                sh.act("/api/relocate", json!({"reset": true}), |_| "Restarting…".into());
            });
        }
    });
}

fn choice(ui: &mut Ui, sh: &mut Shell, field: &'static str, current: &str, options: &[(&str, &str)], width: f32) {
    let shown = options.iter().find(|o| o.0 == current).map_or(current, |o| o.1);
    egui::ComboBox::from_id_salt(field).width(width).selected_text(shown).show_ui(ui, |ui| {
        for (value, label) in options {
            if ui.selectable_label(*value == current, *label).clicked() && *value != current {
                // a new position, or a fixed bar, is shown off for a moment so it can be seen
                let preview = field == "side" || (field == "behavior" && *value == "fixed");
                sh.act("/api/minibar", json!({field: value, "preview": preview}), |_| String::new());
            }
        }
    });
}

fn stats_bar(state: &mut State, ui: &mut Ui, sh: &mut Shell, info: &Value) {
    widgets::card(ui, |ui| {
        widgets::title(ui, "Notch stats bar", "A one-line bar on the edge of your screen with live RAM, total CPU, GPU, download and upload speed and your biggest app. Click it to bring RigWarden back; right-click for a menu. It pulses red when memory is critical and flashes limiter actions.");
        ui.horizontal_wrapped(|ui| {
            let mode = text(&info["minibar"]).to_string();
            choice(ui, sh, "mode", &mode, &[("hidden", "Show whenever the window isn't on screen"), ("minimized", "Show only when the window is minimized"), ("desktop", "Show when I'm on the desktop"), ("always", "Always show"), ("off", "Off")], 260.0);
            let side = text(&info["notch_side"]).to_string();
            choice(ui, sh, "side", &side, &[("top", "Position: top"), ("bottom", "Position: bottom"), ("left", "Position: left"), ("right", "Position: right")], 140.0);
            let behavior = text(&info["notch_behavior"]).to_string();
            choice(ui, sh, "behavior", &behavior, &[("fixed", "Stay visible"), ("edge", "Pop out at the screen edge")], 200.0);
            if ui.button("Preview for 6 s").clicked() {
                sh.act("/api/minibar", json!({"preview": true}), |_| "Look at your screen's edge".into());
            }
        });
        ui.horizontal(|ui| {
            ui.label(muted(ui, "Opacity"));
            let mut value = state.opacity.unwrap_or(num(&info["notch_opacity"]).max(25.0) as u64);
            let slider = ui.add(egui::Slider::new(&mut value, 25..=100).step_by(5.0).show_value(false));
            ui.label(bold(format!("{value}%"), 13.0));
            if slider.dragged() {
                state.opacity = Some(value);
            } else if slider.changed() || slider.drag_stopped() {
                state.opacity = None;
                sh.act("/api/minibar", json!({"opacity": value, "preview": true}), |_| String::new());
            }
        });
    });
}

fn shortcuts(ui: &mut Ui, sh: &mut Shell) {
    let state = sh.get("/api/shortcuts", 5);
    widgets::card(ui, |ui| {
        widgets::title(ui, "Shortcuts & pinning", "Open RigWarden from the Start menu or desktop, or pin it to the taskbar.");
        for (place, title, about) in [("start", "Start menu", "Adds RigWarden to your apps list, so it shows up when you search Start."), ("desktop", "Desktop", "A RigWarden icon on your desktop.")] {
            let added = state[place] == true;
            ui.separator();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(bold(title, 14.0));
                    ui.label(muted(ui, about));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(if added { "Remove" } else { "Add" }).clicked() {
                        sh.act("/api/shortcut", json!({"where": place, "enabled": !added}), move |_| if added { "Shortcut removed".into() } else { "Shortcut added".into() });
                    }
                    if added && place == "start" && ui.button("Show").clicked() {
                        sh.act("/api/shortcut", json!({"where": "start", "reveal": true}), |_| String::new());
                    }
                    if added {
                        ui.label(muted(ui, "Added"));
                    }
                });
            });
        }
        ui.separator();
        ui.label(bold("Taskbar", 14.0));
        ui.add(egui::Label::new(muted(ui, "Windows doesn't allow apps to pin themselves. Add the Start menu shortcut, then press Start, type RigWarden, right-click it and choose Pin to taskbar.")).wrap());
        ui.label(muted(ui, "The shortcuts point to this exe. If you move RigWarden.exe, remove and add them again."));
    });
}

pub fn show(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    let info = sh.get("/api/info", 5);
    widgets::header(ui, "Settings", "Where RigWarden keeps its data, and the permissions it runs with.", |_| {});
    if info.is_null() {
        return;
    }
    install(state, ui, sh, &info);
    ui.columns(2, |columns| {
        data_folder(state, &mut columns[0], sh, &info);
        widgets::card(&mut columns[1], |ui| {
            widgets::title(ui, "Administrator access", "");
            let admin = info["admin"] == true;
            let p = pal(ui);
            ui.horizontal(|ui| {
                widgets::dot(ui, if admin { p.ok } else { p.muted });
                ui.label(if admin { "Running as administrator" } else { "Running with normal permissions" });
            });
            if !admin && widgets::primary(ui, "Restart as administrator").clicked() {
                sh.elevate();
            }
            ui.add(egui::Label::new(muted(ui, "Windows will show its permission prompt. Admin lets RigWarden trim, cap and end elevated and system processes, see more connections, and create network limits.")).wrap());
        });
    });
    widgets::card(ui, |ui| {
        let maximized = store::cfg()["window_maximized"].as_bool().unwrap_or(true);
        if let Some(on) = option(ui, "Open maximized", "Open the window maximized every time it starts or is reopened from the tray. Turn this off to use a normal-sized window.", maximized) {
            sh.act("/api/window", json!({"maximized": on}), move |_| if on { "The window will open maximized".into() } else { "The window will open at normal size".into() });
        }
    });
    stats_bar(state, ui, sh, &info);
    shortcuts(ui, sh);
    widgets::card(ui, |ui| {
        widgets::title(ui, "About", "");
        egui::Grid::new("about").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
            for (label, value) in [("Version", store::VERSION.to_string()), ("Program folder", text(&info["app_dir"]).to_string())] {
                ui.label(muted(ui, label));
                ui.add(egui::Label::new(value).wrap());
                ui.end_row();
            }
        });
        ui.add(egui::Label::new(muted(ui, "Only one copy of RigWarden runs at a time. Starting it again just brings the existing window to the front. A newer version replaces an older one that is still running.")).wrap());
    });
}
