//! Network: throughput, devices on the local network, apps, limits and connections.
use std::collections::{BTreeMap, HashSet};

use eframe::egui::{self, Color32, RichText, Ui};
use serde_json::{json, Value};

use super::widgets::{self, bold, bytes, col, ic, list, muted, num, pal, text, Key, Sort, Width};
use super::{limits, Shell};
use crate::{monitor, procs};

const DOWN: Color32 = Color32::from_rgb(0x5b, 0x8c, 0xff);
const UP: Color32 = Color32::from_rgb(0xf5, 0x9f, 0x45);

pub struct State {
    devices: Sort,
    apps: Sort,
    conns: Sort,
    filter: String,
    listening: bool,
    /// (MAC, name being typed) while a device is renamed.
    renaming: Option<(String, String)>,
    limit_app: String,
    block: bool,
    rate: String,
    mbps: bool,
    rules: Sort,
}

impl Default for State {
    fn default() -> State {
        State {
            devices: widgets::sort_by("ip", false),
            apps: widgets::sort_by("bw", true),
            conns: widgets::sort_by("app", false),
            filter: String::new(),
            listening: false,
            renaming: None,
            limit_app: String::new(),
            block: false,
            rate: "1".into(),
            mbps: true,
            rules: Sort::default(),
        }
    }
}

fn speed(b: f64) -> String {
    if b >= 1_048_576.0 * 0.95 {
        format!("{:.2} MB/s", b / 1_048_576.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB/s", b / 1024.0)
    } else {
        format!("{b:.0} B/s")
    }
}

fn limit_rate(kbps: f64) -> String {
    if kbps >= 1000.0 {
        format!("{:.*} Mbps", usize::from(kbps % 1000.0 != 0.0), kbps / 1000.0)
    } else {
        format!("{kbps:.0} Kbps")
    }
}

/// Apps whose processes are never offered for ending or limiting.
fn off_limits(name: &str) -> bool {
    monitor::protected(&name.to_lowercase()) || name.eq_ignore_ascii_case(&monitor::self_name())
}

fn add_rule(sh: &mut Shell, name: String, block: bool, kbps: u64) {
    let rule = json!({"name": name, "mode": if block { "block" } else { "throttle" }, "kbps": kbps});
    sh.act("/api/netrule", json!({"action": "add", "rule": rule}), |_| "Network limit applied".into());
}

fn ask_block(sh: &mut Shell, name: String) {
    let question = format!("Block {name} from the internet?\n\nA Windows Firewall rule will be created (outbound). It stays active until you delete it here. Needs administrator rights.");
    sh.ask(question, "Block", move |sh| add_rule(sh, name, true, 0));
}

fn ask_end_process(sh: &mut Shell, pid: u64, name: &str) {
    sh.ask(format!("End process {pid} ({name})?\n\nUnsaved work in it will be lost."), "End it", move |sh| {
        sh.act("/api/kill", json!({"pid": pid}), |_| "Process ended".into());
    });
}

pub fn show(state: &mut State, ui: &mut Ui, sh: &mut Shell) {
    let mut on = false;
    widgets::header(ui, "Network", "Live connections per app, bandwidth, devices on your local network, and per-app limits. Nothing runs in the background while this is off.",
        |ui| on = super::module_switch(ui, sh, "network"));
    if !on {
        widgets::empty(ui, "Turn the switch on to start watching connections and scanning your local network (ping sweep of your own subnet every 2 minutes).");
        return;
    }
    let data = sh.get("/api/net", 2);
    if data.is_null() {
        widgets::empty(ui, "Reading the network…");
        return;
    }
    let last = list(&data["rate"]).last().cloned().unwrap_or_else(|| json!([0, 0, 0]));
    let established = list(&data["conns"]).iter().filter(|c| c["st"] == "ESTABLISHED").count();
    widgets::stats(ui, &[
        ("Download", speed(num(&last[1]))),
        ("Upload", speed(num(&last[2]))),
        ("Established connections", established.to_string()),
        ("Session total", format!("↓ {} · ↑ {}", bytes(num(&data["total_down"])), bytes(num(&data["total_up"])))),
    ]);
    throughput(ui, &data);
    devices(state, ui, sh, &data);
    apps(state, ui, sh, &data);
    rules(state, ui, sh, &data);
    connections(state, ui, sh, &data);
    rename_box(state, sh);
}

fn throughput(ui: &mut Ui, data: &Value) {
    widgets::card(ui, |ui| {
        ui.label(bold("Throughput", 16.0));
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.label(muted(ui, "Whole machine, last 5 minutes ·"));
            widgets::dot(ui, DOWN);
            ui.label(muted(ui, "download"));
            widgets::dot(ui, UP);
            ui.label(muted(ui, "upload"));
        });
        let rate = list(&data["rate"]);
        let top = widgets::nice_max(rate.iter().map(|r| num(&r[1]).max(num(&r[2]))).fold(50.0 * 1024.0, f64::max) * 1.1);
        let (plot, _) = widgets::frame_chart(ui, 120.0, 72.0, 4.0, top, speed);
        for (column, color) in [(1, DOWN), (2, UP)] {
            let points = rate.iter().enumerate().map(|(i, r)| {
                egui::pos2(plot.left() + i as f32 / (rate.len().max(2) - 1) as f32 * plot.width(), plot.bottom() - (num(&r[column]) / top) as f32 * plot.height())
            });
            widgets::polyline(ui, points.collect(), color, 1.8);
        }
    });
}

