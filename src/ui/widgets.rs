//! The look shared by every page: colours, fonts, icons, cards, buttons, tables and charts.
use std::collections::HashSet;

use eframe::egui::{
    self, text::LayoutJob, Align, Color32, CornerRadius, FontFamily, FontId, Layout, Pos2, Rect, Response, RichText, Sense, Stroke, TextFormat, Ui, UiBuilder, Vec2,
};
use serde_json::{json, Value};

use crate::{store, win};

// ---------------------------------------------------------------- colours
pub struct Pal {
    pub bg: Color32,
    pub side: Color32,
    pub panel: Color32,
    pub panel2: Color32,
    pub panel3: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub bad: Color32,
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const DARK: Pal = Pal {
    bg: rgb(0x0b0f16), side: rgb(0x0e131c), panel: rgb(0x131a24), panel2: rgb(0x1a222e), panel3: rgb(0x222c3a), line: rgb(0x243041),
    text: rgb(0xe8eef6), muted: rgb(0x8794a7), accent: rgb(0x5b8cff), ok: rgb(0x34c38f), warn: rgb(0xf2b441), bad: rgb(0xef6a64),
};
const LIGHT: Pal = Pal {
    bg: rgb(0xf2f4f8), side: rgb(0xffffff), panel: rgb(0xffffff), panel2: rgb(0xf3f5f9), panel3: rgb(0xe8ecf3), line: rgb(0xdde3ec),
    text: rgb(0x18202b), muted: rgb(0x5b687b), accent: rgb(0x3a6df0), ok: rgb(0x14935f), warn: rgb(0xb97a0c), bad: rgb(0xd4423d),
};

pub fn pal(ui: &Ui) -> &'static Pal {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

const SERIES: [u32; 10] = [0x5b8cff, 0xf59f45, 0x34c38f, 0xe5609a, 0x9b7bea, 0xe3c545, 0x3cc8c8, 0xef6a64, 0x8fd14f, 0xc58b6a];
pub const OTHER: Color32 = rgb(0x6b7686);

pub fn series(i: usize) -> Color32 {
    rgb(SERIES[i % SERIES.len()])
}

/// The same colour for the same name everywhere.
pub fn name_color(name: &str) -> Color32 {
    if name == "other" {
        return OTHER;
    }
    series(name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize)))
}

pub fn tint(color: Color32, share: f32) -> Color32 {
    color.gamma_multiply(share)
}

// ---------------------------------------------------------------- fonts and icons (both from Windows)
pub mod ic {
    pub const MEMORY: char = '\u{EEA0}';
    pub const HEALTH: char = '\u{E95E}';
    pub const LIMITER: char = '\u{E9E9}';
    pub const NETWORK: char = '\u{E774}';
    pub const GPU: char = '\u{F211}';
    pub const INSTALLS: char = '\u{E7B8}';
    pub const STORAGE: char = '\u{EDA2}';
    pub const EVENTS: char = '\u{E8FD}';
    pub const SETTINGS: char = '\u{E713}';
    pub const CPU: char = '\u{EEA1}';
    pub const BATTERY: char = '\u{E83F}';
    pub const LOG: char = '\u{E9F9}';
    pub const POWER: char = '\u{E7E8}';
    pub const BOLT: char = '\u{E945}';
    pub const CLOSE: char = '\u{E711}';
    pub const SORT_DOWN: char = '\u{E70D}';
    pub const SORT_UP: char = '\u{E70E}';
    pub const MORE: char = '\u{E712}';
    pub const FOLDER: char = '\u{E8B7}';
}

fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}
fn icon_family() -> FontFamily {
    FontFamily::Name("icons".into())
}

