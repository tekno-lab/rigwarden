//! Memory: the gauge, what used it over time, the app list and one app's processes.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use eframe::egui::{self, Align, Color32, FontId, Layout, RichText, Sense, Stroke, Ui};
use serde_json::{json, Value};

use super::widgets::{self, bold, bytes, col, ic, list, muted, num, pal, text, Key, Sort, Width};
use super::{Page, Shell};
use crate::store;

const RANGES: [&str; 6] = ["5m", "15m", "1h", "6h", "24h", "3d"];

pub struct State {
    range: &'static str,
    filter: String,
    hidden: HashSet<String>,
    colors: HashMap<String, usize>,
    sort: Sort,
    open: Option<String>,
    procs_sort: Sort,
}

impl Default for State {
    fn default() -> State {
        State { range: "1h", filter: String::new(), hidden: HashSet::new(), colors: HashMap::new(), sort: widgets::sort_by("mem", true), open: None, procs_sort: widgets::sort_by("mem", true) }
    }
}

impl State {
    /// Colours in the order apps first appear, so the chart's neighbours differ.
    fn color(&mut self, name: &str) -> Color32 {
        if name == "other" {
            return widgets::OTHER;
        }
        let next = self.colors.len();
        widgets::series(*self.colors.entry(name.to_string()).or_insert(next))
    }
}

/// What one series of the chart needs: name, colour and a value per time slot.
type Series = (String, Color32, Vec<f64>);

fn series_of(state: &mut State, history: &Value) -> Vec<Series> {
    list(&history["series"]).iter().map(|s| {
        let name = text(&s["name"]).to_string();
        let color = state.color(&name);
        (name, color, list(&s["v"]).iter().map(num).collect())
    }).collect()
}

