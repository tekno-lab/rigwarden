//! Prototype: the Memory page drawn natively (egui), without a web view. Opened with --native.
//! It reads the same payloads the web page gets, so both show the same numbers.
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke};
use serde_json::{json, Value};

use crate::monitor;

const COLORS: [u32; 9] = [0x5b8def, 0xe0a63a, 0x35b7a6, 0x8fbf4d, 0x9b7be8, 0xd9608f, 0x4cae6e, 0xd98352, 0x6b7385];
// the same tokens as web/app.css (dark)
const BG: Color32 = Color32::from_rgb(0x0b, 0x0f, 0x16);
const SIDE: Color32 = Color32::from_rgb(0x0e, 0x13, 0x1c);
const PANEL: Color32 = Color32::from_rgb(0x13, 0x1a, 0x24);
const PANEL2: Color32 = Color32::from_rgb(0x1a, 0x22, 0x2e);
const PANEL3: Color32 = Color32::from_rgb(0x22, 0x2c, 0x3a);
const LINE: Color32 = Color32::from_rgb(0x24, 0x30, 0x41);
const TEXT: Color32 = Color32::from_rgb(0xe8, 0xee, 0xf6);
const MUTED: Color32 = Color32::from_rgb(0x87, 0x94, 0xa7);
const ACCENT: Color32 = Color32::from_rgb(0x5b, 0x8c, 0xff);
const OK: Color32 = Color32::from_rgb(0x34, 0xc3, 0x8f);
const WARN: Color32 = Color32::from_rgb(0xf2, 0xb4, 0x41);
const BAD: Color32 = Color32::from_rgb(0xef, 0x6a, 0x64);
const NAV: [&str; 9] = ["Memory", "Health", "Limiter", "Network", "GPU", "Installs", "Storage", "Events", "Settings"];

fn style(ctx: &egui::Context) {
    // Windows' own UI font, as on the web page; egui's built-in one stays as the fallback
    if let Ok(font) = std::fs::read(format!("{}\\Fonts\\segoeui.ttf", std::env::var("WINDIR").unwrap_or_default())) {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("segoe".into(), egui::FontData::from_owned(font).into());
        fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "segoe".into());
        ctx.set_fonts(fonts);
    }
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        let v = &mut s.visuals;
        v.override_text_color = Some(TEXT);
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.extreme_bg_color = PANEL2;
        v.faint_bg_color = PANEL2;
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        for (w, fill, border) in [(&mut v.widgets.inactive, PANEL2, LINE), (&mut v.widgets.hovered, PANEL3, ACCENT), (&mut v.widgets.active, PANEL3, ACCENT)] {
            w.weak_bg_fill = fill;
            w.bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, border);
            w.corner_radius = CornerRadius::same(9);
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    });
}

fn card<R>(ui: &mut egui::Ui, title: &str, sub: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).corner_radius(16).inner_margin(egui::Margin::symmetric(20, 18)).show(ui, |ui| {
        ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).size(15.0).strong());
        if !sub.is_empty() {
            ui.label(RichText::new(sub).size(12.5).color(MUTED));
        }
        add(ui)
        })
        .inner
    })
    .inner
}

fn stat(ui: &mut egui::Ui, label: &str, value: String) {
    egui::Frame::new().fill(PANEL2).corner_radius(11).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(100.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(RichText::new(label).size(11.5).color(MUTED));
            ui.label(RichText::new(value).size(14.0).strong());
        });
    });
}

