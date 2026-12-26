//! Installs (what was added and removed) and Storage (what takes the space).
use eframe::egui::{self, Align, Color32, FontId, Layout, RichText, Sense, Ui};
use serde_json::{json, Value};

use super::widgets::{self, bold, bytes, col, ic, list, muted, num, pal, text, Key, Sort, Width};
use super::Shell;

pub struct State {
    kind: &'static str,
    filter: String,
    log: Sort,
    programs: Sort,
    /// Id of the activity row shown beside the page.
    open: Option<i64>,
    typed: String,
    path: Vec<String>,
    scan: f64,
}

impl Default for State {
    fn default() -> State {
        State { kind: "", filter: String::new(), log: widgets::sort_by("when", true), programs: widgets::sort_by("date", true), open: None, typed: String::new(), path: Vec::new(), scan: 0.0 }
    }
}

fn kind_name(kind: &str) -> &str {
    match kind {
        "installed" => "Installed",
        "updated" => "Updated",
        "uninstalled" => "Removed",
        "installer" => "Installer ran",
        other => other,
    }
}

/// The program's own icon over a lettered square, for those that have none.
fn avatar(ui: &mut Ui, sh: &mut Shell, name: &str, id: &str) {
    let at = ui.cursor().min;
    let square = egui::Rect::from_min_size(egui::pos2(at.x, ui.max_rect().center().y - 12.0), egui::vec2(24.0, 24.0));
    let key = format!("program:{id}");
    if !sh.has_icon(&key) {
        ui.painter().rect_filled(square, 7.0, widgets::tint(widgets::name_color(name), 0.75));
        let letter: String = name.trim().chars().next().unwrap_or('?').to_uppercase().collect();
        ui.painter().text(square.center(), egui::Align2::CENTER_CENTER, letter, FontId::proportional(12.0), Color32::WHITE);
    }
    if id.is_empty() {
        ui.allocate_exact_size(egui::vec2(24.0, 24.0), Sense::hover());
    } else {
        sh.icon(ui, &key, 24.0);
    }
}