/// Segoe UI, its semibold cut and Windows' icon font; egui's own fonts stay as the fallback.
fn fonts(ctx: &egui::Context) {
    let dir = format!("{}\\Fonts\\", win::env_or("WINDIR", r"C:\Windows"));
    let mut defs = egui::FontDefinitions::default();
    let mut load = |name: &str, files: &[&str]| -> bool {
        let Some(bytes) = files.iter().find_map(|f| std::fs::read(format!("{dir}{f}")).ok()) else { return false };
        defs.font_data.insert(name.into(), egui::FontData::from_owned(bytes).into());
        true
    };
    let (regular, semibold, icons) = (load("segoe", &["segoeui.ttf"]), load("semibold", &["seguisb.ttf", "segoeuib.ttf"]), load("icons", &["SegoeIcons.ttf", "segmdl2.ttf"]));
    let mut normal = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if regular {
        normal.insert(0, "segoe".into());
    }
    defs.families.insert(FontFamily::Proportional, normal.clone());
    let mut bold = normal.clone();
    if semibold {
        bold.insert(0, "semibold".into());
    }
    defs.families.insert(bold_family(), bold);
    let mut symbols = normal;
    if icons {
        symbols.insert(0, "icons".into());
    }
    defs.families.insert(icon_family(), symbols);
    ctx.set_fonts(defs);
}

pub fn setup(ctx: &egui::Context) {
    fonts(ctx);
    ctx.set_theme(egui::ThemePreference::System);
    for (theme, p) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |s| {
            use egui::TextStyle::{Body, Button, Heading, Monospace, Small};
            s.text_styles = [
                (Small, FontId::proportional(12.0)),
                (Body, FontId::proportional(14.0)),
                (Button, FontId::proportional(14.0)),
                (Heading, FontId::new(16.0, bold_family())),
                (Monospace, FontId::monospace(13.0)),
            ]
            .into();
            s.spacing.item_spacing = egui::vec2(8.0, 8.0);
            s.spacing.button_padding = egui::vec2(12.0, 4.0);
            s.spacing.interact_size.y = 28.0;
            s.spacing.slider_width = 280.0;
            s.visuals.slider_trailing_fill = true;
            let v = &mut s.visuals;
            v.override_text_color = Some(p.text);
            v.panel_fill = p.bg;
            v.window_fill = p.panel;
            v.window_stroke = Stroke::new(1.0, p.line);
            v.extreme_bg_color = p.panel2;
            v.faint_bg_color = p.panel2;
            v.selection.bg_fill = tint(p.accent, 0.35);
            v.selection.stroke = Stroke::new(1.0, p.accent);
            v.hyperlink_color = p.accent;
            for (w, fill, border) in [(&mut v.widgets.inactive, p.panel2, p.line), (&mut v.widgets.hovered, p.panel3, p.accent), (&mut v.widgets.active, p.panel3, p.accent), (&mut v.widgets.open, p.panel3, p.accent)] {
                w.weak_bg_fill = fill;
                w.bg_fill = p.panel3;
                w.bg_stroke = Stroke::new(1.0, border);
                w.corner_radius = CornerRadius::same(8);
            }
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
        });
    }
}

// ---------------------------------------------------------------- text
pub fn bold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).size(size).family(bold_family())
}
pub fn muted(ui: &Ui, text: impl Into<String>) -> RichText {
    RichText::new(text).size(13.0).color(pal(ui).muted)
}
pub fn glyph(c: char, size: f32) -> RichText {
    RichText::new(c).size(size).family(icon_family())
}

/// An icon followed by a word, both taking the widget's own text colour unless one is given.
pub fn with_icon(icon: char, text: &str, color: Color32) -> LayoutJob {
    let format = |family: FontFamily| TextFormat { font_id: FontId::new(14.0, family), color, valign: Align::Center, ..Default::default() };
    let mut job = LayoutJob::default();
    job.append(&icon.to_string(), 0.0, format(icon_family()));
    if !text.is_empty() {
        job.append(text, 6.0, format(FontFamily::Proportional));
    }
    job
}

// ---------------------------------------------------------------- containers
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui);
    egui::Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(16)
        .inner_margin(egui::Margin::same(20))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical(add).inner
        })
        .inner
}

pub fn title(ui: &mut Ui, text: &str, sub: &str) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(bold(text, 16.0));
        if !sub.is_empty() {
            let note = muted(ui, sub);
            ui.add(egui::Label::new(note).wrap());
        }
    });
}

/// A row of tabs under a page heading.
pub fn tabs<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, items: &[(T, &str)]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(16.0, 6.0);
        ui.spacing_mut().interact_size.y = 34.0;
        for (tab, name) in items {
            ui.selectable_value(current, *tab, *name);
        }
    });
}

/// Page heading with controls on the right.
pub fn header(ui: &mut Ui, name: &str, description: &str, right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width((ui.available_width() - 420.0).max(300.0));
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(bold(name, 28.0));
            let p = pal(ui);
            ui.add(egui::Label::new(RichText::new(description).color(p.muted)).wrap());
        });
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
}