/// Areas stacked over time. Stretches without samples stay empty.
fn chart(ui: &mut Ui, history: &Value, series: &[Series], height: f32, max: f64, threshold: f64) {
    let p = pal(ui);
    let times: Vec<f64> = list(&history["t"]).iter().map(num).collect();
    let (start, end) = (num(&history["start"]), num(&history["end"]).max(num(&history["start"]) + 1.0));
    let gap = (num(&history["bucket"]).max(5.0) * 3.0).max(30.0);
    let highest = (0..times.len()).map(|i| series.iter().map(|s| s.2.get(i).copied().unwrap_or(0.0)).sum::<f64>()).fold(1.0, f64::max);
    let top = if max > 0.0 { max } else { widgets::nice_max(highest * 1.1) };
    let (plot, response) = widgets::frame_chart(ui, height, 56.0, 20.0, top, bytes);
    let x = |t: f64| plot.left() + ((t - start) / (end - start)) as f32 * plot.width();
    let y = |v: f64| plot.bottom() - ((v / top).min(1.0)) as f32 * plot.height();

    let mut mesh = egui::Mesh::default();
    let mut below = vec![0.0f64; times.len()];
    for (_, color, values) in series {
        let above: Vec<f64> = below.iter().enumerate().map(|(i, b)| b + values.get(i).copied().unwrap_or(0.0)).collect();
        for i in 0..times.len().saturating_sub(1) {
            if times[i + 1] - times[i] <= gap {
                widgets::fill(&mut mesh, egui::vec2(x(times[i]), x(times[i + 1])), egui::vec2(y(below[i]), y(below[i + 1])), egui::vec2(y(above[i]), y(above[i + 1])), widgets::tint(*color, 0.85));
            }
        }
        below = above;
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    if threshold > 0.0 {
        let line = y(threshold);
        ui.painter().extend(egui::Shape::dashed_line(&[egui::pos2(plot.left(), line), egui::pos2(plot.right(), line)], Stroke::new(1.0, p.warn), 6.0, 4.0));
    }
    for i in 0..5 {
        let t = start + (end - start) * i as f64 / 4.0;
        let align = [egui::Align2::LEFT_TOP, egui::Align2::CENTER_TOP, egui::Align2::CENTER_TOP, egui::Align2::CENTER_TOP, egui::Align2::RIGHT_TOP][i];
        let label = if end - start > 86_000.0 { widgets::day_time(t) } else { widgets::hour_minute(t) };
        ui.painter().text(egui::pos2(x(t), plot.bottom() + 4.0), align, label, FontId::proportional(12.0), p.muted);
    }
    for event in list(&history["events"]) {
        let at = x(num(&event["ts"]));
        ui.painter().text(egui::pos2(at, plot.bottom()), egui::Align2::CENTER_BOTTOM, "▲", FontId::proportional(10.0), p.warn);
    }

    let Some(pointer) = response.hover_pos().filter(|p| plot.x_range().contains(p.x)) else { return };
    let near = list(&history["events"]).iter().find(|e| (x(num(&e["ts"])) - pointer.x).abs() < 7.0 && pointer.y > plot.bottom() - 14.0).cloned();
    let at = start + ((pointer.x - plot.left()) / plot.width()) as f64 * (end - start);
    let slot = (0..times.len()).min_by(|&a, &b| (times[a] - at).abs().total_cmp(&(times[b] - at).abs())).filter(|&i| (times[i] - at).abs() <= gap);
    if let Some(i) = slot {
        ui.painter().vline(x(times[i]), plot.y_range(), Stroke::new(1.0, p.muted));
    }
    response.on_hover_ui_at_pointer(|ui| {
        ui.set_min_width(200.0);
        if let Some(e) = &near {
            ui.label(muted(ui, format!("{} · {}", widgets::day_time(num(&e["ts"])), text(&e["kind"]))));
            ui.label(text(&e["detail"]));
            return;
        }
        let Some(i) = slot else {
            ui.label("RigWarden wasn't running (PC off or app closed): nothing was recorded.");
            return;
        };
        ui.label(muted(ui, widgets::day_time(times[i])));
        let mut rows: Vec<(&str, Color32, f64)> = series.iter().map(|s| (s.0.as_str(), s.1, s.2.get(i).copied().unwrap_or(0.0))).filter(|r| r.2 > 0.0).collect();
        rows.sort_by(|a, b| b.2.total_cmp(&a.2));
        egui::Grid::new("tip").num_columns(2).spacing([24.0, 2.0]).show(ui, |ui| {
            for (name, color, value) in &rows {
                ui.horizontal(|ui| {
                    widgets::dot(ui, *color);
                    ui.label(*name);
                });
                ui.label(bold(bytes(*value), 13.0));
                ui.end_row();
            }
            if rows.len() > 1 {
                ui.label("Total");
                ui.label(bold(bytes(rows.iter().map(|r| r.2).sum()), 13.0));
                ui.end_row();
            }
        });
    });
}

fn gauge(ui: &mut Ui, percent: f64) {
    let p = pal(ui);
    let (area, response) = ui.allocate_exact_size(egui::vec2(176.0, 176.0), Sense::hover());
    let centre = area.center();
    let ring = |ui: &Ui, to: f64, color: Color32| {
        let points = (0..=90).map(|i| {
            let a = (i as f64 / 90.0 * to / 100.0 * std::f64::consts::TAU - std::f64::consts::FRAC_PI_2) as f32;
            centre + 74.0 * egui::vec2(a.cos(), a.sin())
        });
        widgets::polyline(ui, points.collect(), color, 13.0);
    };
    ring(ui, 100.0, p.panel3);
    ring(ui, percent.clamp(0.0, 100.0), super::level_color(p, percent));
    ui.painter().text(centre - egui::vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, format!("{percent:.0}%"), FontId::new(40.0, egui::FontFamily::Name("bold".into())), p.text);
    ui.painter().text(centre + egui::vec2(0.0, 24.0), egui::Align2::CENTER_CENTER, "in use", FontId::proportional(13.0), p.muted);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{percent:.0}% of memory in use")));
}

fn limit_text(rule: &Value) -> String {
    let mb = num(&rule["limit_mb"]);
    let size = if mb >= 1024.0 { format!("{:.*} GB", usize::from(mb % 1024.0 != 0.0), mb / 1024.0) } else { format!("{mb:.0} MB") };
    format!("{size} · {}", action_name(text(&rule["action"])))
}

pub fn action_name(action: &str) -> &'static str {
    match action {
        "trim" => "trim",
        "cap" => "hard cap",
        "terminate" => "terminate",
        _ => "alert",
    }
}

fn freed(who: &str, v: &Value) -> String {
    let failed = num(&v["failed"]);
    let denied = if failed > 0.0 { format!(" · {failed} not accessible") } else { String::new() };
    format!("{who}: trimmed {} process(es), freed about {}{denied}", num(&v["ok"]), bytes(num(&v["freed"])))
}