pub fn installs(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    let p = pal(ui);
    let mut on = false;
    widgets::header(ui, "Installs", "Watches software being installed, updated and removed: what changed, when, and what an uninstall left behind. Nothing runs while this is off, and nothing is ever deleted.",
        |ui| on = super::module_switch(ui, sh, "installs"));
    if !on {
        widgets::empty(ui, "Turn the switch on to start watching. RigWarden reads Windows' list of installed programs every few seconds, notices installers while they run, and records what each install adds.");
        return;
    }
    let d = sh.get("/api/installs", 3);
    if d.is_null() {
        widgets::empty(ui, "Reading the installed programs…");
        return;
    }
    let installing: Vec<&str> = list(&d["installing"]).iter().map(text).collect();
    if !installing.is_empty() {
        widgets::banner(ui, p.warn, "An installer is running", &format!("{}: RigWarden is recording what it changes.", installing.join(", ")), |_| {});
    }
    let week = crate::win::now() - 7.0 * 86400.0;
    let since = |kind: &str| list(&d["log"]).iter().filter(|r| r["kind"] == kind && num(&r["ts"]) > week).count().to_string();
    let monitor = if d["primed"] == true { format!("Watching · {}", widgets::hour_minute(num(&d["scanned"]))) } else { "Taking the first inventory…".to_string() };
    widgets::stats(ui, &[("Installed programs", list(&d["programs"]).len().to_string()), ("Added in the last 7 days", since("installed")), ("Removed in the last 7 days", since("uninstalled")), ("Monitor", monitor)]);

    widgets::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_max_width(ui.available_width() - 180.0);
                widgets::title(ui, "Activity", "Installs, updates and removals seen while the monitor was on. Open Details for what an install added or what an uninstall left behind.");
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let chosen = if state.kind.is_empty() { "All events" } else { kind_name(state.kind) };
                egui::ComboBox::from_id_salt("ev").selected_text(chosen).show_ui(ui, |ui| {
                    for kind in ["", "installed", "updated", "uninstalled", "installer"] {
                        ui.selectable_value(&mut state.kind, kind, if kind.is_empty() { "All events" } else { kind_name(kind) });
                    }
                });
            });
        });
        let rows: Vec<&Value> = list(&d["log"]).iter().filter(|r| state.kind.is_empty() || r["kind"] == state.kind).take(150).collect();
        let columns = [
            col("when", "When", Width::Px(130.0)),
            col("ev", "Event", Width::Px(120.0)),
            col("name", "Program", Width::Flex(1.0)).fixed(),
            col("ver", "Version", Width::Px(160.0)),
            col("pub", "Publisher", Width::Px(160.0)).off(),
            col("info", "Details", Width::Px(130.0)).right().fixed().unsorted(),
        ];
        widgets::table(ui, "instlog", &columns, &rows, &mut state.log, 40.0, "Nothing yet: install or remove a program and it shows up here.",
            |r, id| match id {
                "when" => Key::Num(num(&r["ts"])),
                "ev" => Key::Text(text(&r["kind"]).into()),
                "ver" => Key::Text(text(&r["version"]).into()),
                "pub" => Key::Text(text(&r["publisher"]).to_lowercase()),
                _ => Key::Text(text(&r["name"]).to_lowercase()),
            },
            |ui, r, id, _| match id {
                "when" => {
                    ui.label(muted(ui, widgets::day_time(num(&r["ts"]))));
                }
                "ev" => {
                    let color = match text(&r["kind"]) {
                        "installed" => p.ok,
                        "updated" => p.accent,
                        "uninstalled" => p.bad,
                        _ => p.warn,
                    };
                    widgets::badge(ui, kind_name(text(&r["kind"])), color);
                }
                "name" => {
                    avatar(ui, sh, text(&r["name"]), text(&r["pid"]));
                    ui.add(egui::Label::new(bold(text(&r["name"]), 14.0)).truncate());
                }
                "ver" => {
                    let old = text(&r["detail"]["old_version"]);
                    let version = text(&r["version"]);
                    let shown = if old.is_empty() { version.to_string() } else { format!("{version} (was {old})") };
                    ui.add(egui::Label::new(if shown.is_empty() { "–" } else { &shown }).truncate());
                }
                "pub" => {
                    ui.add(egui::Label::new(text(&r["publisher"])).truncate());
                }
                _ => {
                    let found = if r["kind"] == "uninstalled" {
                        let n = list(&r["detail"]["leftovers"]).len();
                        if n > 0 { format!("{n} leftover{}", if n > 1 { "s" } else { "" }) } else { "Leftovers…".into() }
                    } else {
                        let n: usize = r["detail"]["footprint"].as_object().into_iter().flatten().map(|(_, v)| list(v).len()).sum();
                        if n > 0 { format!("{n} change{}", if n > 1 { "s" } else { "" }) } else { "Details".into() }
                    };
                    if ui.button(found).clicked() {
                        state.open = r["id"].as_i64();
                    }
                }
            });
    });

    widgets::card(ui, |ui| {
        let needle = state.filter.trim().to_lowercase();
        let rows: Vec<&Value> = list(&d["programs"]).iter().filter(|r| needle.is_empty() || format!("{} {}", text(&r["name"]), text(&r["publisher"])).to_lowercase().contains(&needle)).collect();
        ui.horizontal(|ui| {
            ui.label(bold("Installed programs", 16.0));
            ui.add(egui::TextEdit::singleline(&mut state.filter).hint_text("Filter programs…").desired_width(260.0).margin(egui::Margin::symmetric(10, 6)));
            ui.label(muted(ui, format!("{} of {} shown", rows.len(), list(&d["programs"]).len())));
        });
        let columns = [
            col("name", "Program", Width::Flex(1.4)).fixed(),
            col("pub", "Publisher", Width::Flex(1.0)),
            col("ver", "Version", Width::Px(130.0)),
            col("date", "Installed", Width::Px(110.0)),
            col("size", "Size", Width::Px(96.0)).right(),
            col("loc", "Location", Width::Flex(1.0)).off(),
            col("act", "Actions", Width::Px(220.0)).right().fixed().unsorted(),
        ];
        widgets::table(ui, "instprogs", &columns, &rows, &mut state.programs, 40.0, "No programs found",
            |r, id| match id {
                "pub" => Key::Text(text(&r["publisher"]).to_lowercase()),
                "ver" => Key::Text(text(&r["version"]).into()),
                "date" => Key::Num(num(&r["ts"])),
                "size" => Key::Num(num(&r["size"])),
                "loc" => Key::Text(text(&r["location"]).to_lowercase()),
                _ => Key::Text(text(&r["name"]).to_lowercase()),
            },
            |ui, r, id, _| match id {
                "name" => {
                    avatar(ui, sh, text(&r["name"]), text(&r["id"]));
                    if r["recent"] == true {
                        widgets::badge(ui, "NEW", p.warn);
                    }
                    ui.add(egui::Label::new(bold(text(&r["name"]), 14.0)).truncate());
                }
                "pub" => {
                    ui.add(egui::Label::new(text(&r["publisher"])).truncate());
                }
                "ver" => {
                    ui.add(egui::Label::new(text(&r["version"])).truncate());
                }
                "date" => {
                    ui.label(widgets::day(num(&r["ts"])));
                }
                "size" => {
                    if num(&r["size"]) > 0.0 {
                        ui.label(bytes(num(&r["size"])));
                    } else {
                        ui.label(muted(ui, "–"));
                    }
                }
                "loc" => {
                    let location = text(&r["location"]);
                    ui.add(egui::Label::new(location).truncate()).on_hover_text(location);
                }
                _ => {
                    if r["can_uninstall"] == true && widgets::danger(ui, "Uninstall…").clicked() {
                        let (id, name) = (text(&r["id"]).to_string(), text(&r["name"]).to_string());
                        let question = format!("Uninstall {name}?\n\nThis starts the program's own uninstaller (the same one Windows' Apps & features uses). RigWarden will list any leftovers once it is gone.");
                        sh.ask(question, "Uninstall", move |sh| sh.act("/api/installs/uninstall", json!({"id": id}), |_| "Uninstaller started".into()));
                    }
                    let location = text(&r["location"]);
                    if !location.is_empty() && ui.button("Open folder").clicked() {
                        sh.act("/api/installs/open", json!({"path": location}), |_| String::new());
                    }
                }
            });
    });
}