/// A highlighted note; `add` puts buttons at its end.
pub fn banner(ui: &mut Ui, color: Color32, strong: &str, text: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new().fill(tint(color, 0.13)).stroke(Stroke::new(1.0, tint(color, 0.38))).corner_radius(12).inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.set_max_width((ui.available_width() - 260.0).max(240.0));
                if !strong.is_empty() {
                    ui.label(bold(strong, 13.0));
                }
                ui.add(egui::Label::new(RichText::new(text).size(13.0)).wrap());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), add);
        });
    });
}

/// A panel lying over the right side of the page, so the page keeps its shape underneath.
pub fn drawer(ctx: &egui::Context, width: f32, add: impl FnOnce(&mut Ui)) {
    let screen = ctx.content_rect();
    let width = width.min(screen.width());
    egui::Area::new(egui::Id::unique("drawer")).fixed_pos(egui::pos2(screen.right() - width, screen.top())).show(ctx, |ui| {
        let p = pal(ui);
        egui::Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.line)).inner_margin(egui::Margin::same(20)).show(ui, |ui| {
            ui.set_width(width - 42.0);
            ui.set_height(screen.height() - 42.0);
            ui.vertical(add);
        });
    });
}

/// A dialog in the middle of the window.
pub fn modal(ctx: &egui::Context, id: &str, add: impl FnOnce(&mut Ui)) -> egui::ModalResponse<()> {
    let style = ctx.global_style();
    let p = if style.visuals.dark_mode { &DARK } else { &LIGHT };
    let frame = egui::Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.line)).corner_radius(16).inner_margin(egui::Margin::same(24));
    egui::Modal::new(egui::Id::unique(id)).frame(frame).show(ctx, add)
}

pub fn empty(ui: &mut Ui, text: &str) {
    card(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(16.0);
            let note = muted(ui, text);
            ui.label(note);
            ui.add_space(16.0);
        });
    });
}

// ---------------------------------------------------------------- controls
pub fn primary(ui: &mut Ui, label: impl Into<egui::WidgetText>) -> Response {
    let p = pal(ui);
    ui.scope(|ui| {
        ui.visuals_mut().override_text_color = Some(Color32::WHITE);
        let w = &mut ui.visuals_mut().widgets;
        for (state, fill) in [(&mut w.inactive, p.accent), (&mut w.hovered, p.accent.gamma_multiply(0.85)), (&mut w.active, p.accent.gamma_multiply(0.7))] {
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
        }
        ui.add(egui::Button::new(label).min_size(egui::vec2(0.0, 34.0)))
    })
    .inner
}

pub fn danger(ui: &mut Ui, label: &str) -> Response {
    let p = pal(ui);
    ui.add(egui::Button::new(RichText::new(label).color(p.bad)))
}

/// A two-state switch, announced to screen readers as a checkbox.
pub fn switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let p = pal(ui);
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(40.0, 22.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = ui.animate_bool(response.id, *on);
    let painter = ui.painter();
    painter.rect_filled(rect, 11.0, if *on { p.accent } else { p.panel3 });
    if response.has_focus() {
        painter.rect_stroke(rect.expand(2.0), 13.0, Stroke::new(1.5, p.accent), egui::StrokeKind::Outside);
    }
    painter.circle_filled(egui::pos2(egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t), rect.center().y), 8.0, Color32::WHITE);
    let checked = *on;
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, checked, label));
    response
}

pub fn badge(ui: &mut Ui, text: &str, color: Color32) {
    let words = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(12.0), color);
    let (rect, response) = ui.allocate_exact_size(words.size() + egui::vec2(16.0, 6.0), Sense::hover());
    ui.painter().rect(rect, 99.0, tint(color, 0.14), Stroke::new(1.0, tint(color, 0.4)), egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - words.size() / 2.0, words, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, 9.0), Sense::hover());
    ui.painter().rect_filled(rect, 3.0, color);
}

pub fn bar(ui: &mut Ui, share: f64, color: Color32, width: f32) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width.max(20.0), 5.0), Sense::hover());
    ui.painter().rect_filled(rect, 2.5, p.panel3);
    let filled = rect.width() * (share.clamp(0.0, 1.0) as f32);
    ui.painter().rect_filled(Rect::from_min_size(rect.min, egui::vec2(filled, rect.height())), 2.5, color);
}