fn install_banner(ui: &mut Ui, sh: &mut Shell) {
    let info = sh.get("/api/info", 5);
    let install = &info["install"];
    if install["frozen"] != true || install["running_installed"] == true || store::cfg()["inst_dismiss"] == true {
        return;
    }
    let p = pal(ui);
    widgets::banner(ui, p.warn, "Install RigWarden?", "You're running the portable version. Install it to Program Files for a Start menu entry, auto-start and an uninstaller. The portable file keeps working.", |ui| {
        if ui.button("Not now").clicked() {
            let mut c = store::cfg();
            c["inst_dismiss"] = json!(true);
            let _ = store::save_cfg(&c);
        }
        if widgets::primary(ui, "Install…").clicked() {
            sh.page = Page::Settings;
            sh.open_install = true;
        }
    });
}

pub fn show(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    let now = sh.get("/api/now", 2);
    let history = sh.get(&format!("/api/history?range={}", state.range), 6);
    let p = pal(ui);
    install_banner(ui, sh);
    widgets::header(ui, "Memory", "What is using your RAM right now, and what used it over time.", |ui| {
        if widgets::primary(ui, widgets::with_icon(ic::BOLT, "Optimize now", Color32::WHITE)).on_hover_text("Ask Windows to reclaim idle memory from every process it can reach (clipboard owners are skipped)").clicked() {
            sh.act("/api/trim", json!({}), |v| freed("All apps", v));
        }
        ui.add_space(8.0);
        for range in RANGES.iter().rev() {
            if ui.selectable_label(state.range == *range, *range).clicked() {
                state.range = range;
            }
        }
    });

    let sys = &now["sys"];
    let series = series_of(state, &history);
    let global = store::cfg()["global"].clone();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        ui.allocate_ui(egui::vec2(320.0, 0.0), |ui| {
            ui.set_width(320.0);
            widgets::card(ui, |ui| {
                widgets::title(ui, "System memory", &format!("{} installed", bytes(num(&sys["total"]))));
                ui.vertical_centered(|ui| gauge(ui, num(&sys["percent"])));
                let width = (ui.available_width() - 8.0) / 2.0;
                let commit = format!("{:.1} / {:.1} GB", num(&sys["commit_used"]) / 1_073_741_824.0, num(&sys["commit_limit"]) / 1_073_741_824.0);
                let processes: f64 = list(&now["apps"]).iter().map(|a| num(&a["procs"])).sum();
                for pair in [[("Used", bytes(num(&sys["used"]))), ("Available", bytes(num(&sys["avail"])))], [("Commit", commit), ("Processes", format!("{processes}+"))]] {
                    ui.horizontal(|ui| {
                        for (label, value) in &pair {
                            widgets::stat(ui, label, value, 16.0, width);
                        }
                    });
                }
            });
        });
        ui.vertical(|ui| {
            widgets::card(ui, |ui| {
                widgets::title(ui, "What used RAM, and when", "Top apps stacked over time · hover for exact values · ▲ marks limiter events");
                let shown: Vec<Series> = series.iter().filter(|s| !state.hidden.contains(&s.0)).cloned().collect();
                let total = num(&history["total"]);
                let threshold = if global["enabled"] == true { total * num(&global["threshold"]) / 100.0 } else { 0.0 };
                chart(ui, &history, &shown, 300.0, total, threshold);
                ui.horizontal_wrapped(|ui| {
                    for (name, color, values) in series.iter().rev() {
                        let hidden = state.hidden.contains(name);
                        let label = format!("{name}  {}", bytes(values.last().copied().unwrap_or(0.0)));
                        let mut words = egui::text::LayoutJob::default();
                        let style = |color| egui::TextFormat { font_id: FontId::proportional(13.0), color, valign: Align::Center, ..Default::default() };
                        words.append("●", 0.0, style(if hidden { p.panel3 } else { *color }));
                        words.append(&label, 6.0, style(if hidden { p.muted } else { p.text }));
                        let chip = egui::Button::new(words).corner_radius(99);
                        if ui.add(chip).on_hover_text(if hidden { "Show in the chart" } else { "Hide from the chart" }).clicked() && !state.hidden.remove(name) {
                            state.hidden.insert(name.clone());
                        }
                    }
                });
            });
        });
    });

    widgets::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(bold("Apps", 16.0));
            ui.add(egui::TextEdit::singleline(&mut state.filter).hint_text("Filter apps…").desired_width(260.0).margin(egui::Margin::symmetric(10, 6)));
            ui.label(muted(ui, "Memory = working set, grouped by executable."));
        });
        apps_table(state, ui, sh, &now);
    });
}

