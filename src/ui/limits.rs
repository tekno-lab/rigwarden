//! Limiter (rules and the emergency trim) and Events.
use eframe::egui::{self, Align, Layout, RichText, Ui};
use serde_json::{json, Value};

use super::memory::action_name;
use super::widgets::{self, bold, bytes, col, list, muted, num, pal, text, Key, Sort, Width};
use super::Shell;
use crate::store;

pub struct State {
    name: String,
    amount: String,
    unit: &'static str,
    action: &'static str,
    checks: u32,
    /// Slider and field values while they are being changed.
    threshold: Option<u64>,
    cooldown: Option<String>,
    sort: Sort,
    kind: String,
}

impl Default for State {
    fn default() -> State {
        State { name: String::new(), amount: "2".into(), unit: "GB", action: "notify", checks: 3, threshold: None, cooldown: None, sort: Sort::default(), kind: String::new() }
    }
}

const ACTIONS: [(&str, &str, &str); 4] = [
    ("notify", "Alert", "Log an event and show a notice when the app goes over its limit."),
    ("trim", "Trim", "Push the app's idle memory back to Windows. Safe; the app keeps running but may grow again."),
    ("cap", "Hard cap", "Windows enforces a working-set ceiling (limit ÷ processes). The app pages instead of growing; no crash."),
    ("terminate", "Terminate", "End every process of the app after it stays over for N checks (2 s each). Unsaved work is lost."),
];

/// Change a copy of the settings and save it the same way the program's own API does.
fn save(sh: &mut Shell, change: impl FnOnce(&mut Value), done: &'static str) {
    let mut settings = store::cfg().clone();
    change(&mut settings);
    sh.act("/api/config", settings, move |_| done.into());
}