/// A small labelled figure.
pub fn stat(ui: &mut Ui, label: &str, value: &str, size: f32, width: f32) {
    let p = pal(ui);
    egui::Frame::new().fill(p.panel2).corner_radius(12).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(width - 24.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add(egui::Label::new(RichText::new(label).size(12.0).color(p.muted)).truncate());
            ui.add(egui::Label::new(bold(value, size)).truncate());
        });
    });
}

/// `count` figures side by side, sharing the width.
pub fn stats(ui: &mut Ui, figures: &[(&str, String)]) {
    let width = (ui.available_width() - 16.0 * (figures.len() as f32 - 1.0)) / figures.len() as f32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        for (label, value) in figures {
            stat(ui, label, value, 20.0, width);
        }
    });
}

// ---------------------------------------------------------------- formats
pub fn bytes(v: f64) -> String {
    if v >= 1_073_741_824.0 {
        format!("{:.2} GB", v / 1_073_741_824.0)
    } else {
        format!("{:.0} MB", v / 1_048_576.0)
    }
}

/// Local date and time of a Unix timestamp: (year, month, day, hour, minute, second).
fn local(ts: f64) -> (u16, u16, u16, u16, u16, u16) {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ticks = ((ts.max(0.0) + 11_644_473_600.0) * 1e7) as u64;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut here: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        FileTimeToSystemTime(&file, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut here);
    }
    (here.wYear, here.wMonth, here.wDay, here.wHour, here.wMinute, here.wSecond)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn month(m: u16) -> &'static str {
    MONTHS[(m.clamp(1, 12) - 1) as usize]
}
pub fn clock(ts: f64) -> String {
    let t = local(ts);
    format!("{:02}:{:02}:{:02}", t.3, t.4, t.5)
}
pub fn hour_minute(ts: f64) -> String {
    let t = local(ts);
    format!("{:02}:{:02}", t.3, t.4)
}
pub fn day(ts: f64) -> String {
    let t = local(ts);
    format!("{} {}, {}", month(t.1), t.2, t.0)
}
pub fn day_time(ts: f64) -> String {
    let t = local(ts);
    format!("{} {}, {:02}:{:02}", month(t.1), t.2, t.3, t.4)
}

pub fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
pub fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}
pub fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

// ---------------------------------------------------------------- tables
#[derive(Clone, Copy)]
pub enum Width {
    Px(f32),
    /// A share of whatever the fixed columns leave.
    Flex(f32),
}

pub struct Col {
    pub id: String,
    pub title: String,
    pub width: Width,
    pub right: bool,
    /// Cannot be hidden.
    pub fixed: bool,
    /// Hidden until chosen.
    pub off: bool,
    pub sortable: bool,
}

pub fn col(id: &str, title: &str, width: Width) -> Col {
    Col { id: id.into(), title: title.into(), width, right: false, fixed: false, off: false, sortable: true }
}

impl Col {
    pub fn right(mut self) -> Col {
        self.right = true;
        self
    }
    pub fn fixed(mut self) -> Col {
        self.fixed = true;
        self
    }
    pub fn off(mut self) -> Col {
        self.off = true;
        self
    }
    pub fn unsorted(mut self) -> Col {
        self.sortable = false;
        self
    }
}

pub enum Key {
    Num(f64),
    Text(String),
}

#[derive(Default)]
pub struct Sort {
    pub by: String,
    pub down: bool,
}

pub fn sort_by(by: &str, down: bool) -> Sort {
    Sort { by: by.into(), down }
}

/// Which columns the user chose to hide or show, remembered in config.json.
fn choices(table: &str) -> HashSet<String> {
    store::cfg()["columns"][table].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect()
}

fn toggle_choice(table: &str, id: &str) {
    let mut chosen = choices(table);
    if !chosen.remove(id) {
        chosen.insert(id.to_string());
    }
    let mut c = store::cfg();
    c["columns"][table] = json!(chosen);
    let _ = store::save_cfg(&c);
}

