//! Health: a verdict per part, the limits behind it, and the load tests.
use std::sync::Arc;

use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke, Ui};
use serde_json::{json, Value};

use super::widgets::{self, bold, ic, list, muted, num, pal, text, Pal};
use super::Shell;

#[derive(Default)]
pub struct State {
    was_running: bool,
}

/// Keep an eye on a running load test from every page (it stops itself when nobody is watching),
/// and when it ends, say so and check the PC again.
pub fn watch(state: &mut State, sh: &mut Shell) -> Arc<Value> {
    let test = sh.get("/api/health/test", 2);
    let running = test["running"] == true;
    if state.was_running && !running {
        let last = text(&test["last"]);
        sh.toast(if last.is_empty() { "Test finished" } else { last });
        sh.data.again("/api/health");
    }
    state.was_running = running;
    test
}

fn status_color(p: &Pal, status: &str) -> Color32 {
    match status {
        "good" => p.ok,
        "warn" => p.warn,
        "bad" => p.bad,
        _ => p.muted,
    }
}

fn status_name(status: &str) -> &'static str {
    match status {
        "good" => "Good",
        "warn" => "Warning",
        "bad" => "Problem",
        _ => "Can’t measure",
    }
}

fn kind_icon(kind: &str) -> char {
    match kind {
        "cpu" => ic::CPU,
        "gpu" => ic::GPU,
        "disk" => ic::STORAGE,
        "battery" => ic::BATTERY,
        _ => ic::LOG,
    }
}

const PARTS: [(&str, &str, &str); 6] = [
    ("Drives", "The health data each drive reports about itself (SMART or NVMe log, the same source CrystalDiskInfo reads): bad sectors or data errors, wear, temperature. Also free space and Windows’ drive error log.", "No surface scan: sectors are not read one by one. Drives connected by USB show no SMART counters."),
    ("Processor", "Temperature (needs the sensor driver and administrator rights), speed against base clock, Windows’ hardware error log. Load test: every core busy and each result checked.", "A passed test does not prove an overclock is stable."),
    ("Graphics", "Temperature if the card reports it, heat slowdown (NVIDIA), driver resets. Load test: wrong results or a card that resets.", "Video memory is not tested on its own."),
    ("Battery", "Capacity left compared with new.", "Charger and charging circuit."),
    ("Memory (RAM)", "Nothing.", "Use Windows Memory Diagnostic: press Start, type its name and run it. It restarts the PC."),
    ("Other parts", "Nothing.", "Power supply, fans, motherboard, ports."),
];

pub fn show(state: &mut State, ui: &mut Ui, sh: &mut Shell, test: &Value) {
    let p = pal(ui);
    let report = sh.data.get(&sh.ctx, "/api/health", std::time::Duration::from_secs(86_400 * 365));
    let checking = sh.data.waiting("/api/health");
    let running = state.was_running;
    widgets::header(ui, "Health", "Processor, graphics, storage and battery: what is fine, what is not, what it should be and what to do.", |ui| {
        if ui.add_enabled_ui(!checking, |ui| widgets::primary(ui, if checking { "Checking…" } else { "Re-check" })).inner.clicked() {
            sh.data.again("/api/health");
        }
        if num(&report["checked"]) > 0.0 {
            ui.label(muted(ui, format!("Checked {}", widgets::clock(num(&report["checked"])))));
        }
    });

    if checking {
        let progress = sh.data.get(&sh.ctx, "/api/health/progress", std::time::Duration::from_millis(400));
        widgets::card(ui, |ui| {
            ui.label(bold("Checking this PC…", 16.0));
            let step = text(&progress["step"]);
            ui.label(muted(ui, if step.is_empty() { "Starting…" } else { step }));
            ui.add(egui::ProgressBar::new(num(&progress["done"]) as f32).show_percentage().desired_height(8.0));
        });
        sh.ctx.request_repaint_after(std::time::Duration::from_millis(400));
    } else if !sh.data.error("/api/health").is_empty() {
        widgets::banner(ui, p.bad, "The health check failed", sh.data.error("/api/health"), |_| {});
    }

    if running {
        test_panel(ui, sh, test);
    }
    let cards = list(&report["cards"]);
    if !checking && !cards.is_empty() {
        overall(ui, cards);
    }
    how_it_decides(ui);
    for (name, kinds, columns) in [("Processor and graphics", &["cpu", "gpu"][..], 2), ("Storage", &["disk"][..], 2), ("Battery", &["battery"][..], 2), ("Windows log", &["log"][..], 1)] {
        let mut group: Vec<&Value> = cards.iter().filter(|c| kinds.contains(&text(&c["kind"]))).collect();
        if group.is_empty() {
            continue;
        }
        group.sort_by_key(|c| kinds.iter().position(|k| c["kind"] == *k));
        ui.label(bold(name.to_uppercase(), 13.0).color(p.muted));
        for (row, pair) in group.chunks(columns).enumerate() {
            ui.columns(columns, |cols| {
                for (i, card) in pair.iter().enumerate() {
                    ui_card(&mut cols[i], sh, card, &report, running, (row, i));
                }
            });
        }
    }
}

