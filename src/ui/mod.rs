//! The dashboard window, drawn natively (egui). Pages read the same answers server.rs builds and act through it,
//! so numbers, checks and protections are those of the rest of the program.
mod graphics;
mod health;
mod library;
mod limits;
mod memory;
mod network;
mod settings;
pub mod widgets;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke, TextureHandle, Ui};
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, TranslateMessage, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT};

use crate::store;
use crate::{icons, installs, monitor, server, window, win};
use widgets::{bold, glyph, ic, num, pal, text};

// ---------------------------------------------------------------- opening the window
static OPEN: AtomicBool = AtomicBool::new(false);
/// Signalled when the window is wanted.
static WAKE: LazyLock<isize> = LazyLock::new(|| unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) as isize });
/// For testing: the page to start on, a file to save a picture of the window to before closing it, and input to
/// feed in first ("click:x,y;scroll:x,y,lines;move:x,y", one step a second).
static DEBUG: OnceLock<(String, String, String)> = OnceLock::new();

pub fn set_debug(page: String, shot: String, input: String) {
    let _ = DEBUG.set((page, shot, input));
}

/// Ask for the window. False when it is there already.
pub fn request() -> bool {
    if OPEN.swap(true, SeqCst) {
        return false;
    }
    unsafe { SetEvent(*WAKE as _) };
    true
}

/// Sleep until the window is asked for, still answering Windows: the UI library keeps hidden windows on this
/// thread, and one that never replies stalls shutdown and other programs.
fn wait_for_request() {
    let wake = [*WAKE as windows_sys::Win32::Foundation::HANDLE];
    unsafe {
        while MsgWaitForMultipleObjectsEx(1, wake.as_ptr(), u32::MAX, QS_ALLINPUT, MWMO_INPUTAVAILABLE) != WAIT_OBJECT_0 {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

/// The main thread lives here: it shows the window whenever it is asked for. Closing the window frees it.
pub fn run_loop() -> ! {
    loop {
        wait_for_request();
        if let Err(e) = run_window() {
            win::message_box(&format!("The RigWarden window could not open:\n{e}"), "RigWarden", 0x10);
        }
        OPEN.store(false, SeqCst);
        // the graphics driver stays loaded after the window is gone; give its idle pages back to Windows
        monitor::trim_pid(std::process::id());
    }
}

fn run_window() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RigWarden")
            .with_inner_size([1320.0, 900.0])
            .with_min_inner_size([960.0, 600.0])
            .with_maximized(store::cfg()["window_maximized"].as_bool().unwrap_or(true)),
        ..Default::default()
    };
    eframe::run_native(
        "RigWarden",
        options,
        Box::new(|cc| {
            widgets::setup(&cc.egui_ctx);
            Ok(Box::new(App::new(cc.egui_ctx.clone())))
        }),
    )
}

// ---------------------------------------------------------------- reading data without blocking the window
struct Slot {
    value: Arc<Value>,
    error: String,
    asked: Option<Instant>,
    every: Duration,
    pending: Option<Receiver<Result<Value, String>>>,
}

#[derive(Default)]
pub struct Data(HashMap<String, Slot>);

impl Data {
    /// The latest answer to `url` (null until the first one), fetched again in the background once older than `every`.
    pub fn get(&mut self, ctx: &egui::Context, url: &str, every: Duration) -> Arc<Value> {
        let slot = self.0.entry(url.to_string()).or_insert_with(|| Slot { value: Arc::new(Value::Null), error: String::new(), asked: None, every, pending: None });
        if let Some(answer) = slot.pending.as_ref().and_then(|p| p.try_recv().ok()) {
            match answer {
                Ok(v) => (slot.value, slot.error) = (Arc::new(v), String::new()),
                Err(e) => slot.error = e,
            }
            slot.pending = None;
        }
        if slot.pending.is_none() && slot.asked.is_none_or(|t| t.elapsed() >= every) {
            let (send, receive) = channel();
            let (url, ctx) = (url.to_string(), ctx.clone());
            std::thread::spawn(move || {
                let _ = send.send(server::read(&url));
                ctx.request_repaint();
            });
            (slot.pending, slot.asked) = (Some(receive), Some(Instant::now()));
        }
        slot.value.clone()
    }
    pub fn error(&self, url: &str) -> &str {
        self.0.get(url).map_or("", |s| &s.error)
    }
    pub fn waiting(&self, url: &str) -> bool {
        self.0.get(url).is_some_and(|s| s.pending.is_some())
    }
    /// Something changed: ask again for everything that is cheap to ask for.
    pub fn refresh(&mut self) {
        for slot in self.0.values_mut().filter(|s| s.every < Duration::from_secs(60)) {
            slot.asked = None;
        }
    }
    pub fn again(&mut self, url: &str) {
        if let Some(slot) = self.0.get_mut(url) {
            slot.asked = None;
        }
    }
}

// ---------------------------------------------------------------- what every page can do
#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Memory,
    Health,
    Limiter,
    Network,
    Gpu,
    Installs,
    Storage,
    Events,
    Settings,
}