fn devices(state: &mut State, ui: &mut Ui, sh: &mut Shell, data: &Value) {
    let p = pal(ui);
    widgets::card(ui, |ui| {
        let devices: Vec<&Value> = list(&data["devices"]).iter().collect();
        let online = devices.iter().filter(|d| d["online"] == true).count();
        let scanning = data["scanning"] == true;
        let mut about = format!("{online} online, {} known", devices.len());
        if !text(&data["subnet"]).is_empty() {
            about = format!("{} · {about}", text(&data["subnet"]));
        }
        if scanning {
            about += " · scanning…";
        } else if num(&data["scan_finished"]) > 0.0 {
            about += &format!(" · last scan {}", widgets::clock(num(&data["scan_finished"])));
        }
        ui.horizontal(|ui| {
            ui.vertical(|ui| widgets::title(ui, "Devices on your network", &about));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!scanning, egui::Button::new("Scan now")).clicked() {
                    sh.act("/api/net/scan", json!({}), |_| "Scanning your network…".into());
                }
            });
        });
        let name_of = |d: &Value| {
            for key in ["label", "host"] {
                if !text(&d[key]).is_empty() {
                    return text(&d[key]).to_string();
                }
            }
            let vendor = text(&d["vendor"]);
            if vendor.is_empty() { "Unknown device".to_string() } else { format!("{vendor} device") }
        };
        let oldest = devices.iter().map(|d| num(&d["first_seen"])).fold(f64::MAX, f64::min);
        let now = crate::win::now();
        let columns = [
            col("dev", "Device", Width::Flex(1.0)).fixed(),
            col("ip", "IP", Width::Px(120.0)),
            col("mac", "MAC", Width::Px(150.0)),
            col("vendor", "Vendor", Width::Px(160.0)).off(),
            col("kind", "Type", Width::Px(160.0)).off(),
            col("status", "Status", Width::Px(170.0)),
            col("first", "First seen", Width::Px(100.0)).fixed(),
        ];
        let ip_number = |d: &Value| text(&d["ip"]).split('.').fold(0.0, |a, b| a * 256.0 + b.parse::<f64>().unwrap_or(0.0));
        widgets::table(ui, "devices", &columns, &devices, &mut state.devices, 56.0, "No devices found yet.",
            |d, id| match id {
                "dev" => Key::Text(name_of(d).to_lowercase()),
                "ip" => Key::Num(ip_number(d)),
                "status" => Key::Num(f64::from(u8::from(d["online"] == true))),
                "first" => Key::Num(num(&d["first_seen"])),
                _ => Key::Text(text(&d[id]).to_string()),
            },
            |ui, d, id, _| match id {
                "dev" => {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add_space(8.0);
                        let name = name_of(d);
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(bold(&name, 14.0)).truncate());
                            if ui.add(egui::Button::new(widgets::glyph(ic::PENCIL, 12.0).color(p.muted)).frame(false)).on_hover_text("Give this device your own name").clicked() {
                                state.renaming = Some((text(&d["mac"]).into(), text(&d["label"]).into()));
                            }
                        });
                        let (kind, vendor) = (text(&d["kind"]), text(&d["vendor"]));
                        let mut about: Vec<&str> = [kind].into_iter().filter(|s| !s.is_empty()).collect();
                        if !vendor.is_empty() && !name.starts_with(vendor) {
                            about.push(vendor);
                        }
                        for (flag, word) in [("me", "this PC"), ("gateway", "router"), ("random", "private MAC")] {
                            if d[flag] == true {
                                about.push(word);
                            }
                        }
                        if num(&d["first_seen"]) - oldest > 600.0 && now - num(&d["first_seen"]) < 86400.0 {
                            about.push("NEW");
                        }
                        ui.add(egui::Label::new(muted(ui, about.join(" · "))).truncate());
                    });
                }
                "status" => {
                    let online = d["online"] == true;
                    widgets::dot(ui, if online { p.ok } else { p.muted });
                    ui.label(if online { "Online".to_string() } else { format!("Last seen {}", widgets::day_time(num(&d["last_seen"]))) });
                }
                "first" => {
                    ui.label(muted(ui, widgets::day(num(&d["first_seen"]))));
                }
                _ => {
                    ui.add(egui::Label::new(text(&d[id])).truncate());
                }
            });
    });
}