/// A table with sortable headers and a menu to hide columns. Only rows on screen are drawn.
/// Returns the row that was clicked, outside its buttons.
#[allow(clippy::too_many_arguments)]
pub fn table<R>(
    ui: &mut Ui,
    name: &str,
    columns: &[Col],
    rows: &[R],
    sort: &mut Sort,
    row_height: f32,
    nothing: &str,
    key: impl Fn(&R, &str) -> Key,
    mut cell: impl FnMut(&mut Ui, &R, &str, f32),
) -> Option<usize> {
    let p = pal(ui);
    let chosen = choices(name);
    // a choice flips a column's default: hidden ones are shown, shown ones hidden
    let shown: Vec<&Col> = columns.iter().filter(|c| c.fixed || c.off == chosen.contains(&c.id)).collect();
    let menu_width = 28.0;
    let total = ui.available_width();
    let fixed: f32 = shown.iter().map(|c| if let Width::Px(w) = c.width { w } else { 0.0 }).sum();
    let shares: f32 = shown.iter().map(|c| if let Width::Flex(s) = c.width { s } else { 0.0 }).sum();
    let spare = (total - fixed - menu_width).max(shares * 90.0);
    let widths: Vec<f32> = shown.iter().map(|c| match c.width { Width::Px(w) => w, Width::Flex(s) => spare * s / shares.max(0.001) }).collect();

    let cell_ui = |ui: &mut Ui, salt: (&str, usize, usize), rect: Rect, right: bool| -> Ui {
        let layout = if right { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) };
        let mut child = ui.new_child(UiBuilder::new().id_salt(salt).max_rect(rect.shrink2(egui::vec2(8.0, 0.0))).layout(layout));
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        child
    };

    let (head, _) = ui.allocate_exact_size(egui::vec2(total, 28.0), Sense::hover());
    let mut x = head.left();
    for (i, (c, w)) in shown.iter().zip(&widths).enumerate() {
        let rect = Rect::from_min_size(egui::pos2(x, head.top()), egui::vec2(*w, head.height()));
        let mut child = cell_ui(ui, (name, usize::MAX, i), rect, c.right);
        let mut label = c.title.to_uppercase();
        let sorted = sort.by == c.id;
        let mut job = LayoutJob::default();
        let color = if sorted { p.text } else { p.muted };
        job.append(&std::mem::take(&mut label), 0.0, TextFormat { font_id: FontId::new(12.0, bold_family()), color, valign: Align::Center, ..Default::default() });
        if sorted {
            let arrow = if sort.down { ic::SORT_DOWN } else { ic::SORT_UP };
            job.append(&arrow.to_string(), 4.0, TextFormat { font_id: FontId::new(10.0, icon_family()), color: p.accent, valign: Align::Center, ..Default::default() });
        }
        if c.sortable && !c.title.is_empty() {
            if child.add(egui::Button::new(job).frame(false)).clicked() {
                if sorted {
                    sort.down = !sort.down;
                } else {
                    *sort = Sort { by: c.id.clone(), down: !matches!(rows.first().map(|r| key(r, &c.id)), Some(Key::Text(_))) };
                }
            }
        } else {
            child.add(egui::Label::new(job));
        }
        x += w;
    }
    if columns.iter().any(|c| !c.fixed) {
        let rect = Rect::from_min_size(egui::pos2(head.right() - menu_width, head.top()), egui::vec2(menu_width, head.height()));
        let mut child = ui.new_child(UiBuilder::new().id_salt((name, "menu")).max_rect(rect).layout(Layout::right_to_left(Align::Center)));
        child.spacing_mut().button_padding = egui::vec2(4.0, 2.0);
        child.menu_button(glyph(ic::MORE, 14.0), |ui| {
            let note = muted(ui, "Columns");
            ui.label(note);
            for c in columns.iter().filter(|c| !c.fixed) {
                let mut visible = c.off == chosen.contains(&c.id);
                if ui.checkbox(&mut visible, &c.title).changed() {
                    toggle_choice(name, &c.id);
                }
            }
        })
        .response
        .on_hover_text("Show or hide columns");
    }
    ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0, p.line));

    let mut order: Vec<usize> = (0..rows.len()).collect();
    if columns.iter().any(|c| c.id == sort.by) {
        let keys: Vec<Key> = rows.iter().map(|r| key(r, &sort.by)).collect();
        order.sort_by(|&a, &b| {
            let o = match (&keys[a], &keys[b]) {
                (Key::Num(a), Key::Num(b)) => a.total_cmp(b),
                (Key::Text(a), Key::Text(b)) => a.cmp(b),
                _ => std::cmp::Ordering::Equal,
            };
            if sort.down {
                o.reverse()
            } else {
                o
            }
        });
    }
    if rows.is_empty() {
        let note = muted(ui, nothing);
        ui.add_space(4.0);
        ui.label(note);
        return None;
    }
    let mut clicked = None;
    let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 0.0);
    for &index in &order {
        let (row, _) = ui.allocate_exact_size(egui::vec2(total, row_height), Sense::hover());
        if !ui.is_rect_visible(row) {
            continue;
        }
        let response = ui.interact(row, ui.scope_id().with((name, "row", index)), Sense::click());
        if response.hovered() {
            ui.painter().rect_filled(row, 6.0, tint(p.panel2, 0.7));
        }
        let mut x = row.left();
        for (i, (c, w)) in shown.iter().zip(&widths).enumerate() {
            let rect = Rect::from_min_size(egui::pos2(x, row.top()), egui::vec2(*w, row_height));
            let mut child = cell_ui(ui, (name, index, i), rect, c.right);
            cell(&mut child, &rows[index], &c.id, *w - 16.0);
            x += w;
        }
        ui.painter().hline(row.x_range(), row.bottom(), Stroke::new(1.0, tint(p.line, 0.6)));
        if response.clicked() {
            clicked = Some(index);
        }
    }
    ui.spacing_mut().item_spacing.y = gap;
    clicked
}