pub fn limiter(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    if let Some(app) = sh.limit_app.take() {
        state.name = app;
    }
    let p = pal(ui);
    let settings = store::cfg().clone();
    let now = sh.get("/api/now", 2);
    widgets::header(ui, "Limiter", "Keep apps in check: alert, trim, hard-cap or end an app when it goes over its memory limit.", |_| {});

    ui.columns(2, |columns| {
        widgets::card(&mut columns[0], |ui| {
            let global = &settings["global"];
            let mut on = global["enabled"] == true;
            ui.horizontal(|ui| {
                ui.vertical(|ui| widgets::title(ui, "Emergency auto-trim", "Protects the whole system"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::switch(ui, &mut on, "Emergency auto-trim").changed() {
                        save(sh, |c| c["global"]["enabled"] = json!(on), "");
                    }
                });
            });
            ui.label(muted(ui, "When system RAM crosses the threshold, RigWarden trims idle memory from every process it can reach. Apps keep running; Windows just reclaims what they aren't actively using."));
            ui.horizontal(|ui| {
                let mut value = state.threshold.unwrap_or(num(&global["threshold"]) as u64);
                let slider = ui.add(egui::Slider::new(&mut value, 60..=98).show_value(false));
                ui.label(bold(format!("{value}%"), 14.0));
                if slider.dragged() {
                    state.threshold = Some(value);
                } else if slider.changed() || slider.drag_stopped() {
                    state.threshold = None;
                    save(sh, |c| c["global"]["threshold"] = json!(value), "");
                }
            });
            ui.horizontal(|ui| {
                ui.label(muted(ui, "Cool-down"));
                let mut value = state.cooldown.clone().unwrap_or_else(|| num(&global["cooldown"]).to_string());
                let field = ui.add(egui::TextEdit::singleline(&mut value).desired_width(64.0));
                ui.label(muted(ui, "seconds between runs"));
                if field.has_focus() {
                    state.cooldown = Some(value);
                } else if field.lost_focus() {
                    state.cooldown = None;
                    if let Ok(seconds) = value.trim().parse::<u64>() {
                        save(sh, |c| c["global"]["cooldown"] = json!(seconds), "");
                    }
                }
            });
        });
        widgets::card(&mut columns[1], |ui| {
            widgets::title(ui, "How limits work", "");
            for (_, name, what) in ACTIONS {
                ui.horizontal_wrapped(|ui| {
                    ui.label(bold(name, 13.0));
                    ui.label(muted(ui, what));
                });
            }
        });
    });

    widgets::card(ui, |ui| {
        widgets::title(ui, "Per-app limits", "A limit applies to the app's total across all its processes (e.g. all chrome.exe).");
        let rules: Vec<&Value> = list(&settings["rules"]).iter().collect();
        let used = |name: &str| list(&now["apps"]).iter().find(|a| a["name"] == name).map(|a| num(&a["rss"]));
        let columns = [
            col("on", "Enforced", Width::Px(120.0)).fixed(),
            col("app", "App", Width::Flex(1.0)).fixed(),
            col("limit", "Limit", Width::Px(120.0)).fixed(),
            col("action", "Action", Width::Px(180.0)).fixed(),
            col("now", "Now", Width::Px(130.0)).fixed(),
            col("del", "", Width::Px(100.0)).right().fixed().unsorted(),
        ];
        widgets::table(ui, "rules", &columns, &rules, &mut state.sort, 40.0, "No limits yet — add one below, or press “Limit” on any app on the Memory page.",
            |r, id| match id {
                "limit" => Key::Num(num(&r["limit_mb"])),
                "action" => Key::Text(text(&r["action"]).into()),
                "now" => Key::Num(used(text(&r["name"])).unwrap_or(0.0)),
                _ => Key::Text(text(&r["name"]).into()),
            },
            |ui, r, id, _| {
                let (rule, name) = (text(&r["id"]).to_string(), text(&r["name"]));
                match id {
                    "on" => {
                        let mut on = r["enabled"] == true;
                        if widgets::switch(ui, &mut on, "Enforce this limit").changed() {
                            save(sh, |c| {
                                for x in c["rules"].as_array_mut().into_iter().flatten().filter(|x| x["id"] == rule.as_str()) {
                                    x["enabled"] = json!(on);
                                }
                            }, "");
                        }
                        ui.label(muted(ui, if on { "Active" } else { "Paused" }));
                    }
                    "app" => {
                        sh.icon(ui, &format!("app:{name}"), 18.0);
                        ui.add(egui::Label::new(bold(name, 14.0)).truncate());
                    }
                    "limit" => {
                        let mb = num(&r["limit_mb"]);
                        ui.label(if mb >= 1024.0 { format!("{:.*} GB", if mb % 1024.0 == 0.0 { 0 } else { 2 }, mb / 1024.0) } else { format!("{mb:.0} MB") });
                    }
                    "action" => {
                        ui.label(action_name(text(&r["action"])));
                        if r["action"] == "terminate" {
                            ui.label(muted(ui, format!("after {}×2s", num(&r["grace"]))));
                        }
                    }
                    "now" => match used(name) {
                        Some(rss) => {
                            let over = rss > num(&r["limit_mb"]) * 1_048_576.0;
                            ui.label(RichText::new(bytes(rss)).color(if over { p.bad } else { p.text }));
                        }
                        None => {
                            ui.label(muted(ui, "not running"));
                        }
                    },
                    _ => {
                        if widgets::danger(ui, "Delete").clicked() {
                            save(sh, |c| {
                                if let Some(all) = c["rules"].as_array_mut() {
                                    all.retain(|x| x["id"] != rule.as_str());
                                }
                            }, "Limit removed");
                        }
                    }
                }
            });
        add_form(state, ui, sh, &now);
    });
}

fn add_form(state: &mut State, ui: &mut Ui, sh: &mut Shell, now: &Value) {
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        ui.vertical(|ui| {
            ui.label(muted(ui, "App (executable)"));
            app_picker(&mut state.name, ui, sh, now);
        });
        ui.vertical(|ui| {
            ui.label(muted(ui, "Limit"));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut state.amount).desired_width(72.0).margin(egui::Margin::symmetric(10, 6)));
                egui::ComboBox::from_id_salt("unit").width(64.0).selected_text(state.unit).show_ui(ui, |ui| {
                    for unit in ["GB", "MB"] {
                        ui.selectable_value(&mut state.unit, unit, unit);
                    }
                });
            });
        });
        ui.vertical(|ui| {
            ui.label(muted(ui, "Action"));
            let chosen = ACTIONS.iter().find(|a| a.0 == state.action).map_or("Alert", |a| a.1);
            egui::ComboBox::from_id_salt("action").width(140.0).selected_text(chosen).show_ui(ui, |ui| {
                for (value, name, _) in ACTIONS {
                    ui.selectable_value(&mut state.action, value, name);
                }
            });
        });
        ui.vertical(|ui| {
            ui.label(muted(ui, "Checks"));
            ui.add(egui::DragValue::new(&mut state.checks).range(1..=60)).on_hover_text("Terminate only: consecutive 2 s checks over the limit");
        });
        ui.vertical(|ui| {
            ui.add_space(24.0);
            if widgets::primary(ui, "Add limit").clicked() {
                add_limit(state, sh);
            }
        });
    });
}