fn gauge(ui: &mut egui::Ui, percent: f64) {
    let (area, response) = ui.allocate_exact_size(egui::vec2(176.0, 176.0), Sense::hover());
    let (paint, centre) = (ui.painter(), area.center());
    let ring = |to: f64, colour: Color32| {
        let points = (0..=90).map(|i| {
            let a = (i as f64 / 90.0 * to / 100.0 * std::f64::consts::TAU - std::f64::consts::FRAC_PI_2) as f32;
            centre + 74.0 * egui::vec2(a.cos(), a.sin())
        });
        paint.add(egui::Shape::line(points.collect(), Stroke::new(13.0, colour)));
    };
    ring(100.0, PANEL3);
    ring(percent, if percent >= 85.0 { BAD } else if percent >= 70.0 { WARN } else { OK });
    paint.text(centre - egui::vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, format!("{percent:.0}%"), egui::FontId::proportional(38.0), TEXT);
    paint.text(centre + egui::vec2(0.0, 22.0), egui::Align2::CENTER_CENTER, "in use", egui::FontId::proportional(12.5), MUTED);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{percent:.0}% of memory in use")));
}

const RANGES: [&str; 6] = ["5m", "15m", "1h", "6h", "24h", "3d"];

fn color(i: usize) -> Color32 {
    let c = COLORS[i % COLORS.len()];
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn bytes(v: f64) -> String {
    if v >= 1_073_741_824.0 {
        format!("{:.2} GB", v / 1_073_741_824.0)
    } else {
        format!("{:.0} MB", v / 1_048_576.0)
    }
}

struct Page {
    now: Value,
    history: Value,
    range: &'static str,
    filter: String,
    note: String,
    fetched: Option<Instant>,
    ask_kill: Option<String>,
}

impl Page {
    fn chart(&self, ui: &mut egui::Ui) {
        let h = &self.history;
        let (start, end) = (h["start"].as_f64().unwrap_or(0.0), h["end"].as_f64().unwrap_or(1.0));
        let (total, bucket) = (h["total"].as_f64().unwrap_or(1.0).max(1.0), h["bucket"].as_f64().unwrap_or(5.0));
        let (area, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 250.0), Sense::hover());
        let paint = ui.painter_at(area);
        paint.rect_filled(area, 6.0, ui.visuals().extreme_bg_color);
        let x = |t: f64| area.left() + ((t - start) / (end - start).max(1.0)) as f32 * area.width();
        let empty = Vec::new();
        let times = h["t"].as_array().unwrap_or(&empty);
        let series = h["series"].as_array().unwrap_or(&empty);
        let mut hovered = None;
        for quarter in 1..=4 {
            let y = area.bottom() - area.height() * quarter as f32 / 4.0;
            paint.hline(area.x_range(), y, Stroke::new(1.0, LINE));
            paint.text(egui::pos2(area.left() + 6.0, y + 2.0), egui::Align2::LEFT_TOP, bytes(total * quarter as f64 / 4.0), egui::FontId::proportional(11.5), MUTED);
        }
        for (i, t) in times.iter().enumerate() {
            // one column per time slot; gaps stay empty, as on the web page
            let t = t.as_f64().unwrap_or(0.0);
            let (left, right) = (x(t), x(t + bucket).max(x(t) + 1.0));
            let mut bottom = area.bottom();
            for (n, s) in series.iter().enumerate() {
                let height = (s["v"][i].as_f64().unwrap_or(0.0) / total) as f32 * area.height();
                paint.rect_filled(egui::Rect::from_min_max(egui::pos2(left, bottom - height), egui::pos2(right, bottom)), 0.0, color(n));
                bottom -= height;
            }
            if response.hover_pos().is_some_and(|p| p.x >= left && p.x < right) {
                hovered = Some(i);
            }
        }
        if let Some(i) = hovered {
            response.on_hover_ui_at_pointer(|ui| {
                for (n, s) in series.iter().enumerate() {
                    ui.colored_label(color(n), format!("{}  {}", s["name"].as_str().unwrap_or(""), bytes(s["v"][i].as_f64().unwrap_or(0.0))));
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            for (n, s) in series.iter().enumerate() {
                ui.colored_label(color(n), format!("■ {}", s["name"].as_str().unwrap_or("")));
            }
        });
    }

    fn table(&mut self, ui: &mut egui::Ui) {
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter apps…").desired_width(260.0).margin(egui::Margin::symmetric(10, 6)));
        let needle = self.filter.to_lowercase();
        let empty = Vec::new();
        let apps: Vec<&Value> = self.now["apps"].as_array().unwrap_or(&empty).iter().filter(|a| a["name"].as_str().is_some_and(|n| n.contains(&needle))).collect();
        let most = apps.iter().filter_map(|a| a["rss"].as_f64()).fold(1.0, f64::max);
        let (mut trim, mut kill) = (None, None);
        // fixed column shares, so numbers do not jump about as they change
        let w = ui.available_width() - 40.0;
        let widths = [w * 0.34, w * 0.24, w * 0.12, w * 0.10, w * 0.20];
        let row = |ui: &mut egui::Ui, cells: &mut dyn FnMut(&mut egui::Ui, usize)| {
            ui.horizontal(|ui| {
                for (i, width) in widths.iter().enumerate() {
                    let layout = if i == 4 { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) };
                    ui.allocate_ui_with_layout(egui::vec2(*width, 30.0), layout, |ui| {
                        ui.set_min_width(*width);
                        cells(ui, i);
                    });
                }
            });
            ui.separator();
        };
        row(ui, &mut |ui, i| {
            ui.label(RichText::new(["APP", "MEMORY", "Δ 5 MIN", "PROCESSES", "ACTIONS"][i]).size(11.5).strong().color(MUTED));
        });
        if apps.is_empty() {
            ui.label(RichText::new(if needle.is_empty() { "Reading processes…" } else { "No app matches the filter." }).color(MUTED));
        }
        for a in &apps {
            let name = a["name"].as_str().unwrap_or("");
            let (rss, change) = (a["rss"].as_f64().unwrap_or(0.0), a["d5"].as_f64().unwrap_or(0.0));
            row(ui, &mut |ui, i| match i {
                0 => {
                    let series = self.history["series"].as_array().and_then(|s| s.iter().position(|s| s["name"] == name));
                    ui.colored_label(series.map_or(PANEL3, color), "■");
                    ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
                }
                1 => {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(bytes(rss));
                        let (bar, _) = ui.allocate_exact_size(egui::vec2((widths[1] - 30.0).max(40.0), 4.0), Sense::hover());
                        ui.painter().rect_filled(bar, 2.0, PANEL3);
                        ui.painter().rect_filled(egui::Rect::from_min_size(bar.min, egui::vec2(bar.width() * (rss / most) as f32, 4.0)), 2.0, ACCENT);
                    });
                }
                2 => {
                    // sign as well as colour
                    let colour = if change.abs() < 1_048_576.0 { MUTED } else if change < 0.0 { OK } else { BAD };
                    ui.colored_label(colour, format!("{}{}", if change < 0.0 { "−" } else { "+" }, bytes(change.abs())));
                }
                3 => {
                    ui.label(a["procs"].to_string());
                }
                _ => {
                    if ui.add_enabled(a["protected"] != true, egui::Button::new(RichText::new("Kill").color(BAD))).on_disabled_hover_text("Protected: this app cannot be ended").clicked() {
                        kill = Some(name.to_string());
                    }
                    if ui.button("Trim").on_hover_text("Ask Windows to take back this app's idle memory").clicked() {
                        trim = Some(name.to_string());
                    }
                }
            });
        }
        if let Some(name) = trim {
            let (freed, ok, _) = monitor::trim_apps(Some(&name));
            self.note = format!("Trimmed {ok} process(es) of {name}, freed {}", bytes(freed as f64));
            self.fetched = None;
        }
        if kill.is_some() {
            self.ask_kill = kill;
        }
    }

    fn confirm_kill(&mut self, ctx: &egui::Context) {
        let Some(name) = self.ask_kill.clone() else { return };
        egui::Modal::new(egui::Id::unique("kill")).show(ctx, |ui| {
            ui.label(format!("End {name}? Unsaved work in it will be lost."));
            ui.horizontal(|ui| {
                if ui.button("End it").clicked() {
                    let pids: Vec<u32> = monitor::app_detail(&name)["procs"].as_array().into_iter().flatten().filter_map(|p| p["pid"].as_u64()).map(|p| p as u32).collect();
                    self.note = format!("Ended {} process(es) of {name}", monitor::kill_procs(&pids));
                    self.ask_kill = None;
                    self.fetched = None;
                }
                if ui.button("Cancel").clicked() {
                    self.ask_kill = None;
                }
            });
        });
    }
}