fn section(ui: &mut Ui, sh: &mut Shell, title: &str, items: &[&Value], openable: bool) {
    if items.is_empty() {
        return;
    }
    ui.add_space(8.0);
    ui.label(bold(format!("{} ({})", title.to_uppercase(), items.len()), 12.0));
    for item in items {
        let path = if item.is_string() { text(item) } else { text(&item["path"]) };
        let shown = if path.is_empty() { text(&item["detail"]) } else { path };
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if openable && path.len() > 2 && path.as_bytes()[1] == b':' && ui.button("Open").clicked() {
                    sh.act("/api/installs/open", json!({"path": path}), |_| String::new());
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(RichText::new(shown).size(13.0)).wrap()));
            });
        });
        ui.separator();
    }
}

/// What one install added, or what an uninstall left behind.
pub fn side_panel(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    let Some(id) = state.open else { return };
    let p = pal(ui);
    let d = sh.get("/api/installs", 3);
    let Some(r) = list(&d["log"]).iter().find(|r| r["id"].as_i64() == Some(id)) else { return };
    let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
    widgets::drawer(&sh.ctx.clone(), 540.0, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close |= ui.button(widgets::with_icon(ic::CLOSE, "Close", p.text)).clicked();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(bold(text(&r["name"]), 20.0)).truncate()));
            });
        });
        let about: Vec<String> = [kind_name(text(&r["kind"])).to_string(), widgets::day_time(num(&r["ts"])), text(&r["version"]).to_string(), text(&r["publisher"]).to_string()].into_iter().filter(|s| !s.is_empty()).collect();
        ui.label(muted(ui, about.join(" · ")));
        egui::ScrollArea::vertical().id_salt("footprint").auto_shrink(false).show(ui, |ui| {
            let detail = &r["detail"];
            if r["kind"] == "uninstalled" {
                let left = list(&detail["leftovers"]);
                let summary = if !left.is_empty() {
                    "Things that may still be on this PC after the uninstall. RigWarden never deletes them: review and remove what you don't need."
                } else if detail["leftovers"].is_array() {
                    "No leftovers found: the uninstall looks clean."
                } else {
                    "Checking for leftovers… (it runs about 20 seconds after the removal)"
                };
                ui.label(muted(ui, summary));
                for (kind, title) in [("folder", "Folders"), ("startup", "Auto-start entries"), ("shortcut", "Shortcuts"), ("registry", "Registry keys")] {
                    let items: Vec<&Value> = left.iter().filter(|x| x["kind"] == kind).collect();
                    section(ui, sh, title, &items, kind == "folder");
                }
            } else {
                let installers: Vec<&str> = list(&detail["installer"]).iter().map(text).collect();
                if !installers.is_empty() {
                    ui.label(muted(ui, format!("Installer: {}", installers.join(", "))));
                }
                let footprint = &detail["footprint"];
                let n: usize = footprint.as_object().into_iter().flatten().map(|(_, v)| list(v).len()).sum();
                let summary = if n > 0 {
                    if detail["approximate"] == true {
                        "What appeared on this PC while it was installing (approximate: it was installed without a visible installer, so this compares with a snapshot from a few minutes earlier and may include unrelated changes):"
                    } else {
                        "What appeared on this PC while it was installing:"
                    }
                } else if r["kind"] != "installed" {
                    "Nothing recorded."
                } else if footprint.is_object() {
                    "No new folders, auto-start entries, services or tasks were detected."
                } else {
                    "Collecting the footprint… check again in a moment."
                };
                ui.label(muted(ui, summary));
                for (key, title) in [("folders", "Folders"), ("startup", "Auto-start entries"), ("services", "Services"), ("tasks", "Scheduled tasks"), ("shortcuts", "Start menu shortcuts"), ("registry", "Registry keys")] {
                    let items: Vec<&Value> = list(&footprint[key]).iter().collect();
                    section(ui, sh, title, &items, key == "folders");
                }
            }
        });
    });
    if close {
        state.open = None;
    }
}

