//! GPU: how busy each card is and which app is using which.
use eframe::egui::{self, RichText, Ui};
use serde_json::Value;

use super::widgets::{self, bold, bytes, col, list, muted, num, pal, text, Key, Sort, Width};
use super::Shell;

pub struct State {
    sort: Sort,
}

impl Default for State {
    fn default() -> State {
        State { sort: widgets::sort_by("total", true) }
    }
}

fn short(name: &str) -> String {
    let mut s = name.to_string();
    for noise in ["NVIDIA ", "GeForce ", "AMD ", "Radeon(TM) ", "(R)", "(TM)", "Intel "] {
        s = s.replace(noise, "");
    }
    let s = s.trim();
    (if s.is_empty() { name } else { s }).chars().take(18).collect()
}

fn card_of(ui: &mut Ui, adapter: &Value, index: usize) {
    let p = pal(ui);
    let color = widgets::series([0, 2, 1, 3, 4, 6][index % 6]);
    widgets::card(ui, |ui| {
        ui.horizontal(|ui| {
            widgets::dot(ui, color);
            ui.add(egui::Label::new(bold(text(&adapter["name"]), 16.0)).truncate());
        });
        let used = num(&adapter["util"]);
        ui.horizontal(|ui| {
            let shade = if used >= 85.0 { p.bad } else if used >= 60.0 { p.warn } else { p.text };
            ui.label(bold(format!("{used:.0}%"), 40.0).color(shade));
            ui.label(muted(ui, "utilization (busiest engine)"));
        });
        let history: Vec<f64> = list(&adapter["hist"]).iter().map(|h| num(&h[0])).collect();
        let (plot, _) = widgets::frame_chart(ui, 90.0, 40.0, 4.0, 100.0, |v| format!("{v:.0}%"));
        // 300 slots, newest at the right edge
        let offset = 300usize.saturating_sub(history.len());
        let point = |i: usize, v: f64| egui::pos2(plot.left() + (i + offset) as f32 / 299.0 * plot.width(), plot.bottom() - (v.min(100.0) / 100.0) as f32 * plot.height());
        let mut mesh = egui::Mesh::default();
        for (i, pair) in history.windows(2).enumerate() {
            let (a, b) = (point(i, pair[0]), point(i + 1, pair[1]));
            widgets::fill(&mut mesh, egui::vec2(a.x, b.x), egui::vec2(plot.bottom(), plot.bottom()), egui::vec2(a.y, b.y), widgets::tint(color, 0.2));
        }
        ui.painter().add(egui::Shape::mesh(mesh));
        widgets::polyline(ui, history.iter().enumerate().map(|(i, &v)| point(i, v)).collect(), color, 1.6);

        let (dedicated, total) = (num(&adapter["ded"]), num(&adapter["vram"]));
        let line = |ui: &mut Ui, label: &str, value: String| {
            ui.horizontal(|ui| {
                ui.label(muted(ui, label));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(bold(value, 13.0)));
            });
        };
        let of = if total > 0.0 { format!(" / {}", bytes(total)) } else { String::new() };
        line(ui, "Dedicated video memory", format!("{}{of}", bytes(dedicated)));
        if total > 0.0 {
            widgets::bar(ui, dedicated / total, color, ui.available_width());
        }
        line(ui, "Shared (system) memory used", bytes(num(&adapter["shared"])));
        ui.horizontal_wrapped(|ui| {
            let mut engines: Vec<(&String, f64)> = adapter["engines"].as_object().into_iter().flatten().map(|(k, v)| (k, num(v))).collect();
            engines.sort_by(|a, b| b.1.total_cmp(&a.1));
            if engines.is_empty() {
                ui.label(muted(ui, "Idle"));
            }
            for (engine, share) in engines.into_iter().take(6) {
                widgets::badge(ui, &format!("{engine}  {share:.0}%"), p.muted);
            }
        });
    });
}

pub fn show(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    let p = pal(ui);
    let g = sh.get("/api/gpu", 2);
    widgets::header(ui, "GPU", "How busy each graphics card is, how much video memory it uses, and which app is using which card.", |_| {});
    let adapters = list(&g["adapters"]);
    if g["available"] != true || adapters.is_empty() {
        let reason = text(&g["reason"]);
        widgets::empty(ui, if !reason.is_empty() { reason } else if g["available"] == true { "No GPU activity detected yet." } else { "Starting the GPU monitor…" });
        return;
    }
    for (row, pair) in adapters.chunks(2).enumerate() {
        ui.columns(2, |columns| {
            for (i, adapter) in pair.iter().enumerate() {
                card_of(&mut columns[i], adapter, row * 2 + i);
            }
        });
    }

    widgets::card(ui, |ui| {
        widgets::title(ui, "Apps using the GPU", "Usage and video memory per app on each card, busiest first. Click a column to sort.");
        let apps: Vec<&Value> = list(&g["apps"]).iter().take(60).collect();
        let mut columns = vec![col("app", "App", Width::Flex(1.0)).fixed(), col("total", "GPU usage", Width::Px(140.0))];
        for adapter in adapters {
            let (luid, name) = (text(&adapter["luid"]), short(text(&adapter["name"])));
            let software = text(&adapter["name"]).to_lowercase().contains("basic render");
            for (id, title) in [(format!("u{luid}"), name.clone()), (format!("m{luid}"), format!("{name} VRAM"))] {
                let mut c = col(&id, &title, Width::Px(130.0)).right();
                c.off = software;
                columns.push(c);
            }
        }
        columns.push(col("shared", "Shared mem", Width::Px(110.0)).right().off());
        let sum = |a: &Value, field: &str| a["gpus"].as_object().into_iter().flatten().map(|(_, v)| num(&v[field])).sum::<f64>();
        let busiest = |a: &Value| a["gpus"].as_object().into_iter().flatten().map(|(_, v)| num(&v["util"])).fold(0.0, f64::max);
        let value = |a: &Value, id: &str| match id {
            "total" => busiest(a),
            "shared" => sum(a, "shared"),
            _ => num(&a["gpus"][&id[1..]][if id.starts_with('u') { "util" } else { "ded" }]),
        };
        widgets::table(ui, "gpuapps", &columns, &apps, &mut state.sort, 40.0, "Nothing is using the GPU right now",
            |a, id| if id == "app" { Key::Text(text(&a["name"]).into()) } else { Key::Num(value(a, id)) },
            |ui, a, id, width| {
                let name = text(&a["name"]);
                match id {
                    "app" => {
                        sh.icon(ui, &format!("app:{name}"), 18.0);
                        ui.add(egui::Label::new(bold(name, 14.0)).truncate());
                        if num(&a["procs"]) > 1.0 {
                            ui.label(muted(ui, format!("{} procs", num(&a["procs"]))));
                        }
                    }
                    "total" => {
                        let used = busiest(a);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            ui.add_space(3.0);
                            ui.label(RichText::new(format!("{used:.1}%")).color(if used >= 10.0 { p.accent } else { p.text }));
                            widgets::bar(ui, used / 100.0, p.accent, width);
                        });
                    }
                    _ => {
                        let v = value(a, id);
                        let shown = if id.starts_with('u') { (v >= 0.05).then(|| format!("{v:.1}%")) } else { (v > 0.0).then(|| bytes(v)) };
                        match shown {
                            Some(s) => ui.label(s),
                            None => ui.label(muted(ui, "–")),
                        };
                    }
                }
            });
    });
}