#[derive(Default)]
struct Used {
    name: String,
    conns: u64,
    hosts: HashSet<String>,
    down: f64,
    up: f64,
    rx: f64,
    tx: f64,
}

/// One row per app: its connections plus, with administrator rights, its bandwidth.
fn by_app(data: &Value) -> Vec<Used> {
    let mut all: BTreeMap<String, Used> = BTreeMap::new();
    for c in list(&data["conns"]) {
        let udp = c["proto"] == "UDP";
        if (c["st"] != "ESTABLISHED" && !udp) || (udp && text(&c["r"]).is_empty()) {
            continue;
        }
        let name = text(&c["proc"]).to_string();
        let a = all.entry(name.clone()).or_insert_with(|| Used { name, ..Used::default() });
        a.conns += 1;
        if !text(&c["r"]).is_empty() {
            a.hosts.insert(text(&c["r"]).to_string());
        }
    }
    for b in list(&data["bw"]["apps"]) {
        let name = text(&b["name"]).to_string();
        let a = all.entry(name.clone()).or_insert_with(|| Used { name, ..Used::default() });
        (a.down, a.up, a.rx, a.tx) = (num(&b["down"]), num(&b["up"]), num(&b["rx"]), num(&b["tx"]));
    }
    all.into_values().filter(|a| a.conns > 0 || a.rx + a.tx > 0.0).collect()
}

