//! Settings, in four tabs: Features, General, Stats bar, Install & data.
use eframe::egui::{self, Align, Layout, Ui};
use serde_json::{json, Value};

use super::widgets::{self, bold, bytes, glyph, ic, muted, num, pal, text};
use super::{Page, Shell};
use crate::store;

#[derive(Clone, Copy, PartialEq, Default)]
enum Tab {
    #[default]
    Features,
    General,
    Bar,
    Install,
}

pub struct State {
    tab: Tab,
    desktop: bool,
    startup: bool,
    purge: bool,
    folder: String,
    opacity: Option<u64>,
}

impl Default for State {
    fn default() -> State {
        State { tab: Tab::Features, desktop: true, startup: false, purge: false, folder: String::new(), opacity: None }
    }
}

/// A part of the program that can be switched off.
pub struct Feature {
    pub name: &'static str,
    page: Page,
    title: &'static str,
    icon: char,
    about: &'static str,
}

const FEATURES: [Feature; 6] = [
    Feature { name: "limiter", page: Page::Limiter, title: "Limiter", icon: ic::LIMITER, about: "Acts on your memory limits and trims automatically when RAM is nearly full. Turning it off lifts hard caps and keeps your rules." },
    Feature { name: "network", page: Page::Network, title: "Network", icon: ic::NETWORK, about: "Shows which apps use the internet and which devices are on your network. Looks for devices every 2 minutes while on." },
    Feature { name: "gpu", page: Page::Gpu, title: "GPU", icon: ic::GPU, about: "Measures how much each app uses your graphics cards, about once a second. Off also removes GPU use from the stats bar." },
    Feature { name: "health", page: Page::Health, title: "Health", icon: ic::HEALTH, about: "Checks drives, processor, graphics and battery when you open its page, and runs load tests." },
    Feature { name: "installs", page: Page::Installs, title: "Installs", icon: ic::INSTALLS, about: "Watches for newly installed programs and records what each one adds." },
    Feature { name: "storage", page: Page::Storage, title: "Storage", icon: ic::STORAGE, about: "Finds what takes up space on your drives. It only scans when you press Scan." },
];

pub fn feature_of(page: Page) -> Option<&'static Feature> {
    FEATURES.iter().find(|f| f.page == page)
}

/// Switch a feature on or off, asking first when that would leave network limits out of reach.
pub fn set_feature(sh: &mut Shell, name: &'static str, on: bool) {
    let title = FEATURES.iter().find(|f| f.name == name).map_or(name, |f| f.title);
    let send = move |sh: &mut Shell| {
        sh.act("/api/module", json!({"name": name, "enabled": on}), move |_| format!("{title} is {}", if on { "on" } else { "off" }));
    };
    let limits = store::cfg()["netrules"].as_array().map_or(0, Vec::len);
    if name == "network" && !on && limits > 0 {
        sh.ask(format!("Turn off Network?\n\nThe {limits} block(s) and speed limit(s) you set stay in effect, and you can’t remove them while Network is off."), "Turn off", send);
    } else {
        send(sh);
    }
}

/// What a switched-off page shows instead of its content.
pub fn turned_off(ui: &mut Ui, sh: &mut Shell, f: &Feature) {
    widgets::header(ui, f.title, f.about, |_| {});
    widgets::card(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(16.0);
            ui.label(bold(format!("{} is turned off", f.title), 16.0));
            ui.label(muted(ui, "You can also switch it on in Settings, under Features."));
            if widgets::primary(ui, "Turn on").clicked() {
                set_feature(sh, f.name, true);
            }
            ui.add_space(16.0);
        });
    });
}

/// A title and explanation with a control at the right, which gets `room` pixels.
fn row(ui: &mut Ui, icon: Option<char>, title: &str, about: &str, room: f32, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        if let Some(icon) = icon {
            let color = pal(ui).accent;
            ui.label(glyph(icon, 20.0).color(color));
            ui.add_space(4.0);
        }
        ui.vertical(|ui| {
            ui.set_max_width((ui.available_width() - room).max(200.0));
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(bold(title, 14.0));
            ui.add(egui::Label::new(muted(ui, about)).wrap());
        });
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
}

/// A row with a switch; returns the new state when it was clicked.
fn option(ui: &mut Ui, icon: Option<char>, title: &str, about: &str, mut on: bool) -> Option<bool> {
    let mut changed = None;
    row(ui, icon, title, about, 90.0, |ui| {
        if widgets::switch(ui, &mut on, title).changed() {
            changed = Some(on);
        }
        ui.label(muted(ui, if on { "On" } else { "Off" }));
    });
    changed
}

fn show_bar(sh: &mut Shell, on: bool) {
    sh.act("/api/minibar", json!({"mode": if on { "hidden" } else { "off" }, "preview": on}), move |_| format!("Stats bar is {}", if on { "on" } else { "off" }));
}