// ---------------------------------------------------------------- storage
fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b == b'.' { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn size_row(ui: &mut Ui, label: impl Into<egui::WidgetText>, size: f64, total: f64, files: Option<f64>, color: Color32, reveal: bool) -> (bool, bool) {
    let width = ui.available_width();
    let (row, response) = ui.allocate_exact_size(egui::vec2(width, 40.0), Sense::click());
    let p = pal(ui);
    if response.hovered() {
        ui.painter().rect_filled(row, 6.0, widgets::tint(p.panel2, 0.7));
    }
    let mut shown = false;
    let cell = |ui: &mut Ui, from: f32, wide: f32, salt: &str| {
        let rect = egui::Rect::from_min_size(egui::pos2(row.left() + from, row.top()), egui::vec2(wide, row.height())).shrink2(egui::vec2(8.0, 0.0));
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt((salt, row.top() as i64)).max_rect(rect).layout(Layout::left_to_right(Align::Center)));
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        child
    };
    let name_width = (width - 300.0 - 100.0 - 90.0).max(160.0);
    cell(ui, 0.0, name_width, "n").add(egui::Label::new(label).truncate().selectable(false));
    let mut bars = cell(ui, name_width, 300.0, "s");
    bars.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.add_space(3.0);
        ui.label(format!("{}   {:.1}%", bytes(size), size / total * 100.0));
        widgets::bar(ui, size / total, color, 280.0);
    });
    if let Some(files) = files {
        cell(ui, name_width + 300.0, 100.0, "f").label(muted(ui, format!("{files} files")));
    }
    if reveal {
        shown = cell(ui, width - 90.0, 90.0, "b").button("Show").clicked();
    }
    ui.painter().hline(row.x_range(), row.bottom(), egui::Stroke::new(1.0, widgets::tint(p.line, 0.6)));
    (response.clicked(), shown)
}