fn apps(state: &mut State, ui: &mut Ui, sh: &mut Shell, data: &Value) {
    let p = pal(ui);
    widgets::card(ui, |ui| {
        widgets::title(ui, "Apps using the network", "Real-time bandwidth per app, busiest first. Click a column to sort; click an app to filter the connection list below.");
        let bandwidth = data["bw"]["available"] == true;
        if !bandwidth {
            let reason = text(&data["bw"]["reason"]);
            let message = match reason {
                "admin" => "Per-app bandwidth needs administrator rights (Windows only lets administrators watch per-process traffic).".to_string(),
                "starting" | "" => "Starting the bandwidth monitor…".to_string(),
                _ => format!("Bandwidth monitor could not start: {reason}"),
            };
            widgets::banner(ui, p.warn, "", &message, |ui| {
                if reason == "admin" && ui.button("Restart as administrator").clicked() {
                    sh.elevate();
                }
            });
        }
        let mut used = by_app(data);
        used.sort_by(|a, b| b.conns.cmp(&a.conns).then(a.name.cmp(&b.name)));
        let most = used.iter().map(|a| a.down + a.up).fold(1.0, f64::max);
        let columns = [
            col("app", "App", Width::Flex(1.0)).fixed(),
            col("bw", "Bandwidth", Width::Px(150.0)),
            col("down", "Down", Width::Px(100.0)).right(),
            col("up", "Up", Width::Px(100.0)).right(),
            col("rx", "Downloaded", Width::Px(120.0)).right(),
            col("tx", "Uploaded", Width::Px(110.0)).right(),
            col("conns", "Connections", Width::Px(120.0)).right(),
            col("hosts", "Remote hosts", Width::Px(130.0)).right().off(),
            col("limit", "Limit", Width::Px(120.0)).unsorted(),
            col("act", "Actions", Width::Px(200.0)).right().fixed().unsorted(),
        ];
        let rules = data["netrules"].clone();
        let mut filter = None;
        widgets::table(ui, "netapps", &columns, &used, &mut state.apps, 40.0, "No active connections",
            |a, id| match id {
                "app" => Key::Text(a.name.clone()),
                "bw" => Key::Num(a.down + a.up),
                "down" => Key::Num(a.down),
                "up" => Key::Num(a.up),
                "rx" => Key::Num(a.rx),
                "tx" => Key::Num(a.tx),
                "hosts" => Key::Num(a.hosts.len() as f64),
                _ => Key::Num(a.conns as f64),
            },
            |ui, a, id, width| {
                let figure = |ui: &mut Ui, value: String| {
                    ui.label(if bandwidth { RichText::new(value) } else { muted(ui, "–") });
                };
                match id {
                    "app" => {
                        sh.icon(ui, &format!("app:{}", a.name), 18.0);
                        if ui.add(egui::Label::new(bold(&a.name, 14.0)).truncate().sense(egui::Sense::click())).clicked() {
                            filter = Some(a.name.clone());
                        }
                    }
                    "bw" if bandwidth => {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            ui.add_space(3.0);
                            ui.label(RichText::new(speed(a.down + a.up)).color(if a.down + a.up > 10240.0 { p.accent } else { p.text }));
                            widgets::bar(ui, (a.down + a.up) / most, p.accent, width);
                        });
                    }
                    "bw" => figure(ui, String::new()),
                    "down" => figure(ui, speed(a.down)),
                    "up" => figure(ui, speed(a.up)),
                    "rx" => figure(ui, bytes(a.rx)),
                    "tx" => figure(ui, bytes(a.tx)),
                    "conns" => {
                        ui.label(a.conns.to_string());
                    }
                    "hosts" => {
                        ui.label(a.hosts.len().to_string());
                    }
                    "limit" => {
                        for rule in list(&rules).iter().filter(|r| r["name"] == a.name.as_str()) {
                            let what = if rule["mode"] == "block" { "blocked".to_string() } else { format!("↑ {}", limit_rate(num(&rule["kbps"]))) };
                            widgets::badge(ui, &what, if rule["enabled"] == true { p.warn } else { p.muted });
                        }
                    }
                    _ => {
                        if !off_limits(&a.name) {
                            if widgets::danger(ui, "Kill").clicked() {
                                sh.end_app(a.name.clone(), procs::list().iter().filter(|x| x.name.eq_ignore_ascii_case(&a.name)).count() as u64);
                            }
                            if ui.button("Block").clicked() {
                                ask_block(sh, a.name.clone());
                            }
                            if ui.button("Limit").clicked() {
                                state.limit_app = a.name.clone();
                                state.block = false;
                                sh.toast("Set the upload limit under Network limits below");
                            }
                        }
                    }
                }
            });
        if let Some(name) = filter {
            state.filter = name;
        }
    });
}

