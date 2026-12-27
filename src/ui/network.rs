//! Network: throughput, devices on the local network, apps, limits and connections.
use std::collections::{BTreeMap, HashSet};

use eframe::egui::{self, Color32, RichText, Ui};
use serde_json::{json, Value};

use super::widgets::{self, bold, bytes, col, list, muted, num, pal, text, Key, Sort, Width};
use super::{limits, Shell};
use crate::{monitor, procs};

const DOWN: Color32 = Color32::from_rgb(0x5b, 0x8c, 0xff);
const UP: Color32 = Color32::from_rgb(0xf5, 0x9f, 0x45);

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Apps,
    Devices,
    Limits,
    Connections,
}

/// Connection states that can be filtered: what `state_word` says, and the checkbox's label.
const STATES: [(&str, &str); 6] = [
    ("Connected", "Connected (established)"),
    ("Waiting for others", "Waiting (listening)"),
    ("Connecting", "Connecting"),
    ("Just ended", "Just ended (time wait)"),
    ("Closing", "Closing"),
    ("Open", "Open (UDP)"),
];

pub struct State {
    tab: Tab,
    /// The app whose upload limit is being typed in.
    limiting: Option<String>,
    devices: Sort,
    apps: Sort,
    conns: Sort,
    filter: String,
    /// Unticked states, as `state_word` says them.
    hidden: HashSet<&'static str>,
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
            tab: Tab::default(),
            limiting: None,
            devices: widgets::sort_by("status", true),
            apps: widgets::sort_by("bw", true),
            conns: widgets::sort_by("app", false),
            filter: String::new(),
            hidden: HashSet::from(["Waiting for others"]),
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

/// The guessed device type in everyday words; empty when there is no guess.
fn device_type(kind: &str) -> String {
    match kind {
        "Router / gateway" => "Router".into(),
        "Smart plug / IoT device" => "Smart plug".into(),
        "NAS / media server" => "Network storage".into(),
        "Linux / SSH device" => "Linux device".into(),
        "Windows PC / file server" => "Windows PC".into(),
        k if k.contains("IoT") => "Smart-home device".into(),
        k => k.replace(" (private MAC)", "").replace(" / ", " or "),
    }
}

fn state_word(state: &str) -> &'static str {
    match state {
        "ESTABLISHED" => "Connected",
        "LISTEN" => "Waiting for others",
        "SYN_SENT" | "SYN_RECV" => "Connecting",
        "TIME_WAIT" => "Just ended",
        "" => "Open",
        _ => "Closing",
    }
}

/// True with administrator rights; otherwise offers to restart with them.
fn allowed(sh: &mut Shell, data: &Value) -> bool {
    let admin = data["admin"] == true;
    if !admin {
        sh.elevate();
    }
    admin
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
    widgets::header(ui, "Network", "See which apps are using your internet, and who else is on your network.",
        |ui| on = super::module_switch(ui, sh, "network"));
    if !on {
        widgets::empty(ui, "Turn the switch on to start. Nothing is watched while it is off. While it is on, RigWarden also looks for other devices on your network every 2 minutes.");
        return;
    }
    let data = sh.get("/api/net", 2);
    if data.is_null() {
        widgets::empty(ui, "Reading the network…");
        return;
    }
    summary(ui, &data);
    tabs(state, ui, &data);
    match state.tab {
        Tab::Apps => {
            throughput(ui, &data);
            apps(state, ui, sh, &data);
        }
        Tab::Devices => devices(state, ui, sh, &data),
        Tab::Limits => rules(state, ui, sh, &data),
        Tab::Connections => connections(state, ui, sh, &data),
    }
    limit_box(state, sh);
    rename_box(state, sh);
}

fn first_scan(data: &Value) -> bool {
    num(&data["scan_finished"]) == 0.0
}