impl eframe::App for Page {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if self.fetched.is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) {
            self.now = monitor::now_payload();
            self.history = monitor::history(self.range, None).unwrap_or_else(|_| json!({}));
            self.fetched = Some(Instant::now());
        }
        ui.ctx().request_repaint_after(Duration::from_secs(2));
        let sys = self.now["sys"].clone();
        let n = |k: &str| sys[k].as_f64().unwrap_or(0.0);
        egui::Panel::left("nav").exact_size(220.0).resizable(false).frame(egui::Frame::new().fill(SIDE).inner_margin(egui::Margin::symmetric(12, 18))).show(ui, |ui| {
            ui.label(RichText::new("RigWarden").size(18.0).strong());
            ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"), " · native prototype")).size(11.5).color(MUTED));
            ui.add_space(12.0);
            for (i, page) in NAV.iter().enumerate() {
                let item = egui::Button::selectable(i == 0, RichText::new(*page).strong()).min_size(egui::vec2(196.0, 34.0));
                ui.add_enabled(i == 0, item).on_disabled_hover_text("Not rebuilt yet: use the normal window");
            }
        });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(32, 24))).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(1500.0);
                ui.spacing_mut().item_spacing.y = 16.0;
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(RichText::new("Memory").size(27.0).strong());
                        ui.label(RichText::new("What is using your RAM right now, and what used it over time.").color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let optimize = egui::Button::new(RichText::new("Optimize now").strong().color(Color32::WHITE)).fill(ACCENT).min_size(egui::vec2(130.0, 34.0));
                        if ui.add(optimize).on_hover_text("Ask Windows to reclaim idle memory from every process it can reach").clicked() {
                            let (freed, ok, _) = monitor::trim_apps(None);
                            self.note = format!("Trimmed {ok} processes, freed {}", bytes(freed as f64));
                            self.fetched = None;
                        }
                        for r in RANGES.iter().rev() {
                            if ui.selectable_label(self.range == *r, *r).clicked() {
                                self.range = r;
                                self.fetched = None;
                            }
                        }
                    });
                });
                if !self.note.is_empty() {
                    ui.colored_label(OK, &self.note);
                }
                ui.horizontal_top(|ui| {
                    ui.allocate_ui(egui::vec2(300.0, 0.0), |ui| {
                        ui.set_width(300.0);
                        card(ui, "System memory", &format!("{} installed", bytes(n("total"))), |ui| {
                            ui.vertical_centered(|ui| gauge(ui, n("percent")));
                            egui::Grid::new("stats").spacing([10.0, 10.0]).show(ui, |ui| {
                                stat(ui, "Used", bytes(n("used")));
                                stat(ui, "Available", bytes(n("avail")));
                                ui.end_row();
                                stat(ui, "Commit", bytes(n("commit_used")));
                                stat(ui, "Commit limit", bytes(n("commit_limit")));
                            });
                        });
                    });
                    ui.vertical(|ui| card(ui, "What used RAM, and when", "Top apps stacked over time · hover for exact values", |ui| self.chart(ui)));
                });
                card(ui, "Apps", "Memory = working set, grouped by executable", |ui| self.table(ui));
            });
        });
        self.confirm_kill(ui.ctx());
    }
}

/// Run the window on the calling (main) thread until it is closed.
pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1100.0, 800.0]).with_maximized(true),
        ..Default::default()
    };
    eframe::run_native(
        "RigWarden (native prototype)",
        options,
        Box::new(|cc| {
            style(&cc.egui_ctx);
            Ok(Box::new(Page { now: json!({}), history: json!({}), range: "1h", filter: String::new(), note: String::new(), fetched: None, ask_kill: None }))
        }),
    )
}