const PAGES: [(Page, &str, char); 9] = [
    (Page::Memory, "Memory", ic::MEMORY),
    (Page::Health, "Health", ic::HEALTH),
    (Page::Limiter, "Limiter", ic::LIMITER),
    (Page::Network, "Network", ic::NETWORK),
    (Page::Gpu, "GPU", ic::GPU),
    (Page::Installs, "Installs", ic::INSTALLS),
    (Page::Storage, "Storage", ic::STORAGE),
    (Page::Events, "Events", ic::EVENTS),
    (Page::Settings, "Settings", ic::SETTINGS),
];

type Then = Box<dyn FnOnce(&mut Shell)>;

struct Confirm {
    message: String,
    yes: String,
    then: Then,
}

pub struct Shell {
    pub ctx: egui::Context,
    pub data: Data,
    pub page: Page,
    /// An app name the Limiter page should start with.
    pub limit_app: Option<String>,
    /// Settings should open on its Install tab.
    pub open_install: bool,
    done: (Sender<String>, Receiver<String>),
    toasts: Vec<(String, Instant)>,
    confirm: Option<Confirm>,
    icons: HashMap<String, Option<TextureHandle>>,
    loading: Vec<(String, Receiver<Option<Vec<u8>>>)>,
}

pub const SECOND: Duration = Duration::from_secs(1);

impl Shell {
    fn new(ctx: egui::Context) -> Shell {
        Shell { ctx, data: Data::default(), page: Page::Memory, limit_app: None, open_install: false, done: channel(), toasts: Vec::new(), confirm: None, icons: HashMap::new(), loading: Vec::new() }
    }

    pub fn get(&mut self, url: &str, seconds: u64) -> Arc<Value> {
        self.data.get(&self.ctx, url, Duration::from_secs(seconds))
    }

    pub fn toast(&mut self, message: impl Into<String>) {
        let message = message.into();
        if !message.is_empty() {
            self.toasts.push((message, Instant::now()));
        }
    }