fn summary(ui: &mut Ui, data: &Value) {
    let last = list(&data["rate"]).last().cloned().unwrap_or_else(|| json!([0, 0, 0]));
    let used = by_app(data);
    // without administrator rights nobody knows each app's speed, so count the apps instead
    let (label, value) = if data["bw"]["available"] == true {
        let busiest = used.iter().max_by(|a, b| (a.down + a.up).total_cmp(&(b.down + b.up))).filter(|a| a.down + a.up > 10240.0);
        ("Busiest app right now", busiest.map_or_else(|| "All quiet".to_string(), |a| a.name.clone()))
    } else {
        ("Apps connected", used.len().to_string())
    };
    let online = list(&data["devices"]).iter().filter(|d| d["online"] == true).count();
    let online = if online == 0 && first_scan(data) { "Looking…".to_string() } else { online.to_string() };
    widgets::stats(ui, &[
        ("Downloading now", speed(num(&last[1]))),
        ("Uploading now", speed(num(&last[2]))),
        (label, value),
        ("Devices online", online),
    ]);
}

fn tabs(state: &mut State, ui: &mut Ui, data: &Value) {
    let limits = list(&data["netrules"]).len();
    let limits = if limits > 0 { format!("Limits ({limits})") } else { "Limits".to_string() };
    ui.horizontal(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(16.0, 6.0);
        ui.spacing_mut().interact_size.y = 34.0;
        for (tab, name) in [(Tab::Apps, "Apps"), (Tab::Devices, "Devices"), (Tab::Limits, limits.as_str()), (Tab::Connections, "All connections")] {
            ui.selectable_value(&mut state.tab, tab, name);
        }
    });
}