pub fn storage(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    let p = pal(ui);
    let mut on = false;
    widgets::header(ui, "Storage", "Scan a drive or folder to see what takes the most space. Read-only: nothing is ever deleted.", |ui| on = super::module_switch(ui, sh, "storage"));
    if !on {
        widgets::empty(ui, "Turn the switch on to enable disk scanning. Scanning reads file sizes only and runs when you press Scan.");
        return;
    }
    let drives = sh.get("/api/storage/drives", 30);
    for row in list(&drives).chunks(4) {
        ui.columns(4, |columns| {
            for (ui, drive) in columns.iter_mut().zip(row) {
                let (used, total) = (num(&drive["used"]), num(&drive["total"]).max(1.0));
                widgets::card(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        ui.label(bold(text(&drive["path"]), 14.0));
                        ui.label(muted(ui, text(&drive["fs"])));
                    });
                    ui.label(muted(ui, format!("{} used of {}", bytes(used), bytes(total))));
                    ui.label(muted(ui, format!("{} free", bytes(num(&drive["free"])))));
                    widgets::bar(ui, used / total, if used / total > 0.9 { p.bad } else { p.accent }, ui.available_width());
                });
            }
        });
    }

    let status = sh.get("/api/storage/status", 1);
    let running = status["running"] == true;
    widgets::card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("drive").width(140.0).selected_text("Pick a drive…").show_ui(ui, |ui| {
                for drive in list(&drives) {
                    if ui.selectable_label(false, text(&drive["path"])).clicked() {
                        state.typed = text(&drive["path"]).to_string();
                    }
                }
            });
            let field = ui.add(egui::TextEdit::singleline(&mut state.typed).hint_text(r"…or type a folder, e.g. C:\Users\you\Downloads").desired_width(360.0).margin(egui::Margin::symmetric(10, 6)));
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if running {
                if ui.button("Cancel").clicked() {
                    sh.act("/api/storage/cancel", json!({}), |_| "Cancelling…".into());
                }
            } else if widgets::primary(ui, "Scan").clicked() || entered {
                if state.typed.trim().is_empty() {
                    sh.toast("Pick a drive or type a folder");
                } else {
                    sh.act("/api/storage/scan", json!({"root": state.typed.trim()}), |_| String::new());
                }
            }
        });
        let (root, files, total) = (text(&status["root"]), num(&status["files"]), bytes(num(&status["bytes"])));
        if running {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Scanning {root}: {files} files · {total} · {} folders", num(&status["dirs"])));
            });
            ui.add(egui::Label::new(muted(ui, text(&status["current"]))).truncate());
            sh.ctx.request_repaint_after(super::SECOND);
        } else if status["has_result"] == true {
            let errors = num(&status["errors"]);
            let skipped = if errors > 0.0 { format!(" · {errors} items skipped (no access)") } else { String::new() };
            ui.label(format!("Scanned {root}: {files} files, {total} in {:.0}s{skipped}", num(&status["finished"]) - num(&status["started"])));
        }
    });

    if status["has_result"] != true || running {
        return;
    }
    let finished = num(&status["finished"]);
    if finished != state.scan {
        state.scan = finished;
        state.path.clear();
    }
    // the scan's time is part of the address, so a new scan is never answered from the old one
    let stamp = finished as u64;
    let node = sh.get(&format!("/api/storage/node?p={}&t={stamp}", encode(&state.path.join("|"))), 3600);
    let summary = sh.get(&format!("/api/storage/summary?t={stamp}"), 3600);
    let root = text(&status["root"]).to_string();
    let full = |parts: &[String]| if parts.is_empty() { root.clone() } else { format!("{}\\{}", root.trim_end_matches('\\'), parts.join("\\")) };
    let total = num(&node["s"]).max(1.0);
    let mut go: Option<Vec<String>> = None;
    widgets::card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            if ui.link(&root).clicked() {
                go = Some(Vec::new());
            }
            for (i, part) in state.path.iter().enumerate() {
                ui.label(muted(ui, "›"));
                if ui.link(part).clicked() {
                    go = Some(state.path[..=i].to_vec());
                }
            }
            ui.label(muted(ui, format!("·  {} total, {} files", bytes(num(&node["s"])), num(&node["f"]))));
        });
        for (i, child) in list(&node["c"]).iter().enumerate() {
            let name = text(&child["n"]);
            let label = widgets::with_icon(ic::FOLDER, name, p.text);
            let (clicked, show) = size_row(ui, label, num(&child["s"]), total, Some(num(&child["f"])), widgets::series(i), true);
            if show {
                let mut parts = state.path.clone();
                parts.push(name.to_string());
                sh.act("/api/reveal", json!({"path": full(&parts)}), |_| String::new());
            } else if clicked && child["has"] == true {
                let mut parts = state.path.clone();
                parts.push(name.to_string());
                go = Some(parts);
            }
        }
        for (field, label) in [("fb", "Files directly in this folder"), ("sm", "Many small folders (< 1 MB each)")] {
            if num(&node[field]) > 0.0 {
                size_row(ui, muted(ui, label), num(&node[field]), total, None, p.muted, false);
            }
        }
    });
    if let Some(path) = go {
        state.path = path;
    }

    ui.columns(2, |columns| {
        widgets::card(&mut columns[0], |ui| {
            widgets::title(ui, "Largest files", "Across the whole scan");
            for file in list(&summary["top"]).iter().take(25) {
                let path = text(&file["path"]);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Show").clicked() {
                            sh.act("/api/reveal", json!({"path": path}), |_| String::new());
                        }
                        ui.label(bytes(num(&file["size"])));
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(path).truncate()).on_hover_text(path));
                    });
                });
            }
        });
        widgets::card(&mut columns[1], |ui| {
            widgets::title(ui, "By file type", "Whole scan");
            let most = list(&summary["types"]).first().map_or(1.0, |t| num(&t["bytes"]).max(1.0));
            for (i, kind) in list(&summary["types"]).iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(bold(text(&kind["ext"]), 14.0));
                    ui.label(muted(ui, format!("{} files", num(&kind["count"]))));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(bytes(num(&kind["bytes"]))));
                });
                widgets::bar(ui, num(&kind["bytes"]) / most, widgets::series(i), ui.available_width());
            }
        });
    });
}