fn rules(state: &mut State, ui: &mut Ui, sh: &mut Shell, data: &Value) {
    let p = pal(ui);
    let now = sh.get("/api/now", 2);
    widgets::card(ui, |ui| {
        widgets::title(ui, "Network limits", "Throttle caps an app's upload speed (Windows QoS; re-applied by RigWarden each start). Block cuts its internet access with a firewall rule that stays until you remove it here. Windows can't limit download speed natively. Both need administrator rights.");
        if data["admin"] != true {
            widgets::banner(ui, p.warn, "", "Administrator rights are needed to create network limits.", |ui| {
                if ui.button("Restart as administrator").clicked() {
                    sh.elevate();
                }
            });
        }
        let rules: Vec<&Value> = list(&data["netrules"]).iter().collect();
        let columns = [
            col("on", "Enforced", Width::Px(120.0)).fixed(),
            col("app", "App", Width::Flex(1.0)).fixed(),
            col("mode", "Mode", Width::Px(150.0)).fixed(),
            col("rate", "Rate", Width::Px(110.0)).fixed(),
            col("status", "Status", Width::Flex(1.0)).fixed(),
            col("del", "", Width::Px(100.0)).right().fixed().unsorted(),
        ];
        widgets::table(ui, "netrules", &columns, &rules, &mut state.rules, 40.0, "No network limits yet.",
            |r, id| match id {
                "rate" => Key::Num(num(&r["kbps"])),
                "mode" => Key::Text(text(&r["mode"]).into()),
                _ => Key::Text(text(&r["name"]).into()),
            },
            |ui, r, id, _| {
                let (rule, name, block) = (text(&r["id"]).to_string(), text(&r["name"]), r["mode"] == "block");
                match id {
                    "on" => {
                        let mut on = r["enabled"] == true;
                        if widgets::switch(ui, &mut on, "Enforce this limit").changed() {
                            sh.act("/api/netrule", json!({"action": "toggle", "id": rule, "enabled": on}), |_| String::new());
                        }
                        ui.label(muted(ui, if on { "Active" } else { "Paused" }));
                    }
                    "app" => {
                        sh.icon(ui, &format!("app:{name}"), 18.0);
                        ui.add(egui::Label::new(bold(name, 14.0)).truncate());
                    }
                    "mode" => {
                        ui.label(if block { "Block internet" } else { "Throttle upload" });
                    }
                    "rate" => {
                        ui.label(if block { "—".to_string() } else { limit_rate(num(&r["kbps"])) });
                    }
                    "status" => {
                        let status = text(&r["status"]);
                        if status.is_empty() {
                            ui.label(muted(ui, if r["enabled"] == true { "applied" } else { "" }));
                        } else {
                            ui.add(egui::Label::new(RichText::new(status).color(p.bad)).truncate()).on_hover_text(status);
                        }
                    }
                    _ => {
                        if widgets::danger(ui, "Delete").clicked() {
                            sh.act("/api/netrule", json!({"action": "delete", "id": rule}), |_| "Limit removed".into());
                        }
                    }
                }
            });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.vertical(|ui| {
                ui.label(muted(ui, "App (executable)"));
                limits::app_picker(&mut state.limit_app, ui, sh, &now);
            });
            ui.vertical(|ui| {
                ui.label(muted(ui, "Mode"));
                egui::ComboBox::from_id_salt("mode").width(150.0).selected_text(if state.block { "Block internet" } else { "Throttle upload" }).show_ui(ui, |ui| {
                    ui.selectable_value(&mut state.block, false, "Throttle upload");
                    ui.selectable_value(&mut state.block, true, "Block internet");
                });
            });
            if !state.block {
                ui.vertical(|ui| {
                    ui.label(muted(ui, "Upload limit"));
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut state.rate).desired_width(72.0).margin(egui::Margin::symmetric(10, 6)));
                        egui::ComboBox::from_id_salt("rate").width(72.0).selected_text(if state.mbps { "Mbps" } else { "Kbps" }).show_ui(ui, |ui| {
                            ui.selectable_value(&mut state.mbps, true, "Mbps");
                            ui.selectable_value(&mut state.mbps, false, "Kbps");
                        });
                    });
                });
            }
            ui.vertical(|ui| {
                ui.add_space(24.0);
                if widgets::primary(ui, "Add limit").clicked() {
                    let name = state.limit_app.trim().to_lowercase();
                    let value: f64 = state.rate.trim().parse().unwrap_or(0.0);
                    if name.is_empty() {
                        sh.toast("Choose an app");
                    } else if state.block {
                        ask_block(sh, name);
                        state.limit_app.clear();
                    } else if !value.is_finite() || value <= 0.0 {
                        sh.toast("Enter a rate");
                    } else {
                        add_rule(sh, name, false, ((value * if state.mbps { 1000.0 } else { 1.0 }).round() as u64).max(8));
                        state.limit_app.clear();
                    }
                }
            });
        });
    });
}