    /// Do something through server.rs off the window's thread; `say` turns the answer into a notice.
    pub fn act(&mut self, path: &'static str, body: Value, say: impl FnOnce(&Value) -> String + Send + 'static) {
        let (send, ctx) = (self.done.0.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = send.send(match server::act(path, &body) {
                Ok(v) => say(&v),
                Err(e) => e,
            });
            ctx.request_repaint();
        });
    }

    /// Ask before doing something that cannot be taken back.
    pub fn ask(&mut self, message: impl Into<String>, yes: &str, then: impl FnOnce(&mut Shell) + 'static) {
        self.confirm = Some(Confirm { message: message.into(), yes: yes.into(), then: Box::new(then) });
    }

    pub fn end_app(&mut self, name: String, processes: u64) {
        let question = format!("Kill {name}?\n\nThis ends all {processes} process(es) of this app immediately. Unsaved work in it will be lost.");
        self.ask(question, "Kill", move |sh| {
            let who = name.clone();
            sh.act("/api/kill", json!({"name": name}), move |v| format!("{who}: ended {} process(es)", num(&v["killed"])));
        });
    }

    pub fn elevate(&mut self) {
        self.ask("Restart RigWarden with administrator rights?\n\nWindows will ask for permission. Monitoring pauses for a few seconds.", "Restart", |sh| {
            sh.act("/api/elevate", json!({}), |_| "Restarting as administrator…".into());
        });
    }

    /// An icon by key: "app:<name>" or "program:<id>". Extracted in the background the first time.
    pub fn icon(&mut self, ui: &mut Ui, key: &str, size: f32) {
        if !self.icons.contains_key(key) && self.loading.len() < 4 && !self.loading.iter().any(|l| l.0 == key) {
            let (send, receive) = channel();
            let (wanted, ctx) = (key.to_string(), self.ctx.clone());
            std::thread::spawn(move || {
                let png = match wanted.split_once(':') {
                    Some(("app", name)) => icons::for_app(name),
                    Some(("program", id)) => installs::icon(id),
                    _ => None,
                };
                let _ = send.send(png);
                ctx.request_repaint();
            });
            self.loading.push((key.to_string(), receive));
        }
        let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
        if let Some(Some(texture)) = self.icons.get(key) {
            egui::Image::new(texture).paint_at(ui, rect);
        }
    }

    pub fn has_icon(&self, key: &str) -> bool {
        matches!(self.icons.get(key), Some(Some(_)))
    }

    fn receive(&mut self) {
        let mut ready = Vec::new();
        self.loading.retain(|(key, receiver)| match receiver.try_recv() {
            Ok(png) => {
                ready.push((key.clone(), png));
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        for (key, png) in ready {
            let texture = png.and_then(|p| icons::decode(&p)).map(|(w, h, rgba)| {
                let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                self.ctx.load_texture(&key, image, egui::TextureOptions::LINEAR)
            });
            self.icons.insert(key, texture);
        }
        while let Ok(message) = self.done.1.try_recv() {
            self.toast(message);
            self.data.refresh();
        }
    }

    fn overlays(&mut self, ui: &mut Ui) {
        let ctx = self.ctx.clone();
        if let Some(c) = self.confirm.take() {
            let mut answer = None;
            let modal = widgets::modal(&ctx, "confirm", |ui| {
                ui.set_max_width(440.0);
                ui.label(&c.message);
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::primary(ui, c.yes.as_str()).clicked() {
                        answer = Some(true);
                    }
                    if ui.add(egui::Button::new("Cancel").min_size(egui::vec2(80.0, 34.0))).clicked() {
                        answer = Some(false);
                    }
                });
            });
            match answer {
                Some(true) => (c.then)(self),
                Some(false) => {}
                None if modal.should_close() => {}
                None => self.confirm = Some(c),
            }
        }
        self.toasts.retain(|t| t.1.elapsed() < Duration::from_secs(4));
        if !self.toasts.is_empty() {
            let p = pal(ui);
            egui::Area::new(egui::Id::unique("toasts")).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -24.0]).interactable(false).show(&ctx, |ui| {
                for (message, _) in &self.toasts {
                    egui::Frame::new().fill(p.panel3).stroke(Stroke::new(1.0, p.line)).corner_radius(12).inner_margin(egui::Margin::symmetric(20, 12)).show(ui, |ui| {
                        ui.set_max_width(640.0);
                        ui.label(message);
                    });
                }
            });
            ctx.request_repaint_after(SECOND);
        }
    }
}

// ---------------------------------------------------------------- the window itself
struct App {
    shell: Shell,
    logo: Option<TextureHandle>,
    last_event: Option<i64>,
    memory: memory::State,
    limits: limits::State,
    network: network::State,
    graphics: graphics::State,
    library: library::State,
    health: health::State,
    settings: settings::State,
    iconned: bool,
    pictured: bool,
    step: usize,
    release: Option<egui::Pos2>,
    started: Instant,
}