fn features(ui: &mut Ui, sh: &mut Shell, info: &Value) {
    widgets::card(ui, |ui| {
        widgets::title(ui, "Features", "Switch off what you don’t use. A feature that is off stops working in the background and is marked Off in the menu.");
        for f in &FEATURES {
            ui.separator();
            if let Some(on) = option(ui, Some(f.icon), f.title, f.about, store::module_on(f.name)) {
                set_feature(sh, f.name, on);
            }
        }
        ui.separator();
        let bar = text(&info["minibar"]) != "off";
        if let Some(on) = option(ui, Some(ic::MEMORY), "Stats bar", "The thin bar at the edge of your screen with live usage. Choose where and when it appears on the Stats bar tab.", bar) {
            show_bar(sh, on);
        }
    });
    ui.label(muted(ui, "Memory monitoring, Events and Settings are always on."));
}

fn general(ui: &mut Ui, sh: &mut Shell, info: &Value) {
    widgets::card(ui, |ui| {
        widgets::title(ui, "Start and window", "");
        if let Some(on) = option(ui, None, "Start with Windows", "Opens hidden in the tray when you sign in.", info["install"]["startup"] == true) {
            sh.act("/api/startup", json!({"enabled": on}), move |_| if on { "Will start with Windows".into() } else { "Will not start with Windows".into() });
        }
        ui.separator();
        let maximized = store::cfg()["window_maximized"].as_bool().unwrap_or(true);
        if let Some(on) = option(ui, None, "Open maximized", "The window fills the screen each time it opens.", maximized) {
            sh.act("/api/window", json!({"maximized": on}), move |_| if on { "The window will open maximized".into() } else { "The window will open at normal size".into() });
        }
        ui.separator();
        ui.label(muted(ui, "Closing the window keeps RigWarden running in the tray. Use Quit in the menu to stop it."));
    });
    widgets::card(ui, |ui| {
        let admin = info["admin"] == true;
        let about = if admin {
            "RigWarden has administrator rights."
        } else {
            "Needed to trim, cap or end system programs, see per-app network speed and limit or block apps. Windows will ask for permission."
        };
        row(ui, None, "Administrator access", about, 220.0, |ui| {
            if admin {
                let p = pal(ui);
                ui.label("On");
                widgets::dot(ui, p.ok);
            } else if widgets::primary(ui, "Restart as administrator").clicked() {
                sh.elevate();
            }
        });
    });
}

fn about(ui: &mut Ui, info: &Value) {
    widgets::card(ui, |ui| {
        widgets::title(ui, "About", "");
        egui::Grid::new("about").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
            for (label, value) in [("Version", store::VERSION.to_string()), ("Program folder", text(&info["app_dir"]).to_string())] {
                ui.label(muted(ui, label));
                ui.add(egui::Label::new(value).wrap());
                ui.end_row();
            }
        });
    });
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
        let mode = text(&info["minibar"]).to_string();
        let on = mode != "off";
        if let Some(on) = option(ui, None, "Show the stats bar", "A thin bar at the edge of your screen with live memory, processor, graphics and network use, and your biggest app.", on) {
            show_bar(sh, on);
        }
        if !on {
            return;
        }
        ui.separator();
        egui::Grid::new("bar").num_columns(2).spacing([24.0, 12.0]).show(ui, |ui| {
            ui.label("When to show it");
            choice(ui, sh, "mode", &mode, &[("hidden", "Whenever the window isn’t on screen"), ("minimized", "Only when the window is minimized"), ("desktop", "When I’m on the desktop"), ("always", "Always")], 280.0);
            ui.end_row();
            ui.label("Position");
            let side = text(&info["notch_side"]).to_string();
            choice(ui, sh, "side", &side, &[("top", "Top"), ("bottom", "Bottom"), ("left", "Left"), ("right", "Right")], 280.0);
            ui.end_row();
            ui.label("Style");
            let behavior = text(&info["notch_behavior"]).to_string();
            choice(ui, sh, "behavior", &behavior, &[("fixed", "Stays visible"), ("edge", "Pops out when the mouse reaches the edge")], 280.0);
            ui.end_row();
            ui.label("Opacity");
            ui.horizontal(|ui| {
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
            ui.end_row();
        });
        if ui.button("Preview for 6 seconds").clicked() {
            sh.act("/api/minibar", json!({"preview": true}), |_| "Look at your screen’s edge".into());
        }
        ui.label(muted(ui, "Click the bar to open RigWarden; right-click it for a menu. It pulses red when memory is nearly full."));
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
    widgets::header(ui, "Settings", "Choose what RigWarden does and how it behaves.", |_| {});
    if std::mem::take(&mut sh.open_install) {
        state.tab = Tab::Install;
    }
    widgets::tabs(ui, &mut state.tab, &[(Tab::Features, "Features"), (Tab::General, "General"), (Tab::Bar, "Stats bar"), (Tab::Install, "Install & data")]);
    if info.is_null() {
        return;
    }
    // a narrower column keeps each switch near the words it belongs to
    ui.set_max_width(ui.available_width().min(960.0));
    match state.tab {
        Tab::Features => features(ui, sh, &info),
        Tab::General => general(ui, sh, &info),
        Tab::Bar => stats_bar(state, ui, sh, &info),
        Tab::Install => {
            install(state, ui, sh, &info);
            data_folder(state, ui, sh, &info);
            shortcuts(ui, sh);
            about(ui, &info);
        }
    }
}