fn connections(state: &mut State, ui: &mut Ui, sh: &mut Shell, data: &Value) {
    widgets::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(bold("Connections", 16.0));
            ui.add(egui::TextEdit::singleline(&mut state.filter).hint_text("Filter by app, IP, host, port…").desired_width(280.0).margin(egui::Margin::symmetric(10, 6)));
            ui.checkbox(&mut state.listening, "show listening ports");
        });
        let needle = state.filter.trim().to_lowercase();
        let shown: Vec<&Value> = list(&data["conns"])
            .iter()
            .filter(|c| state.listening || c["st"] != "LISTEN")
            .filter(|c| needle.is_empty() || format!("{} {}:{} {}:{} {} {}", text(&c["proc"]), text(&c["l"]), num(&c["lp"]), text(&c["r"]), num(&c["rp"]), text(&c["host"]), text(&c["st"])).to_lowercase().contains(&needle))
            .take(400)
            .collect();
        let columns = [
            col("app", "App", Width::Flex(1.0)).fixed(),
            col("proto", "Proto", Width::Px(70.0)),
            col("pid", "PID", Width::Px(80.0)).off(),
            col("local", "Local", Width::Flex(1.0)),
            col("remote", "Remote", Width::Flex(1.6)),
            col("state", "State", Width::Px(130.0)),
            col("act", "", Width::Px(80.0)).right().fixed().unsorted(),
        ];
        widgets::table(ui, "conns", &columns, &shown, &mut state.conns, 34.0, "No connections",
            |c, id| match id {
                "pid" => Key::Num(num(&c["pid"])),
                "proto" => Key::Text(text(&c["proto"]).into()),
                "local" => Key::Text(format!("{}:{}", text(&c["l"]), num(&c["lp"]))),
                "remote" => Key::Text(format!("{}:{}", text(&c["r"]), num(&c["rp"]))),
                "state" => Key::Text(text(&c["st"]).into()),
                _ => Key::Text(format!("{} {}", text(&c["proc"]), u8::from(c["st"] != "ESTABLISHED"))),
            },
            |ui, c, id, _| {
                let name = text(&c["proc"]);
                match id {
                    "app" => {
                        sh.icon(ui, &format!("app:{name}"), 18.0);
                        ui.add(egui::Label::new(name).truncate());
                    }
                    "proto" => {
                        ui.label(muted(ui, text(&c["proto"])));
                    }
                    "pid" => {
                        ui.label(num(&c["pid"]).to_string());
                    }
                    "local" => {
                        ui.add(egui::Label::new(format!("{}:{}", text(&c["l"]), num(&c["lp"]))).truncate());
                    }
                    "remote" => {
                        if text(&c["r"]).is_empty() {
                            ui.label(muted(ui, "—"));
                        } else {
                            let mut to = format!("{}:{}", text(&c["r"]), num(&c["rp"]));
                            if !text(&c["host"]).is_empty() {
                                to += &format!("  {}", text(&c["host"]));
                            }
                            if c["scope"] == "lan" {
                                to += "  · LAN";
                            }
                            ui.add(egui::Label::new(&to).truncate()).on_hover_text(&to);
                        }
                    }
                    "state" => {
                        ui.label(muted(ui, text(&c["st"])));
                    }
                    _ => {
                        if num(&c["pid"]) > 4.0 && !off_limits(name) && widgets::danger(ui, "End").on_hover_text(format!("End process {}", num(&c["pid"]))).clicked() {
                            ask_end_process(sh, num(&c["pid"]) as u64, name);
                        }
                    }
                }
            });
    });
}

fn rename_box(state: &mut State, sh: &mut Shell) {
    let Some((mac, mut name)) = state.renaming.take() else { return };
    let mut keep = true;
    let modal = widgets::modal(&sh.ctx.clone(), "rename", |ui| {
        ui.label("Name for this device (leave empty to clear):");
        let field = ui.add(egui::TextEdit::singleline(&mut name).desired_width(320.0).margin(egui::Margin::symmetric(10, 6)));
        field.request_focus();
        let entered = ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal(|ui| {
            if widgets::primary(ui, "Save").clicked() || entered {
                sh.act("/api/net/label", json!({"mac": mac, "label": name}), |_| String::new());
                keep = false;
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
    });
    if keep && !modal.should_close() {
        state.renaming = Some((mac, name));
    }
}