impl App {
    fn new(ctx: egui::Context) -> App {
        let logo = icons::extract(&store::paths().exe.to_string_lossy(), 0).and_then(|p| icons::decode(&p)).map(|(w, h, rgba)| {
            ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba), egui::TextureOptions::LINEAR)
        });
        let mut shell = Shell::new(ctx);
        if let Some((page, ..)) = DEBUG.get() {
            if let Some(found) = PAGES.iter().find(|p| p.1.eq_ignore_ascii_case(page)) {
                shell.page = found.0;
            }
        }
        App { shell, logo, last_event: None, memory: Default::default(), limits: Default::default(), network: Default::default(), graphics: Default::default(),
              library: Default::default(), health: Default::default(), settings: Default::default(), iconned: false, pictured: false, step: 0, release: None, started: Instant::now() }
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let now = self.shell.get("/api/now", 2);
        let info = self.shell.get("/api/info", 5);
        let rules = store::cfg()["rules"].as_array().map_or(0, Vec::len);
        ui.horizontal(|ui| {
            if let Some(logo) = &self.logo {
                ui.add(egui::Image::new(logo).fit_to_exact_size(egui::vec2(34.0, 34.0)));
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(bold("RigWarden", 16.0));
                let admin = if info["admin"] == true { " · admin" } else { "" };
                ui.label(RichText::new(format!("v{}{admin}", store::VERSION)).size(12.0).color(p.muted));
            });
        });
        ui.add_space(12.0);
        for (page, name, icon) in PAGES {
            let on = self.shell.page == page;
            let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), egui::Sense::click());
            if on {
                ui.painter().rect_filled(rect, 10.0, widgets::tint(p.accent, 0.18));
                ui.painter().rect_filled(egui::Rect::from_min_size(rect.min + egui::vec2(-12.0, 8.0), egui::vec2(3.0, 20.0)), 2.0, p.accent);
            } else if response.hovered() || response.has_focus() {
                ui.painter().rect_filled(rect, 10.0, p.panel2);
            }
            let off = settings::feature_of(page).is_some_and(|f| !store::module_on(f.name));
            let color = if on { p.text } else { p.muted };
            let painter = ui.painter();
            painter.text(rect.left_center() + egui::vec2(20.0, 0.0), egui::Align2::CENTER_CENTER, icon, egui::FontId::new(16.0, egui::FontFamily::Name("icons".into())), if on { p.accent } else { color });
            painter.text(rect.left_center() + egui::vec2(40.0, 0.0), egui::Align2::LEFT_CENTER, name, egui::FontId::new(14.0, egui::FontFamily::Name("bold".into())), color);
            let mark = if off { "Off".to_string() } else if page == Page::Limiter && rules > 0 { rules.to_string() } else { String::new() };
            if !mark.is_empty() {
                painter.text(rect.right_center() - egui::vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, mark, egui::FontId::proportional(12.0), if off { p.muted } else { p.text });
            }
            let spoken = if off { format!("{name}, off") } else { name.to_string() };
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, spoken.as_str()));
            if response.clicked() {
                self.shell.page = page;
            }
        }
        egui::Panel::bottom("foot").frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
            egui::Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.line)).corner_radius(12).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (sys, me) = (&now["sys"], &now["self"]);
                let percent = num(&sys["percent"]);
                let row = |ui: &mut Ui, label: &str, value: String| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).size(13.0).color(p.muted));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(bold(value, 13.0)));
                    });
                };
                row(ui, "System RAM", format!("{percent:.0}% · {}", widgets::bytes(num(&sys["used"]))));
                widgets::bar(ui, percent / 100.0, level_color(p, percent), ui.available_width());
                row(ui, "RigWarden", format!("{} · {:.1}% CPU", widgets::bytes(num(&me["rss"])), num(&me["cpu"])));
                if num(&now["capped"]) > 0.0 {
                    ui.label(RichText::new(format!("{} processes hard-capped", num(&now["capped"]))).size(12.0).color(p.warn));
                }
            });
            ui.horizontal(|ui| {
                let close = ui.add(egui::Button::new("Close window")).on_hover_text("RigWarden keeps monitoring and enforcing limits in the background");
                if close.clicked() {
                    self.shell.act("/api/closing", json!({}), |_| String::new());
                }
                let rest = egui::vec2(ui.available_width(), 28.0);
                let quit = ui.add_sized(rest, egui::Button::new(widgets::with_icon(ic::POWER, "Quit", p.bad))).on_hover_text("Stops monitoring, limits and scanning");
                if quit.clicked() {
                    self.shell.ask("Quit RigWarden completely?\n\nMonitoring, history recording and all limits will stop until you start it again.", "Quit", |sh| {
                        sh.act("/api/quit", json!({}), |_| String::new());
                    });
                }
            });
        });
    }

    /// Notices for things the limiter and monitors did while the window was open.
    fn watch_events(&mut self) {
        let events = self.shell.get("/api/events", 5);
        let Some(list) = events.as_array() else { return };
        let newest = list.first().map_or(0, |e| e["id"].as_i64().unwrap_or(0));
        if let Some(last) = self.last_event {
            for e in list.iter().rev().filter(|e| e["id"].as_i64().unwrap_or(0) > last) {
                if ["notify", "kill", "auto", "net", "install", "health"].contains(&text(&e["kind"])) {
                    self.shell.toast(format!("{}: {}", text(&e["app"]), text(&e["detail"])));
                }
            }
        }
        self.last_event = Some(newest.max(self.last_event.unwrap_or(0)));
    }

    /// Testing only: once the page has had time to fill, save a picture of the window and close it.
    fn take_picture(&mut self) {
        let Some((_, path, input)) = DEBUG.get().filter(|d| !d.1.is_empty()) else { return };
        let ctx = self.shell.ctx.clone();
        ctx.request_repaint_after(Duration::from_millis(200));
        let wait = 9 + input.split(';').filter(|s| !s.is_empty()).count() as u64;
        if !self.pictured && self.started.elapsed() > Duration::from_secs(wait) {
            self.pictured = true;
            let (path, done) = (path.clone(), ctx.clone());
            ctx.request_screenshot(move |image| {
                let rgba: Vec<u8> = image.pixels().iter().flat_map(|c| c.to_array()).collect();
                let _ = std::fs::write(&path, icons::png(image.resolution()[0] as u32, image.resolution()[1] as u32, &rgba));
                done.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        }
    }
}

pub fn level_color(p: &widgets::Pal, percent: f64) -> Color32 {
    if percent >= 85.0 {
        p.bad
    } else if percent >= 70.0 {
        p.warn
    } else {
        p.ok
    }
}

impl eframe::App for App {
    /// Testing only: feed the scripted input in, as if it came from the mouse.
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        let Some((_, _, script)) = DEBUG.get().filter(|d| !d.2.is_empty()) else { return };
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        if let Some(pos) = self.release.take() {
            input.events.push(button(pos, false));
            return;
        }
        let Some(step) = script.split(';').filter(|s| !s.is_empty()).nth(self.step) else { return };
        if self.started.elapsed() < Duration::from_secs(4 + self.step as u64) {
            return;
        }
        self.step += 1;
        let (kind, rest) = step.split_once(':').unwrap_or((step, ""));
        let n: Vec<f32> = rest.split(',').filter_map(|v| v.parse().ok()).collect();
        let pos = egui::pos2(n.first().copied().unwrap_or(0.0), n.get(1).copied().unwrap_or(0.0));
        input.events.push(egui::Event::PointerMoved(pos));
        match kind {
            "type" => input.events.push(egui::Event::Text(rest.to_string())),
            "click" => {
                input.events.push(button(pos, true));
                self.release = Some(pos);
            }
            "scroll" => input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -n.get(2).copied().unwrap_or(0.0)),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: Default::default(),
            }),
            _ => {}
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        if !std::mem::replace(&mut self.iconned, true) {
            window::set_icon();
        }
        self.shell.receive();
        self.watch_events();
        let p = pal(ui);
        self.shell.ctx.request_repaint_after(SECOND * 2);
        egui::Panel::left("nav").exact_size(236.0).resizable(false).frame(egui::Frame::new().fill(p.side).inner_margin(egui::Margin::symmetric(12, 16))).show(ui, |ui| self.sidebar(ui));
        // the load test must be watched on every page, or it stops itself
        let test = health::watch(&mut self.health, &mut self.shell);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin { left: 32, right: 12, top: 0, bottom: 0 })).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt(self.shell.page as u8).auto_shrink(false).show(ui, |ui| {
                ui.set_max_width((ui.available_width() - 20.0).min(1500.0));
                ui.spacing_mut().item_spacing.y = 16.0;
                ui.add_space(8.0);
                let now = self.shell.get("/api/now", 2);
                if now["admin"] == false {
                    widgets::banner(ui, p.warn, "Not running as administrator.", "Elevated and system processes can't be trimmed, capped or ended, and per-app bandwidth and network limits are unavailable.", |ui| {
                        if widgets::primary(ui, "Restart as administrator").clicked() {
                            self.shell.elevate();
                        }
                    });
                }
                let sh = &mut self.shell;
                // Network, Installs and Storage show their own switch; the others get the same notice here
                if let Some(f) = settings::feature_of(sh.page).filter(|f| matches!(sh.page, Page::Health | Page::Limiter | Page::Gpu) && !store::module_on(f.name)) {
                    settings::turned_off(ui, sh, f);
                } else { match sh.page {
                    Page::Memory => memory::show(&mut self.memory, ui, sh),
                    Page::Health => health::show(&mut self.health, ui, sh, &test),
                    Page::Limiter => limits::limiter(&mut self.limits, ui, sh),
                    Page::Network => network::show(&mut self.network, ui, sh),
                    Page::Gpu => graphics::show(&mut self.graphics, ui, sh),
                    Page::Installs => library::installs(&mut self.library, ui, sh),
                    Page::Storage => library::storage(&mut self.library, ui, sh),
                    Page::Events => limits::events(&mut self.limits, ui, sh),
                    Page::Settings => settings::show(&mut self.settings, ui, sh),
                } }
                ui.add_space(32.0);
            });
        });
        if self.shell.page == Page::Memory {
            memory::side_panel(&mut self.memory, ui, &mut self.shell);
        }
        if self.shell.page == Page::Installs {
            library::side_panel(&mut self.library, ui, &mut self.shell);
        }
        self.shell.overlays(ui);
        self.take_picture();
    }
}

/// A module's on/off switch for a page heading.
pub fn module_switch(ui: &mut Ui, sh: &mut Shell, module: &'static str) -> bool {
    let mut on = store::module_on(module);
    if widgets::switch(ui, &mut on, module).changed() {
        settings::set_feature(sh, module, on);
    }
    ui.label(if on { "Active" } else { "Off" });
    on
}

pub fn icon_label(ui: &mut Ui, c: char, size: f32, color: Color32) {
    ui.label(glyph(c, size).color(color));
}