fn overall(ui: &mut Ui, cards: &[Value]) {
    let p = pal(ui);
    let hardware: Vec<&Value> = cards.iter().filter(|c| c["kind"] != "log").collect();
    let count = |status: &str| hardware.iter().filter(|c| c["status"] == status).count();
    let (bad, warn, unknown, good) = (count("bad"), count("warn"), count("unknown"), count("good"));
    let state = if bad > 0 { "bad" } else if warn > 0 { "warn" } else if good > 0 { "good" } else { "unknown" };
    let title = if bad > 0 {
        format!("{bad} problem{} found", if bad > 1 { "s" } else { "" })
    } else if warn > 0 {
        format!("{warn} part{} attention", if warn > 1 { "s need" } else { " needs" })
    } else {
        "Your hardware looks fine".to_string()
    };
    let notes = cards.len() - hardware.len();
    let mut sub = Vec::new();
    if unknown > 0 {
        sub.push(format!("{unknown} not fully checked yet"));
    }
    if notes > 0 {
        sub.push(format!("{notes} note{} from the Windows log at the bottom", if notes > 1 { "s" } else { "" }));
    }
    let sub = if sub.is_empty() { "Nothing else to report".to_string() } else { sub.join(" · ") };
    let color = status_color(p, state);
    widgets::banner(ui, color, &title, &sub, |ui| {
        for (n, status) in [(good, "good"), (unknown, "unknown"), (warn, "warn"), (bad, "bad")] {
            if n > 0 {
                widgets::badge(ui, &format!("{n} {}", status_name(status).to_lowercase()), status_color(p, status));
            }
        }
    });
}

fn how_it_decides(ui: &mut Ui) {
    widgets::card(ui, |ui| {
        egui::CollapsingHeader::new(bold("What this page tests, and how it decides", 14.0)).id_salt("howto").show(ui, |ui| {
            let width = (ui.available_width() - 160.0) / 2.0;
            egui::Grid::new("parts").num_columns(3).spacing([16.0, 8.0]).striped(true).show(ui, |ui| {
                for title in ["PART", "WHAT IS CHECKED", "NOT CHECKED"] {
                    ui.label(bold(title, 12.0));
                }
                ui.end_row();
                for (part, checked, not) in PARTS {
                    ui.label(bold(part, 13.0));
                    for words in [checked, not] {
                        ui.vertical(|ui| {
                            ui.set_max_width(width);
                            ui.add(egui::Label::new(RichText::new(words).size(13.0)).wrap());
                        });
                    }
                    ui.end_row();
                }
            });
            ui.label(muted(ui, "Good: nothing crossed a limit (not a promise the part has no fault). Warning: look into it soon. Problem: act now, and back up first if it is a drive. Can’t measure: this PC does not report it. Open “What is checked” on any card for its exact limits."));
        });
    });
}