// ---------------------------------------------------------------- charts
/// 1, 2 or 5 times a power of ten, at or above `v`.
pub fn nice_max(v: f64) -> f64 {
    let p = 10f64.powf(v.max(1.0).log10().floor());
    let n = v.max(1.0) / p;
    p * if n <= 1.0 { 1.0 } else if n <= 2.0 { 2.0 } else if n <= 5.0 { 5.0 } else { 10.0 }
}

/// Plot area with three labelled grid lines; returns the area inside the labels.
pub fn frame_chart(ui: &mut Ui, height: f32, label_width: f32, bottom: f32, max: f64, format: impl Fn(f64) -> String) -> (Rect, Response) {
    let p = pal(ui);
    let (area, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    let plot = Rect::from_min_max(area.min + egui::vec2(label_width, 8.0), area.max - egui::vec2(4.0, bottom));
    for f in [0.0, 0.5, 1.0] {
        let y = plot.bottom() - plot.height() * f;
        ui.painter().hline(plot.x_range(), y, Stroke::new(1.0, p.line));
        ui.painter().text(egui::pos2(plot.left() - 6.0, y), egui::Align2::RIGHT_CENTER, format(max * f as f64), FontId::proportional(12.0), p.muted);
    }
    (plot, response)
}

pub fn polyline(ui: &Ui, points: Vec<Pos2>, color: Color32, width: f32) {
    if points.len() > 1 {
        ui.painter().add(egui::Shape::line(points, Stroke::new(width, color)));
    }
}

/// Fill between two heights over neighbouring x positions, without the seams separate shapes would leave.
pub fn fill(mesh: &mut egui::Mesh, x: Vec2, bottom: Vec2, top: Vec2, color: Color32) {
    let base = mesh.vertices.len() as u32;
    for point in [egui::pos2(x.x, bottom.x), egui::pos2(x.x, top.x), egui::pos2(x.y, top.y), egui::pos2(x.y, bottom.y)] {
        mesh.colored_vertex(point, color);
    }
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base, base + 2, base + 3);
}

pub fn spark(ui: &mut Ui, values: &[Value], color: Color32, size: Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let v: Vec<f64> = values.iter().map(num).collect();
    let (low, high) = v.iter().fold((f64::MAX, 1.0f64), |(l, h), &x| (l.min(x), h.max(x)));
    let points = v.iter().enumerate().map(|(i, &x)| {
        let along = i as f32 / (v.len().max(2) - 1) as f32;
        let up = ((x - low) / (high - low).max(1.0)) as f32;
        egui::pos2(rect.left() + along * rect.width(), rect.bottom() - 2.0 - up * (rect.height() - 4.0))
    });
    polyline(ui, points.collect(), color, 1.5);
}