fn apps_table(state: &mut State, ui: &mut Ui, sh: &mut Shell, now: &Value) {
    let p = pal(ui);
    let needle = state.filter.trim().to_lowercase();
    let apps: Vec<&Value> = list(&now["apps"]).iter().filter(|a| text(&a["name"]).contains(&needle)).collect();
    let most = apps.iter().map(|a| num(&a["rss"])).fold(1.0, f64::max);
    let colors: HashMap<&str, Color32> = apps.iter().map(|a| (text(&a["name"]), state.color(text(&a["name"])))).collect();
    let columns = [
        col("app", "App", Width::Flex(1.0)).fixed(),
        col("mem", "Memory", Width::Px(180.0)),
        col("d5", "Δ 5 min", Width::Px(96.0)).right(),
        col("trend", "Trend", Width::Px(100.0)).unsorted(),
        col("private", "Private", Width::Px(96.0)).right().off(),
        col("procs", "Processes", Width::Px(96.0)).right().off(),
        col("limit", "Limit", Width::Px(140.0)).unsorted(),
        col("act", "Actions", Width::Px(200.0)).right().fixed().unsorted(),
    ];
    let rules = now["rules"].clone();
    let mut open = None;
    let clicked = widgets::table(ui, "apps", &columns, &apps, &mut state.sort, 40.0, "No matching apps",
        |a, id| match id {
            "app" => Key::Text(text(&a["name"]).to_string()),
            "mem" => Key::Num(num(&a["rss"])),
            "private" => Key::Num(num(&a["private"])),
            "procs" => Key::Num(num(&a["procs"])),
            _ => Key::Num(num(&a["d5"])),
        },
        |ui, a, id, width| {
            let name = text(&a["name"]);
            let color = colors.get(name).copied().unwrap_or(widgets::OTHER);
            match id {
                "app" => {
                    widgets::dot(ui, color);
                    sh.icon(ui, &format!("app:{name}"), 18.0);
                    if ui.add(egui::Label::new(bold(name, 14.0)).truncate().sense(Sense::click())).clicked() {
                        open = Some(name.to_string());
                    }
                    if num(&a["procs"]) > 1.0 {
                        ui.label(muted(ui, format!("{} procs", num(&a["procs"]))));
                    }
                }
                "mem" => {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.add_space(3.0);
                        ui.label(bytes(num(&a["rss"])));
                        widgets::bar(ui, num(&a["rss"]) / most, color, width);
                    });
                }
                "d5" => {
                    // the sign says which way as well as the colour
                    let change = num(&a["d5"]);
                    let shade = if change > 20.0 * 1_048_576.0 { p.bad } else if change < -20.0 * 1_048_576.0 { p.ok } else { p.muted };
                    let sign = if change.abs() < 1_048_576.0 { "±0".to_string() } else { format!("{}{}", if change < 0.0 { "−" } else { "+" }, bytes(change.abs())) };
                    ui.label(RichText::new(sign).color(shade));
                }
                "trend" => widgets::spark(ui, list(&a["spark"]), color, egui::vec2(width.min(84.0), 24.0)),
                "private" => {
                    ui.label(bytes(num(&a["private"])));
                }
                "procs" => {
                    ui.label(num(&a["procs"]).to_string());
                }
                "limit" => {
                    for rule in list(&rules).iter().filter(|r| r["name"] == name) {
                        let shade = if rule["enabled"] == true { p.warn } else { p.muted };
                        if ui.add(egui::Button::new(RichText::new(limit_text(rule)).size(12.0).color(shade)).small()).on_hover_text("Edit in Limiter").clicked() {
                            sh.page = Page::Limiter;
                        }
                    }
                }
                _ => {
                    // right to left: the last button listed here is the first on screen
                    if a["protected"] != true && widgets::danger(ui, "Kill").on_hover_text(format!("End all processes of {name}")).clicked() {
                        sh.end_app(name.to_string(), num(&a["procs"]) as u64);
                    }
                    if ui.button("Limit").clicked() {
                        sh.limit_app = Some(name.to_string());
                        sh.page = Page::Limiter;
                    }
                    if ui.button("Trim").clicked() {
                        let who = name.to_string();
                        sh.act("/api/trim", json!({"name": name}), move |v| freed(&who, v));
                    }
                }
            }
        });
    if let Some(i) = clicked {
        open = Some(text(&apps[i]["name"]).to_string());
    }
    if open.is_some() {
        state.open = open;
    }
}