fn throughput(ui: &mut Ui, data: &Value) {
    widgets::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(bold("Last 5 minutes", 16.0));
            ui.add_space(8.0);
            widgets::dot(ui, DOWN);
            ui.label(muted(ui, "download"));
            widgets::dot(ui, UP);
            ui.label(muted(ui, "upload"));
        });
        let rate = list(&data["rate"]);
        let top = widgets::nice_max(rate.iter().map(|r| num(&r[1]).max(num(&r[2]))).fold(50.0 * 1024.0, f64::max) * 1.1);
        let (plot, _) = widgets::frame_chart(ui, 90.0, 72.0, 4.0, top, speed);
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
        let scanning = data["scanning"] == true;
        let mut about = "Everything seen on your network. Rename the ones you know, so a stranger stands out.".to_string();
        if scanning {
            about += " Looking for devices…";
        } else if num(&data["scan_finished"]) > 0.0 {
            about += &format!(" Last checked {}.", widgets::clock(num(&data["scan_finished"])));
        }
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_max_width((ui.available_width() - 140.0).max(240.0));
                widgets::title(ui, "Devices on your network", &about);
            });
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
            let kind = device_type(text(&d["kind"]));
            let vendor = text(&d["vendor"]);
            match (kind.is_empty(), vendor.is_empty()) {
                (false, _) => kind,
                (true, false) => format!("{vendor} device"),
                (true, true) => "Unknown device".to_string(),
            }
        };
        let oldest = devices.iter().map(|d| num(&d["first_seen"])).fold(f64::MAX, f64::min);
        let now = crate::win::now();
        let checking = first_scan(data);
        let columns = [
            col("dev", "Device", Width::Flex(1.0)).fixed(),
            col("status", "Status", Width::Px(220.0)),
            col("ip", "IP address", Width::Px(130.0)),
            col("mac", "Hardware (MAC) address", Width::Px(200.0)).off(),
            col("vendor", "Maker", Width::Px(160.0)).off(),
            col("first", "First seen", Width::Px(110.0)).off(),
            col("act", "", Width::Px(100.0)).right().fixed().unsorted(),
        ];
        let ip_number = |d: &Value| text(&d["ip"]).split('.').fold(0.0, |a, b| a * 256.0 + b.parse::<f64>().unwrap_or(0.0));
        widgets::table(ui, "net-devices", &columns, &devices, &mut state.devices, 56.0, "No devices found yet. Press Scan now.",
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
                            if d["me"] == true {
                                widgets::badge(ui, "This PC", p.accent);
                            }
                            if num(&d["first_seen"]) - oldest > 600.0 && now - num(&d["first_seen"]) < 86400.0 {
                                widgets::badge(ui, "New", p.warn);
                            }
                        });
                        let (kind, vendor) = (device_type(text(&d["kind"])), text(&d["vendor"]));
                        let mut about = Vec::new();
                        if !kind.is_empty() && kind != name && kind != "This PC" {
                            about.push(kind);
                        }
                        if !vendor.is_empty() && name != format!("{vendor} device") {
                            about.push(format!("made by {vendor}"));
                        }
                        if about.is_empty() && d["random"] == true {
                            about.push("hides its hardware address, as phones often do".to_string());
                        }
                        ui.add(egui::Label::new(muted(ui, about.join(" · "))).truncate());
                    });
                }
                "status" => {
                    let online = d["online"] == true;
                    widgets::dot(ui, if online { p.ok } else { p.muted });
                    ui.label(if online {
                        "Online".to_string()
                    } else if checking {
                        "Checking…".to_string()
                    } else {
                        format!("Offline since {}", widgets::day_time(num(&d["last_seen"])))
                    });
                }
                "first" => {
                    ui.label(muted(ui, widgets::day(num(&d["first_seen"]))));
                }
                "act" => {
                    if ui.button("Rename").on_hover_text("Give this device your own name").clicked() {
                        state.renaming = Some((text(&d["mac"]).into(), text(&d["label"]).into()));
                    }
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
        let bandwidth = data["bw"]["available"] == true;
        let about = if bandwidth {
            "Busiest first. Click an app's name to see what it is connected to."
        } else {
            match text(&data["bw"]["reason"]) {
                "admin" => "Click an app's name to see what it is connected to. To see how fast each app is, use Restart as administrator at the top.",
                "starting" | "" => "Starting to measure each app's speed…",
                _ => "Each app's speed cannot be measured right now.",
            }
        };
        widgets::title(ui, "Apps using the network", about);
        let mut used = by_app(data);
        used.sort_by(|a, b| b.conns.cmp(&a.conns).then(a.name.cmp(&b.name)));
        let most = used.iter().map(|a| a.down + a.up).fold(1.0, f64::max);
        let mut columns = vec![col("app", "App", Width::Flex(1.0)).fixed()];
        if bandwidth {
            columns.push(col("bw", "Speed now", Width::Px(190.0)));
            columns.push(col("total", "Used so far", Width::Px(180.0)));
        }
        columns.push(col("conns", "Connections", Width::Px(120.0)).right());
        columns.push(col("act", "", Width::Px(240.0)).right().fixed().unsorted());
        let rules = data["netrules"].clone();
        let mut open = None;
        widgets::table(ui, "net-apps", &columns, &used, &mut state.apps, 48.0, "No app is connected right now.",
            |a, id| match id {
                "app" => Key::Text(a.name.to_lowercase()),
                "bw" => Key::Num(a.down + a.up),
                "total" => Key::Num(a.rx + a.tx),
                _ => Key::Num(a.conns as f64),
            },
            |ui, a, id, width| match id {
                "app" => {
                    sh.icon(ui, &format!("app:{}", a.name), 18.0);
                    let name = egui::Label::new(bold(&a.name, 14.0)).truncate().sense(egui::Sense::click());
                    if ui.add(name).on_hover_text("See what this app is connected to").clicked() {
                        open = Some(a.name.clone());
                    }
                    for rule in list(&rules).iter().filter(|r| r["name"] == a.name.as_str()) {
                        let what = if rule["mode"] == "block" { "Blocked".to_string() } else { format!("Upload limit {}", limit_rate(num(&rule["kbps"]))) };
                        widgets::badge(ui, &what, if rule["enabled"] == true { p.warn } else { p.muted });
                    }
                }
                "bw" => {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.add_space(8.0);
                        ui.label(format!("↓ {}   ↑ {}", speed(a.down), speed(a.up)));
                        widgets::bar(ui, (a.down + a.up) / most, p.accent, width);
                    });
                }
                "total" => {
                    ui.label(muted(ui, format!("↓ {}   ↑ {}", bytes(a.rx), bytes(a.tx))));
                }
                "conns" => {
                    ui.label(a.conns.to_string());
                }
                _ => {
                    if !off_limits(&a.name) {
                        // right to left: the drastic one sits furthest out
                        if widgets::danger(ui, "End app").on_hover_text("Close this app now. Unsaved work in it is lost.").clicked() {
                            sh.end_app(a.name.clone(), procs::list().iter().filter(|x| x.name.eq_ignore_ascii_case(&a.name)).count() as u64);
                        }
                        if ui.button("Block").on_hover_text("Stop this app from reaching the internet").clicked() && allowed(sh, data) {
                            ask_block(sh, a.name.clone());
                        }
                        if ui.button("Limit").on_hover_text("Slow down this app's uploads").clicked() && allowed(sh, data) {
                            state.limiting = Some(a.name.clone());
                        }
                    }
                }
            });
        if let Some(name) = open {
            state.filter = name;
            state.tab = Tab::Connections;
        }
    });
}