fn finding(ui: &mut Ui, finding: &Value, id: usize) {
    let p = pal(ui);
    let level = text(&finding["level"]);
    let color = status_color(p, if level == "info" { "unknown" } else { level });
    egui::Frame::new().fill(widgets::tint(color, 0.08)).stroke(Stroke::new(1.0, widgets::tint(color, 0.4))).corner_radius(12).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(bold(text(&finding["text"]), 13.0)).wrap());
        let rows = [("Should be", text(&finding["expected"])), ("What to do", text(&finding["action"]))];
        if rows.iter().any(|r| !r.1.is_empty()) {
            egui::Grid::new(("finding", id)).num_columns(2).spacing([12.0, 3.0]).show(ui, |ui| {
                for (label, words) in rows.iter().filter(|r| !r.1.is_empty()) {
                    ui.label(muted(ui, *label));
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width());
                        ui.add(egui::Label::new(RichText::new(*words).size(13.0)).wrap());
                    });
                    ui.end_row();
                }
            });
        }
    });
}

fn sensor_note(ui: &mut Ui, sh: &mut Shell, sensor: &str) {
    let words = match sensor {
        "missing" => "CPU temperature needs the free, signed PawnIO sensor driver. The button opens Windows' package installer (winget) in its own window; remove it any time from Apps & features.",
        "admin" => "The sensor driver is installed. Reading the temperature needs administrator rights.",
        "unsupported" => "CPU temperature can’t be read on this processor. It works on Intel and AMD Ryzen processors.",
        "error" => "The sensor driver is installed but did not answer, so there is no CPU temperature.",
        _ => return,
    };
    ui.add(egui::Label::new(RichText::new(words).size(13.0)).wrap());
    if sensor == "missing" && ui.button("Install sensor driver").clicked() {
        sh.act("/api/health/driver", json!({}), |v| {
            if v["via"] == "winget" { "Follow the installer window, then press Re-check".into() } else { "Download PawnIO from the page that opened, then press Re-check".into() }
        });
    }
    if sensor == "admin" && ui.button("Restart as administrator").clicked() {
        sh.elevate();
    }
}