/// One app's history and processes, beside the page.
pub fn side_panel(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    let Some(name) = state.open.clone() else { return };
    let p = pal(ui);
    let encoded: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b == b'.' { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let detail: Arc<Value> = sh.get(&format!("/api/app?name={encoded}"), 2);
    let history = sh.get(&format!("/api/history?range={}&name={encoded}", state.range), 6);
    let now = sh.get("/api/now", 2);
    let series = series_of(state, &history);
    let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
    widgets::drawer(&sh.ctx.clone(), 580.0, |ui| {
        ui.horizontal(|ui| {
            sh.icon(ui, &format!("app:{name}"), 24.0);
            ui.add(egui::Label::new(bold(&name, 20.0)).truncate());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| close |= ui.button(widgets::with_icon(ic::CLOSE, "Close", p.text)).clicked());
        });
        let app = list(&now["apps"]).iter().find(|a| a["name"] == name.as_str());
        let summary = app.map_or("not running".to_string(), |a| format!("{} working set · {} private · {} processes", bytes(num(&a["rss"])), bytes(num(&a["private"])), num(&a["procs"])));
        ui.label(muted(ui, summary));
        chart(ui, &history, &series, 180.0, 0.0, 0.0);
        let protected = detail["protected"] == true;
        ui.horizontal(|ui| {
            if ui.button("Trim this app").clicked() {
                let who = name.clone();
                sh.act("/api/trim", json!({"name": name}), move |v| freed(&who, v));
            }
            if !protected && widgets::danger(ui, "End all processes").clicked() {
                sh.end_app(name.clone(), list(&detail["procs"]).len() as u64);
            }
        });
        egui::ScrollArea::vertical().id_salt("procs").auto_shrink(false).show(ui, |ui| {
            let processes: Vec<&Value> = list(&detail["procs"]).iter().collect();
            let columns = [
                col("proc", "Process", Width::Flex(1.0)).fixed(),
                col("mem", "Memory", Width::Px(88.0)).right().fixed(),
                col("private", "Private", Width::Px(88.0)).right().fixed(),
                col("act", "", Width::Px(120.0)).right().fixed().unsorted(),
            ];
            widgets::table(ui, "procs", &columns, &processes, &mut state.procs_sort, 44.0, "No processes",
                |r, id| match id {
                    "proc" => Key::Num(num(&r["pid"])),
                    "private" => Key::Num(num(&r["private"])),
                    _ => Key::Num(num(&r["rss"])),
                },
                |ui, r, id, _| {
                    let pid = num(&r["pid"]) as u64;
                    match id {
                        "proc" => {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.add_space(4.0);
                                let capped = if r["capped"] == true { " · capped" } else { "" };
                                ui.label(format!("{pid}{capped}"));
                                let command = text(&r["cmd"]);
                                ui.add(egui::Label::new(RichText::new(command).size(12.0).color(p.muted)).truncate()).on_hover_text(command);
                            });
                        }
                        "mem" => {
                            ui.label(bytes(num(&r["rss"])));
                        }
                        "private" => {
                            ui.label(bytes(num(&r["private"])));
                        }
                        _ => {
                            if !protected && widgets::danger(ui, "End").clicked() {
                                sh.ask(format!("End process {pid}? Unsaved work in it will be lost."), "End it", move |sh| {
                                    sh.act("/api/kill", json!({"pid": pid}), move |v| format!("Ended {} process", num(&v["killed"])));
                                });
                            }
                            if ui.button("Trim").clicked() {
                                sh.act("/api/trim", json!({"pid": pid}), |v| if num(&v["ok"]) > 0.0 { "Trimmed".into() } else { "Not accessible".into() });
                            }
                        }
                    }
                });
        });
    });
    if close {
        state.open = None;
    }
}