fn rules(state: &mut State, ui: &mut Ui, sh: &mut Shell, data: &Value) {
    let p = pal(ui);
    let now = sh.get("/api/now", 2);
    widgets::card(ui, |ui| {
        widgets::title(ui, "Blocked and limited apps", "Block cuts an app off from the internet until you remove it here. Limit slows its uploads while RigWarden is running; Windows cannot slow downloads. Both need administrator rights.");
        let rules: Vec<&Value> = list(&data["netrules"]).iter().collect();
        if rules.is_empty() {
            ui.label("Nothing is blocked or limited. Use the buttons next to an app on the Apps tab, or add one below.");
        } else {
            let columns = [
                col("on", "On / off", Width::Px(120.0)).fixed(),
                col("app", "App", Width::Flex(1.0)).fixed(),
                col("mode", "What happens", Width::Px(260.0)).fixed(),
                col("status", "Problem", Width::Flex(1.0)).fixed(),
                col("del", "", Width::Px(110.0)).right().fixed().unsorted(),
            ];
            widgets::table(ui, "net-rules", &columns, &rules, &mut state.rules, 40.0, "Nothing is blocked or limited. Use the buttons next to an app on the Apps tab, or add one below.",
                |r, id| match id {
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
                            ui.label(muted(ui, if on { "On" } else { "Off" }));
                        }
                        "app" => {
                            sh.icon(ui, &format!("app:{name}"), 18.0);
                            ui.add(egui::Label::new(bold(name, 14.0)).truncate());
                        }
                        "mode" => {
                            ui.label(if block { "Cannot reach the internet".to_string() } else { format!("Uploads no faster than {}", limit_rate(num(&r["kbps"]))) });
                        }
                        "status" => {
                            let status = text(&r["status"]);
                            ui.add(egui::Label::new(RichText::new(status).color(p.bad)).truncate()).on_hover_text(status);
                        }
                        _ => {
                            if widgets::danger(ui, "Remove").clicked() {
                                sh.act("/api/netrule", json!({"action": "delete", "id": rule}), |_| "Limit removed".into());
                            }
                        }
                    }
                });
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.vertical(|ui| {
                ui.label(muted(ui, "App"));
                limits::app_picker(&mut state.limit_app, ui, sh, &now);
            });
            ui.vertical(|ui| {
                ui.label(muted(ui, "What to do"));
                egui::ComboBox::from_id_salt("mode").width(150.0).selected_text(if state.block { "Block internet" } else { "Limit uploads" }).show_ui(ui, |ui| {
                    ui.selectable_value(&mut state.block, false, "Limit uploads");
                    ui.selectable_value(&mut state.block, true, "Block internet");
                });
            });
            if !state.block {
                ui.vertical(|ui| {
                    ui.label(muted(ui, "Upload limit"));
                    rate_fields(state, ui);
                });
            }
            ui.vertical(|ui| {
                ui.add_space(31.0);
                if widgets::primary(ui, "Add limit").clicked() {
                    let name = state.limit_app.trim().to_lowercase();
                    let value = state.rate.trim();
                    if name.is_empty() {
                        sh.toast("Choose an app");
                    } else if !allowed(sh, data) {
                    } else if state.block {
                        ask_block(sh, name);
                        state.limit_app.clear();
                    } else if let Some(kbps) = kbps(value, state.mbps) {
                        add_rule(sh, name, false, kbps);
                        state.limit_app.clear();
                    } else {
                        sh.toast("Enter a speed above zero");
                    }
                }
            });
        });
    });
}