fn ui_card(ui: &mut Ui, sh: &mut Shell, c: &Value, report: &Value, running: bool, at: (usize, usize)) {
    let p = pal(ui);
    let (kind, status) = (text(&c["kind"]), text(&c["status"]));
    let color = status_color(p, status);
    let id = text(&c["id"]).to_string();
    ui.push_id((&id, at), |ui| {
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                super::icon_label(ui, kind_icon(kind), 24.0, color);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    widgets::badge(ui, status_name(status), color);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add(egui::Label::new(bold(text(&c["title"]), 16.0)).wrap());
                        ui.add(egui::Label::new(muted(ui, text(&c["sub"]))).wrap());
                    });
                });
            });
            let tiles = list(&c["tiles"]);
            for row in tiles.chunks(3) {
                let width = (ui.available_width() - 16.0) / 3.0;
                ui.horizontal_top(|ui| {
                    for tile in row {
                        egui::Frame::new().fill(p.panel2).corner_radius(12).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                            ui.set_width(width - 24.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(muted(ui, text(&tile["label"])));
                                let level = text(&tile["level"]);
                                ui.label(bold(text(&tile["value"]), 20.0).color(if level.is_empty() || level == "good" { p.text } else { status_color(p, level) }));
                                if let Some(percent) = tile["pct"].as_f64() {
                                    let shade = if level.is_empty() { p.accent } else { status_color(p, level) };
                                    widgets::bar(ui, percent / 100.0, shade, ui.available_width());
                                }
                                if !text(&tile["note"]).is_empty() {
                                    ui.add(egui::Label::new(muted(ui, text(&tile["note"]))).wrap());
                                }
                            });
                        });
                    }
                });
            }
            let findings = list(&c["findings"]);
            if !findings.iter().any(|f| f["text"] == c["summary"]) {
                ui.add(egui::Label::new(muted(ui, text(&c["summary"]))).wrap());
            }
            for (i, f) in findings.iter().enumerate() {
                finding(ui, f, i);
            }
            if kind == "cpu" {
                sensor_note(ui, sh, text(&report["sensor"]));
            }
            if !list(&c["metrics"]).is_empty() {
                egui::CollapsingHeader::new("More details").id_salt("more").show(ui, |ui| {
                    egui::Grid::new("metrics").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                        for pair in list(&c["metrics"]) {
                            ui.label(muted(ui, text(&pair[0])));
                            ui.add(egui::Label::new(text(&pair[1])).wrap());
                            ui.end_row();
                        }
                    });
                });
            }
            if !list(&c["criteria"]).is_empty() {
                egui::CollapsingHeader::new("What is checked").id_salt("criteria").show(ui, |ui| {
                    let width = (ui.available_width() - 32.0) / 3.0;
                    egui::Grid::new("criteria").num_columns(3).spacing([12.0, 6.0]).striped(true).show(ui, |ui| {
                        for title in ["CHECK", "WARNING", "PROBLEM"] {
                            ui.label(bold(title, 12.0));
                        }
                        ui.end_row();
                        for row in list(&c["criteria"]) {
                            for cell in list(row) {
                                ui.vertical(|ui| {
                                    ui.set_width(width);
                                    ui.add(egui::Label::new(RichText::new(text(cell)).size(13.0)).wrap());
                                });
                            }
                            ui.end_row();
                        }
                    });
                });
            }
            if kind == "cpu" || kind == "gpu" {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(muted(ui, "Load test: plug in the charger"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        for minutes in [10, 5] {
                            if ui.add_enabled(!running, egui::Button::new(format!("Test {minutes} min"))).clicked() {
                                let (kind, luid) = (kind.to_string(), if kind == "gpu" { id.trim_start_matches("gpu").to_string() } else { String::new() });
                                let what = if kind == "cpu" { "processor" } else { "graphics" };
                                let question = format!("Run a {minutes} minute {what} load test?\n\nThe fans will get loud and the PC may feel slow. Plug in the charger, save your work and keep RigWarden open. You can stop it any time.");
                                sh.ask(question, "Start test", move |sh| {
                                    sh.act("/api/health/test", json!({"kind": kind, "minutes": minutes, "luid": luid}), |_| String::new());
                                });
                            }
                        }
                    });
                });
            }
        });
    });
}

fn test_panel(ui: &mut Ui, sh: &mut Shell, t: &Value) {
    let p = pal(ui);
    widgets::card(ui, |ui| {
        let (elapsed, seconds) = (num(&t["elapsed"]), num(&t["seconds"]).max(1.0));
        ui.horizontal(|ui| {
            let what = if t["kind"] == "cpu" { "Processor" } else { "Graphics" };
            ui.label(bold(format!("{what} load test running"), 16.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::danger(ui, "Stop test").clicked() {
                    sh.act("/api/health/stop", json!({}), |_| String::new());
                }
            });
        });
        let sample = &t["sample"];
        let mut bits = vec![format!("{}:{:02} of {:.1} min", (elapsed / 60.0) as u64, (elapsed % 60.0) as u64, seconds / 60.0)];
        for (field, unit) in [("temp", " °C"), ("perf", " % of base speed"), ("usage", " % load")] {
            if let Some(v) = sample[field].as_f64() {
                bits.push(format!("{v:.0}{unit}"));
            }
        }
        bits.push(format!("{} errors", num(&t["errors"])));
        if !text(&sample["card"]).is_empty() {
            bits.push(format!("testing {}", text(&sample["card"])));
        }
        ui.label(bits.join(" · "));
        widgets::bar(ui, elapsed / seconds, p.accent, ui.available_width());
    });
}