fn add_limit(state: &mut State, sh: &mut Shell) {
    let name = state.name.trim().to_lowercase();
    let amount: f64 = state.amount.trim().parse().unwrap_or(0.0);
    if name.is_empty() || !amount.is_finite() || amount <= 0.0 {
        sh.toast("Enter an app name and a limit");
        return;
    }
    let mb = (amount * if state.unit == "GB" { 1024.0 } else { 1.0 }).round();
    let rule = json!({"name": name, "limit_mb": mb, "action": state.action, "enabled": true, "grace": state.checks});
    let add = move |sh: &mut Shell| {
        save(sh, |c| {
            if let Some(all) = c["rules"].as_array_mut() {
                all.push(rule);
            }
        }, "Limit added");
    };
    if state.action == "terminate" {
        sh.ask(format!("{name} will be ENDED when it stays over the limit. Unsaved work in it would be lost. Add this rule?"), "Add rule", add);
    } else {
        add(sh);
    }
    state.name.clear();
}

/// A text field that offers the running apps, biggest first, with their icons.
pub fn app_picker(name: &mut String, ui: &mut Ui, sh: &mut Shell, now: &Value) {
    let field = ui.add(egui::TextEdit::singleline(name).hint_text("Search or type an app…").desired_width(280.0).margin(egui::Margin::symmetric(10, 6)));
    let typed = name.trim().to_lowercase();
    let exact = list(&now["apps"]).iter().any(|a| a["name"] == typed.as_str());
    egui::Popup::from_response(&field)
        .open(field.has_focus() || ui.memory(|m| m.data.get_temp::<bool>(field.id).unwrap_or(false)))
        .width(320.0)
        .show(|ui| {
            let inside = ui.rect_contains_pointer(ui.max_rect().expand(8.0));
            ui.memory_mut(|m| m.data.insert_temp(field.id, inside));
            egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                // the list is already biggest first
                for app in list(&now["apps"]).iter().filter(|a| exact || text(&a["name"]).contains(&typed)) {
                    let candidate = text(&app["name"]);
                    ui.horizontal(|ui| {
                        sh.icon(ui, &format!("app:{candidate}"), 18.0);
                        if ui.add(egui::Button::new(candidate).frame(false)).clicked() {
                            *name = candidate.to_string();
                            ui.memory_mut(|m| m.data.insert_temp(field.id, false));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(muted(ui, bytes(num(&app["rss"])))));
                    });
                }
            });
        });
}

pub fn events(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    let p = pal(ui);
    let events = sh.get("/api/events", 5);
    let mut kinds: Vec<&str> = list(&events).iter().map(|e| text(&e["kind"])).collect();
    kinds.sort_unstable();
    kinds.dedup();
    widgets::header(ui, "Events", "Limiter actions and manual operations, kept for 3 days.", |ui| {
        let chosen = if state.kind.is_empty() { "All events" } else { &state.kind }.to_string();
        egui::ComboBox::from_id_salt("kind").selected_text(chosen).show_ui(ui, |ui| {
            ui.selectable_value(&mut state.kind, String::new(), "All events");
            for kind in &kinds {
                ui.selectable_value(&mut state.kind, kind.to_string(), *kind);
            }
        });
    });
    widgets::card(ui, |ui| {
        let shown: Vec<&Value> = list(&events).iter().filter(|e| state.kind.is_empty() || e["kind"] == state.kind.as_str()).collect();
        if shown.is_empty() {
            ui.label(muted(ui, "Nothing yet."));
        }
        for e in shown {
            let kind = text(&e["kind"]);
            let color = match kind {
                "notify" => p.warn,
                "trim" | "auto" => p.accent,
                "cap" => widgets::series(4),
                "kill" => p.bad,
                "net" => widgets::series(6),
                "install" => widgets::series(3),
                "health" => p.ok,
                _ => p.muted,
            };
            ui.horizontal(|ui| {
                ui.add_sized([64.0, 18.0], egui::Label::new(bold(kind.to_uppercase(), 12.0).color(color)));
                ui.add_sized([120.0, 18.0], egui::Label::new(muted(ui, widgets::day_time(num(&e["ts"])))));
                ui.add(egui::Label::new(format!("{} — {}", text(&e["app"]), text(&e["detail"]))).wrap());
            });
            ui.separator();
        }
    });
}