fn connections(state: &mut State, ui: &mut Ui, sh: &mut Shell, data: &Value) {
    widgets::card(ui, |ui| {
        widgets::title(ui, "All connections", "The technical view: every open line between an app on this PC and somewhere else. Most people only need the Apps tab.");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.filter).hint_text("Search for an app or address…").desired_width(280.0).margin(egui::Margin::symmetric(10, 6)));
            if !state.filter.is_empty() && ui.button("Clear").clicked() {
                state.filter.clear();
            }
        });
        let needle = state.filter.trim().to_lowercase();
        let found: Vec<&Value> = list(&data["conns"])
            .iter()
            .filter(|c| needle.is_empty() || format!("{} {}:{} {}:{} {} {}", text(&c["proc"]), text(&c["l"]), num(&c["lp"]), text(&c["r"]), num(&c["rp"]), text(&c["host"]), state_word(text(&c["st"]))).to_lowercase().contains(&needle))
            .collect();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.label(muted(ui, "Show:"));
            for (word, label) in STATES {
                let count = found.iter().filter(|c| state_word(text(&c["st"])) == word).count();
                let mut on = !state.hidden.contains(word);
                if ui.checkbox(&mut on, format!("{label}  {count}")).changed() {
                    if on {
                        state.hidden.remove(word);
                    } else {
                        state.hidden.insert(word);
                    }
                }
            }
        });
        let shown: Vec<&Value> = found.into_iter().filter(|c| !state.hidden.contains(state_word(text(&c["st"])))).take(400).collect();
        let columns = [
            col("app", "App", Width::Flex(1.0)).fixed(),
            col("remote", "Connected to", Width::Flex(1.8)),
            col("where", "Where", Width::Px(130.0)),
            col("state", "Status", Width::Px(150.0)),
            col("proto", "Protocol", Width::Px(100.0)).off(),
            col("pid", "Process ID", Width::Px(100.0)).off(),
            col("local", "This PC's address", Width::Px(200.0)).off(),
            col("act", "", Width::Px(120.0)).right().fixed().unsorted(),
        ];
        let place = |c: &Value| match text(&c["scope"]) {
            "net" => "Internet",
            "lan" => "Your network",
            "local" => "This PC",
            _ => "",
        };
        // the site's name when it is known, else its address
        let to = |c: &Value| {
            let host = text(&c["host"]);
            if !host.is_empty() {
                host.to_string()
            } else {
                text(&c["r"]).to_string()
            }
        };
        widgets::table(ui, "net-conns", &columns, &shown, &mut state.conns, 34.0, "Nothing to show. Tick more states above, or clear the search.",
            |c, id| match id {
                "pid" => Key::Num(num(&c["pid"])),
                "proto" => Key::Text(text(&c["proto"]).into()),
                "local" => Key::Text(format!("{}:{}", text(&c["l"]), num(&c["lp"]))),
                "remote" => Key::Text(to(c)),
                "where" => Key::Text(place(c).into()),
                "state" => Key::Text(state_word(text(&c["st"])).into()),
                _ => Key::Text(format!("{} {}", text(&c["proc"]).to_lowercase(), u8::from(c["st"] != "ESTABLISHED"))),
            },
            |ui, c, id, _| {
                let name = text(&c["proc"]);
                match id {
                    "app" => {
                        sh.icon(ui, &format!("app:{name}"), 18.0);
                        ui.add(egui::Label::new(name).truncate());
                    }
                    "remote" => {
                        if text(&c["r"]).is_empty() {
                            ui.label(muted(ui, "—"));
                        } else {
                            ui.add(egui::Label::new(to(c)).truncate()).on_hover_text(format!("{}:{}", text(&c["r"]), num(&c["rp"])));
                        }
                    }
                    "where" => {
                        ui.label(place(c));
                    }
                    "state" => {
                        ui.label(muted(ui, state_word(text(&c["st"]))));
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
                    _ => {
                        if num(&c["pid"]) > 4.0 && !off_limits(name) && widgets::danger(ui, "End app").on_hover_text(format!("Close process {} of {name}", num(&c["pid"]))).clicked() {
                            ask_end_process(sh, num(&c["pid"]) as u64, name);
                        }
                    }
                }
            });
    });
}

/// The speed typed in, in Kbps; Windows needs at least 8.
fn kbps(typed: &str, mbps: bool) -> Option<u64> {
    let value: f64 = typed.trim().parse().ok()?;
    (value.is_finite() && value > 0.0).then(|| ((value * if mbps { 1000.0 } else { 1.0 }).round() as u64).max(8))
}

fn rate_fields(state: &mut State, ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut state.rate).desired_width(72.0).margin(egui::Margin::symmetric(10, 6)));
        egui::ComboBox::from_id_salt("rate").width(72.0).selected_text(if state.mbps { "Mbps" } else { "Kbps" }).show_ui(ui, |ui| {
            ui.selectable_value(&mut state.mbps, true, "Mbps");
            ui.selectable_value(&mut state.mbps, false, "Kbps");
        });
    });
}

fn limit_box(state: &mut State, sh: &mut Shell) {
    let Some(app) = state.limiting.take() else { return };
    let mut keep = true;
    let modal = widgets::modal(&sh.ctx.clone(), "limit", |ui| {
        ui.set_max_width(360.0);
        ui.label(bold(format!("Limit uploads of {app}"), 16.0));
        ui.label("How fast may it send data? Downloads are not affected.");
        rate_fields(state, ui);
        ui.horizontal(|ui| {
            if widgets::primary(ui, "Limit uploads").clicked() {
                match kbps(&state.rate, state.mbps) {
                    Some(limit) => {
                        add_rule(sh, app.to_lowercase(), false, limit);
                        keep = false;
                    }
                    None => sh.toast("Enter a speed above zero"),
                }
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
    });
    if keep && !modal.should_close() {
        state.limiting = Some(app);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_words_are_plain() {
        assert_eq!(device_type("Router / gateway"), "Router");
        assert_eq!(device_type("Phone / laptop (private MAC)"), "Phone or laptop");
        assert_eq!(device_type("IoT Wi-Fi module"), "Smart-home device");
        assert_eq!(device_type("Printer"), "Printer");
        assert_eq!(device_type(""), "");
        assert_eq!(state_word("ESTABLISHED"), "Connected");
        assert_eq!(state_word("CLOSE_WAIT"), "Closing");
        // every state Windows can report has a checkbox
        for state in ["", "CLOSE", "LISTEN", "SYN_SENT", "SYN_RECV", "ESTABLISHED", "FIN_WAIT1", "FIN_WAIT2", "CLOSE_WAIT", "CLOSING", "LAST_ACK", "TIME_WAIT", "DELETE_TCB"] {
            assert!(STATES.iter().any(|s| s.0 == state_word(state)), "{state}");
        }
        assert_eq!(kbps(" 1.5 ", true), Some(1500));
        assert_eq!(kbps("1", false), Some(8));
        assert_eq!(kbps("0", true), None);
        assert_eq!(kbps("inf", true), None);
    }
}
