//! The notch: a small bar at a screen edge with one line (or a column, at the sides) of live stats. Click it to bring the
//! dashboard back; right-click for a menu. A per-pixel-alpha layered window, so every curve is anti-aliased.
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ptr::{null, null_mut};
use std::sync::{LazyLock, Mutex};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::draw::{Align, Canvas, Font, Measure, Part, Style};
use crate::store::{self, cfg, lock};
use crate::{draw, monitor, net, procs, win, window};

pub const MODES: [&str; 5] = ["off", "minimized", "hidden", "desktop", "always"];
pub const SIDES: [&str; 4] = ["top", "bottom", "left", "right"];
const GB: f64 = 1_073_741_824.0;
const MB: f64 = 1_048_576.0;

const fn argb(r: u32, g: u32, b: u32) -> u32 {
    0xFF00_0000 | (r << 16) | (g << 8) | b
}
const BG: u32 = argb(9, 11, 16);
const TEXT: u32 = argb(232, 238, 246);
const MUTED: u32 = argb(135, 148, 167);
const OK: u32 = argb(52, 195, 143);
const WARN: u32 = argb(242, 180, 65);
const BAD: u32 = argb(239, 106, 100);
const ACCENT: u32 = argb(110, 160, 255);
const LINE: u32 = argb(60, 72, 92);
const GPU: u32 = argb(190, 130, 255);

/// What other threads tell the notch.
#[derive(Default)]
struct Shared {
    flash: (String, f64),
    preview: f64,
    gpu: Option<f64>,
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(Default::default);

/// Show a short message for a few seconds (limiter actions).
pub fn flash(text: &str) {
    lock(&SHARED).flash = (text.chars().take(64).collect(), win::now() + 6.0);
}

pub fn preview() {
    lock(&SHARED).preview = win::now() + 6.0;
}

pub fn set_gpu(v: Option<f64>) {
    lock(&SHARED).gpu = v;
}

fn choice(key: &str, allowed: &[&'static str], default: &'static str) -> &'static str {
    let c = cfg();
    let v = c[key].as_str().unwrap_or("");
    allowed.iter().copied().find(|a| *a == v).unwrap_or(default)
}

pub fn mode() -> &'static str {
    choice("minibar", &MODES, "hidden")
}

pub fn side() -> &'static str {
    choice("notch_side", &SIDES, "bottom")
}

/// "fixed" = visible whenever the show-mode says so; "edge" = hidden until the mouse reaches its screen edge.
pub fn behavior() -> &'static str {
    choice("notch_behavior", &["fixed", "edge"], "fixed")
}

pub fn opacity() -> i64 {
    store::int(&cfg()["notch_opacity"], 100).unwrap_or(100).clamp(25, 100)
}

fn rate_text(b: f64) -> String {
    if b >= MB * 0.95 {
        format!("{:.1} MB/s", b / MB)
    } else if b >= 1024.0 {
        format!("{:.0} KB/s", b / 1024.0)
    } else {
        format!("{b:.0} B/s")
    }
}

fn app_color(name: &str) -> u32 {
    let h = f64::from(name.chars().enumerate().fold(0u32, |a, (i, c)| (a + c as u32 * (i as u32 + 3)) % 360)) / 360.0;
    let (s, v) = (0.55, 0.95);
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i as u32 % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    argb((r * 255.0) as u32, (g * 255.0) as u32, (b * 255.0) as u32)
}

/// Everything the notch shows.
struct Data {
    pct: f64,
    used: f64,
    total: f64,
    level: u32,
    alarm: bool,
    cpu: f64,
    gpu: Option<f64>,
    net: Option<(f64, f64)>,
    top: Option<(String, f64)>,
    flash: Option<String>,
    hist: Vec<f64>,
}

enum Item {
    Icon(Icon, u32),
    Text(String, u32, bool),
    Spark(u32),
    Sep,
    Dot(u32),
}

#[derive(Clone, Copy)]
enum Icon {
    Ram,
    Cpu,
    Gpu,
    Down,
    Up,
}

/// The horizontal (top / bottom) layout as a list of items.
fn items(d: &Data) -> Vec<Item> {
    let text = |s: String, c: u32, bold: bool| Item::Text(s, c, bold);
    let mut out = vec![
        Item::Icon(Icon::Ram, d.level),
        text(format!("{:.0}%", d.pct), TEXT, true),
        text(format!("{:.1} / {:.1} GB", d.used / GB, d.total / GB), MUTED, false),
        Item::Spark(d.level),
        Item::Sep,
        Item::Icon(Icon::Cpu, ACCENT),
        text("CPU ".into(), MUTED, false),
        text(format!("{:.0}%", d.cpu), TEXT, true),
    ];
    if let Some(g) = d.gpu {
        out.extend([Item::Sep, Item::Icon(Icon::Gpu, GPU), text("GPU ".into(), MUTED, false), text(format!("{g:.0}%"), TEXT, true)]);
    }
    if let Some((down, up)) = d.net {
        out.extend([Item::Sep, Item::Icon(Icon::Down, OK), text(rate_text(down), TEXT, false), Item::Icon(Icon::Up, WARN), text(rate_text(up), TEXT, false)]);
    }
    out.push(Item::Sep);
    if let Some(f) = &d.flash {
        out.push(text(format!("\u{26a1} {f}"), ACCENT, true));
    } else if let Some((name, rss)) = &d.top {
        let size = if *rss >= GB { format!("  {:.1} GB", rss / GB) } else { format!("  {:.0} MB", rss / MB) };
        out.extend([Item::Dot(app_color(name)), text(name.clone(), TEXT, false), text(size, MUTED, false)]);
    }
    out
}

/// Small vector icons: RAM stick, CPU chip, graphics card, down / up arrows.
fn icon(c: &Canvas, scale: f64, kind: Icon, x: f64, cy: f64, s: f64, color: u32) {
    let w = (1.5 * scale).max(1.3);
    let line = |x1, y1, x2, y2| c.line(color, w, x1, y1, x2, y2);
    match kind {
        Icon::Ram => {
            c.rect(color, w, x, cy - s * 0.30, s, s * 0.52);
            for k in 0..3 {
                c.fill_rect(color, x + s * (0.17 + 0.28 * f64::from(k)), cy - s * 0.15, s * 0.16, s * 0.22);
            }
            for k in 0..4 {
                let px = x + s * (0.14 + 0.24 * f64::from(k));
                line(px, cy + s * 0.26, px, cy + s * 0.42);
            }
        }
        Icon::Cpu => {
            let q = s * 0.56;
            c.rect(color, w, x + (s - q) / 2.0, cy - q / 2.0, q, q);
            c.fill_rect(color, x + s / 2.0 - s * 0.12, cy - s * 0.12, s * 0.24, s * 0.24);
            for d in [-0.14, 0.14] {
                line(x + s / 2.0 + s * d, cy - q / 2.0, x + s / 2.0 + s * d, cy - q / 2.0 - s * 0.16);
                line(x + s / 2.0 + s * d, cy + q / 2.0, x + s / 2.0 + s * d, cy + q / 2.0 + s * 0.16);
                line(x + (s - q) / 2.0, cy + s * d, x + (s - q) / 2.0 - s * 0.16, cy + s * d);
                line(x + (s + q) / 2.0, cy + s * d, x + (s + q) / 2.0 + s * 0.16, cy + s * d);
            }
        }
        Icon::Gpu => {
            c.rect(color, w, x, cy - s * 0.30, s, s * 0.52);
            c.ellipse(color, w, x + s * 0.50, cy - s * 0.20, s * 0.32);
            c.fill_rect(color, x + s * 0.14, cy - s * 0.12, s * 0.20, s * 0.16);
            line(x + s * 0.08, cy + s * 0.22, x + s * 0.08, cy + s * 0.44);
        }
        Icon::Down | Icon::Up => {
            let (mut top, mut bottom, mut head) = (cy - s * 0.42, cy + s * 0.42, s * 0.28);
            if matches!(kind, Icon::Up) {
                std::mem::swap(&mut top, &mut bottom);
                head = -head;
            }
            let cx = x + s / 2.0;
            line(cx, top, cx, bottom);
            c.polyline(color, w, &[(cx - s * 0.30, bottom - head), (cx, bottom), (cx + s * 0.30, bottom - head)]);
        }
    }
}

fn sparkline(c: &Canvas, st: &Style, hist: &[f64], x: f64, y: f64, w: f64, h: f64, color: u32) {
    let lo = hist.iter().copied().fold(f64::MAX, f64::min);
    let hi = hist.iter().copied().fold(f64::MIN, f64::max).max(lo + 4.0);
    let pts: Vec<(f64, f64)> = hist.iter().enumerate().map(|(i, v)| (x + i as f64 * (w - 1.0) / (hist.len() - 1) as f64, y + h - (v - lo) / (hi - lo) * h)).collect();
    c.curve(color, 1.7 * st.scale, &pts);
    if let Some(last) = pts.last() {
        c.dot(color, last.0 - f64::from(st.px(2)), last.1 - f64::from(st.px(2)), f64::from(st.px(4)));
    }
}

/// Vertical layout for the left / right placement. Without a canvas it only measures. Returns the height.
fn column(st: &Style, c: Option<&Canvas>, d: &Data, width: i32) -> i32 {
    let p = |v: i32| st.px(v);
    let f = f64::from;
    let px = p(18);
    let iw = width - 2 * px;
    let mut y = p(14);
    let row = |y: &mut i32, kind: Icon, label: &str, value: String, color: u32| {
        let h = p(22);
        if let Some(c) = c {
            icon(c, st.scale, kind, f(px), f(*y) + f(h) / 2.0, f(p(15)), color);
            c.text(st, label, Font::Reg, Align::Left, MUTED, f(px + p(23)), f(*y), f(iw), f(h));
            c.text(st, &value, Font::Big, Align::Right, TEXT, f(px), f(*y), f(iw), f(h));
        }
        *y += h;
    };
    let bar = |y: &mut i32, frac: f64, color: u32| {
        *y += p(3);
        let bh = p(5);
        if let Some(c) = c {
            let mid = f(*y) + f(bh) / 2.0;
            let start = f(px) + f(bh) / 2.0;
            c.line(LINE, f(bh), start, mid, f(px + iw) - f(bh) / 2.0, mid);
            if frac > 0.005 {
                c.line(color, f(bh), start, mid, start + f(iw - bh) * frac.min(1.0), mid);
            }
        }
        *y += bh + p(9);
    };
    let sep = |y: &mut i32| {
        *y += p(5);
        if let Some(c) = c {
            c.line(LINE, st.scale, f(px), f(*y), f(px + iw), f(*y));
        }
        *y += p(10);
    };
    row(&mut y, Icon::Ram, "RAM", format!("{:.0}%", d.pct), d.level);
    bar(&mut y, d.pct / 100.0, d.level);
    if let Some(c) = c {
        c.text(st, &format!("{:.1} / {:.1} GB", d.used / GB, d.total / GB), Font::Small, Align::Left, MUTED, f(px), f(y), f(iw), f(p(15)));
    }
    y += p(17);
    if let Some(c) = c {
        if d.hist.len() >= 3 {
            sparkline(c, st, &d.hist, f(px), f(y + p(2)), f(iw), f(p(22)), d.level);
        }
    }
    y += p(30);
    sep(&mut y);
    row(&mut y, Icon::Cpu, "CPU", format!("{:.0}%", d.cpu), ACCENT);
    bar(&mut y, d.cpu / 100.0, ACCENT);
    if let Some(g) = d.gpu {
        y += p(2);
        row(&mut y, Icon::Gpu, "GPU", format!("{g:.0}%"), GPU);
        bar(&mut y, g / 100.0, GPU);
    }
    sep(&mut y);
    if let Some((down, up)) = d.net {
        row(&mut y, Icon::Down, "Download", rate_text(down), OK);
        y += p(4);
        row(&mut y, Icon::Up, "Upload", rate_text(up), WARN);
        sep(&mut y);
    }
    if let Some(msg) = &d.flash {
        if let Some(c) = c {
            // room for four lines: the whole message
            c.text(st, &format!("\u{26a1} {msg}"), Font::Bold, Align::Wrap, ACCENT, f(px), f(y), f(iw), f(p(70)));
        }
        y += p(72);
    } else if let Some((name, rss)) = &d.top {
        if let Some(c) = c {
            c.dot(app_color(name), f(px), f(y + p(7)), f(p(9)));
            c.text(st, name, Font::Reg, Align::Left, TEXT, f(px + p(16)), f(y), f(iw - p(16) - p(60)), f(p(22)));
            let size = if *rss >= GB { format!("{:.1} GB", rss / GB) } else { format!("{:.0} MB", rss / MB) };
            c.text(st, &size, Font::Small, Align::Right, MUTED, f(px), f(y), f(iw), f(p(22)));
        }
        y += p(22);
    }
    y + p(14)
}

struct Notch {
    style: Style,
    measure: Measure,
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    /// the pixels of `bitmap`
    bits: *mut u8,
    size: (i32, i32),
    side: &'static str,
    shown: bool,
    /// (direction, start)
    anim: Option<(i32, f64)>,
    near_until: f64,
    eligible: bool,
    last_want: bool,
    ticks: u64,
    hist: VecDeque<f64>,
    net_last: Option<(f64, u64, u64)>,
    net: Option<(f64, f64)>,
    cpu: procs::CpuLoad,
}

fn work_area() -> RECT {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as *mut _, 0) }; // the screen minus the taskbar
    r
}

fn screen_width() -> i32 {
    unsafe { GetSystemMetrics(SM_CXSCREEN) }
}

/// True when the user is looking at the desktop: it has focus, or every app window is minimized / hidden.
fn on_desktop() -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if !fg.is_null() && ["Progman", "WorkerW"].contains(&window::class_name(fg).as_str()) {
        return true;
    }
    let shell = ["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Progman", "WorkerW", "RamCapperMiniBar", "RamCapperTray", "NotifyIconOverflowWindow",
        "TopLevelWindowForOverflowXamlIsland", "XamlExplorerHostIslandWindow"];
    let mut found = false;
    window::each_window(|h| unsafe {
        if IsWindowVisible(h) == 0 || IsIconic(h) != 0 || shell.contains(&window::class_name(h).as_str()) || GetWindowTextLengthW(h) == 0 {
            return true;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        // tool windows / never-activated overlays are not "apps"
        if (ex & 0x80 != 0 && ex & 0x40000 == 0) || ex & 0x0800_0000 != 0 {
            return true;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(h, 14, &mut cloaked as *mut _ as *mut _, 4) == 0 && cloaked != 0 {
            return true; // hidden UWP shells
        }
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(h, &mut r);
        if r.right - r.left < 120 || r.bottom - r.top < 60 {
            return true;
        }
        found = true;
        false // one is enough: not the desktop
    });
    !found
}

fn want_visible() -> bool {
    if win::now() < lock(&SHARED).preview {
        return true;
    }
    match mode() {
        "off" => false,
        "always" => true,
        "desktop" => on_desktop(),
        m => {
            let wins = window::find();
            if m == "minimized" {
                !wins.is_empty() && wins.iter().all(|&h| unsafe { IsIconic(h) != 0 })
            } else {
                !wins.iter().any(|&h| unsafe { IsIconic(h) == 0 })
            }
        }
    }
}

impl Notch {
    fn new(scale: f64) -> Notch {
        draw::startup();
        let screen = unsafe { GetDC(null_mut()) };
        Notch {
            style: Style::new(scale),
            measure: Measure::new(screen),
            screen,
            memory: unsafe { CreateCompatibleDC(screen) },
            bitmap: null_mut(),
            bits: null_mut(),
            size: (0, 0),
            side: "top",
            shown: false,
            anim: None,
            near_until: 0.0,
            eligible: false,
            last_want: false,
            ticks: 0,
            hist: VecDeque::new(),
            net_last: None,
            net: None,
            cpu: procs::CpuLoad::start(),
        }
    }

    fn data(&mut self) -> Option<Data> {
        let (sys, top) = {
            let s = monitor::state();
            (s.sys, s.apps.values().max_by_key(|a| a.rss).map(|a| (a.name.clone(), a.rss as f64)))
        };
        if sys.total == 0 {
            return None;
        }
        let global = cfg()["global"].clone();
        let limit = if store::truthy(&global["enabled"], false) { global["threshold"].as_f64().unwrap_or(90.0) } else { 90.0 };
        let (gpu, flash) = {
            let s = lock(&SHARED);
            (s.gpu, (win::now() < s.flash.1 && !s.flash.0.is_empty()).then(|| s.flash.0.clone()))
        };
        let pct = sys.percent;
        Some(Data {
            pct,
            used: sys.used as f64,
            total: sys.total as f64,
            level: if pct >= limit { BAD } else if pct >= 70.0 { WARN } else { OK },
            alarm: pct >= limit,
            cpu: self.cpu.read(), // whole machine (all cores), not a single process
            gpu,
            net: self.net,
            top,
            flash,
            hist: self.hist.iter().copied().collect(),
        })
    }

    fn render(&mut self) -> bool {
        let Some(d) = self.data() else { return false };
        let side = side();
        let horizontal = side == "top" || side == "bottom";
        let st = &self.style;
        let (margin, radius) = (st.px(2), st.px(16));
        let gap = st.px(9);
        let list = if horizontal { items(&d) } else { Vec::new() };
        let widths: Vec<i32> = list
            .iter()
            .map(|it| match it {
                Item::Dot(_) => st.px(9),
                Item::Icon(..) => st.px(15),
                Item::Spark(_) => st.px(60),
                Item::Sep => st.px(13),
                Item::Text(s, _, bold) => self.measure.width(st, s, *bold),
            })
            .collect();
        let pad = st.px(16);
        let (w, h) = if horizontal {
            let content: i32 = widths.iter().sum::<i32>() + gap * (list.len() as i32 - 1);
            (st.px(140).max(2 * margin + 2 * pad + content), st.px(36))
        } else {
            let w = st.px(204);
            (w, column(st, None, &d, w))
        };
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..unsafe { std::mem::zeroed() } };
        let mut bits: *mut core::ffi::c_void = null_mut();
        let dib = unsafe { CreateDIBSection(self.memory, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
        if dib.is_null() || bits.is_null() {
            return false;
        }
        unsafe {
            SelectObject(self.memory, dib);
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
        self.bitmap = dib;
        self.bits = bits as *mut u8;
        self.size = (w, h);
        self.side = side;
        // SAFETY: the DIB holds w * h 32-bit pixels and outlives the canvas.
        let c = unsafe { Canvas::over(bits as *mut u8, w, h) };
        // The body is flush with the screen edge it hangs from (its sides start outside the bitmap, so no line is drawn along
        // that edge) and has rounded corners on the free side. The outline is inset by half the rim so the rim is never clipped.
        let rim = (1.5 * st.scale).round().max(1.0);
        let o = rim / 2.0 + f64::from(margin) / 2.0;
        let (fw, fh, r) = (f64::from(w), f64::from(h), f64::from(radius));
        let d2 = 2.0 * r;
        use Part::{Arc, Line};
        let parts = match side {
            "top" => [Line(o, -6.0, o, fh - o - r), Arc(o, fh - o - d2, d2, 180.0, -90.0), Line(o + r, fh - o, fw - o - r, fh - o),
                Arc(fw - o - d2, fh - o - d2, d2, 90.0, -90.0), Line(fw - o, fh - o - r, fw - o, -6.0)],
            "bottom" => [Line(o, fh + 6.0, o, o + r), Arc(o, o, d2, 180.0, 90.0), Line(o + r, o, fw - o - r, o), Arc(fw - o - d2, o, d2, 270.0, 90.0),
                Line(fw - o, o + r, fw - o, fh + 6.0)],
            "left" => [Line(-6.0, o, fw - o - r, o), Arc(fw - o - d2, o, d2, 270.0, 90.0), Line(fw - o, o + r, fw - o, fh - o - r),
                Arc(fw - o - d2, fh - o - d2, d2, 0.0, 90.0), Line(fw - o - r, fh - o, -6.0, fh - o)],
            _ => [Line(fw + 6.0, o, o + r, o), Arc(o, o, d2, 270.0, -90.0), Line(o, o + r, o, fh - o - r), Arc(o, fh - o - d2, d2, 180.0, -90.0),
                Line(o + r, fh - o, fw + 6.0, fh - o)],
        };
        let pulse = d.alarm && (win::now() * 1.6) as i64 % 2 != 0;
        let glow = (d.level & 0x00FF_FFFF) | (if pulse { 255u32 } else { 215 } << 24);
        c.shape(&parts, BG, glow, rim);
        if !horizontal {
            column(st, Some(&c), &d, w);
            return true;
        }
        let mut x = margin + pad;
        for (item, &width) in list.iter().zip(&widths) {
            let (fx, fwd) = (f64::from(x), f64::from(width));
            match item {
                Item::Dot(color) => c.dot(*color, fx, (fh - fwd) / 2.0, fwd),
                Item::Spark(color) => {
                    if d.hist.len() >= 3 {
                        sparkline(&c, st, &d.hist, fx, (fh - f64::from(st.px(15))) / 2.0, fwd, f64::from(st.px(15)), *color);
                    }
                }
                Item::Icon(kind, color) => icon(&c, st.scale, *kind, fx, fh / 2.0, fwd, *color),
                Item::Sep => c.line(LINE, st.scale, fx + fwd / 2.0, f64::from(st.px(10)), fx + fwd / 2.0, fh - f64::from(st.px(10))),
                Item::Text(s, color, bold) => {
                    let font = if *bold { Font::Bold } else { Font::Reg };
                    c.text(st, s, font, Align::Line, *color, fx, 0.0, fwd + f64::from(st.px(6)), fh);
                }
            }
            x += width + gap;
        }
        true
    }

    /// Place the notch on its edge; `p` is how far it has slid out (0 = hidden behind the edge, 1 = fully out).
    fn present(&self, hwnd: HWND, p: f64) {
        let ((w, h), wa, sw) = (self.size, work_area(), screen_width());
        let hide = 1.0 - p;
        let slide = |len: i32| (f64::from(len) * hide) as i32;
        let (x, y) = match self.side {
            "top" => ((sw - w) / 2, wa.top - slide(h)),
            "bottom" => ((sw - w) / 2, wa.bottom - h + slide(h)),
            "left" => (wa.left - slide(w), wa.top + (wa.bottom - wa.top - h) / 2),
            _ => (wa.right - w + slide(w), wa.top + (wa.bottom - wa.top - h) / 2),
        };
        let dst = POINT { x, y };
        let size = SIZE { cx: w, cy: h };
        let src = POINT { x: 0, y: 0 };
        // constant alpha = the opacity setting, on top of the per-pixel alpha
        let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: (opacity() * 255 / 100) as u8, AlphaFormat: 1 };
        unsafe { UpdateLayeredWindow(hwnd, self.screen, &dst, &size, self.memory, &src, 0, &blend, ULW_ALPHA) };
    }

    /// (position, finished): slides out with ease-out, back in with ease-in.
    fn anim_position(&self) -> (f64, bool) {
        let Some((direction, t0)) = self.anim else { return (1.0, false) };
        let t = ((win::now() - t0) / 0.30).min(1.0);
        let p = if direction > 0 { 1.0 - (1.0 - t).powi(3) } else { (1.0 - t).powi(3) };
        (p, t >= 1.0)
    }

    fn start_anim(&mut self, hwnd: HWND, direction: i32) {
        self.anim = Some((direction, win::now()));
        unsafe { SetTimer(hwnd, 2, 15, None) };
    }

    fn on_anim(&mut self, hwnd: HWND) {
        let (p, done) = self.anim_position();
        self.present(hwnd, p);
        if done {
            unsafe { KillTimer(hwnd, 2) };
            if self.anim.take().is_some_and(|a| a.0 < 0) {
                self.shown = false;
                unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
        }
    }

    fn update_visibility(&mut self, hwnd: HWND) {
        let eligible = want_visible();
        self.eligible = eligible;
        let mut want = eligible;
        if eligible && behavior() == "edge" && win::now() >= lock(&SHARED).preview {
            want = win::now() < self.near_until; // waits for the mouse at the screen edge
        }
        self.last_want = want;
        let hiding = self.anim.is_some_and(|a| a.0 < 0);
        if want && (!self.shown || hiding) {
            if self.render() {
                unsafe {
                    if !self.shown {
                        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    }
                    SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE);
                }
                self.shown = true;
                self.start_anim(hwnd, 1);
            }
        } else if want && self.shown {
            if self.render() {
                self.present(hwnd, self.anim_position().0);
            }
        } else if !want && self.shown && !hiding {
            self.start_anim(hwnd, -1);
        }
    }

    /// Is the mouse at the screen edge the notch sits on (within its span), or still over the notch while it is out?
    fn near_edge(&self, pt: POINT) -> bool {
        let side = side();
        let st = &self.style;
        let wa = work_area();
        let (mut w, mut h) = self.size;
        if w == 0 {
            (w, h) = if side == "top" || side == "bottom" { (st.px(820), st.px(36)) } else { (st.px(204), st.px(330)) };
        }
        let sw = screen_width();
        let (band, pad, hold) = (st.px(4), st.px(28), st.px(10));
        let out = self.shown && win::now() < self.near_until; // currently slid out: be forgiving
        let across_x = (pt.x - sw / 2).abs() <= w / 2 + pad;
        let across_y = (pt.y - (wa.top + wa.bottom) / 2).abs() <= h / 2 + pad;
        match side {
            "top" => across_x && (pt.y <= wa.top + band || (out && pt.y <= wa.top + h + hold)),
            "bottom" => across_x && (pt.y >= wa.bottom - band || (out && pt.y >= wa.bottom - h - hold)),
            "left" => across_y && (pt.x <= wa.left + band || (out && pt.x <= wa.left + w + hold)),
            _ => across_y && (pt.x >= wa.right - band || (out && pt.x >= wa.right - w - hold)),
        }
    }

    /// 80 ms mouse watcher, only active in the "pop out at the edge" behaviour.
    fn hover(&mut self, hwnd: HWND) {
        if behavior() != "edge" || !self.eligible {
            return;
        }
        let mut pt = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut pt) };
        let now = win::now();
        if self.near_edge(pt) {
            self.near_until = now + 0.7; // stay out a moment after the mouse leaves
        }
        let want = now < self.near_until || now < lock(&SHARED).preview;
        if want != self.last_want {
            self.last_want = want;
            self.update_visibility(hwnd);
        }
    }

    fn on_tick(&mut self, hwnd: HWND) {
        self.ticks += 1;
        let ((rx, tx), now) = (net::io_counters(), win::now());
        if let Some((t0, r0, s0)) = self.net_last {
            let dt = (now - t0).max(0.2);
            let (d, u) = (rx.saturating_sub(r0) as f64 / dt, tx.saturating_sub(s0) as f64 / dt);
            let old = self.net.unwrap_or((d, u));
            self.net = Some((old.0 * 0.4 + d * 0.6, old.1 * 0.4 + u * 0.6)); // light smoothing so it doesn't flicker
        }
        self.net_last = Some((now, rx, tx));
        if self.ticks % 2 == 0 {
            // one history sample per second
            let s = monitor::state().sys;
            if s.total > 0 {
                self.hist.push_back(s.percent);
                if self.hist.len() > 60 {
                    self.hist.pop_front();
                }
            }
        }
        self.update_visibility(hwnd);
    }
}

thread_local! {
    static NOTCH: RefCell<Option<Notch>> = const { RefCell::new(None) };
}

/// Run `f` on the notch unless it is already busy (window calls can re-enter the window procedure).
fn with_notch(f: impl FnOnce(&mut Notch)) {
    NOTCH.with(|n| {
        if let Ok(mut n) = n.try_borrow_mut() {
            if let Some(n) = n.as_mut() {
                f(n);
            }
        }
    });
}

fn menu(hwnd: HWND) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let menu = CreatePopupMenu();
        for (flags, id, text) in [(0, 1, "Open RamCapper"), (0, 2, "Optimize now"), (0, 3, "Turn off notch"), (MF_SEPARATOR, 0, ""), (0, 4, "Quit RamCapper")] {
            let t = win::wide(text);
            AppendMenuW(menu, flags, id, if flags == MF_SEPARATOR { null() } else { t.as_ptr() });
        }
        SetForegroundWindow(hwnd);
        TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            with_notch(|n| match wparam {
                2 => n.on_anim(hwnd),
                3 => n.hover(hwnd),
                _ => n.on_tick(hwnd),
            });
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT, // never take focus
        WM_LBUTTONUP => {
            lock(&SHARED).preview = 0.0;
            std::thread::spawn(window::show);
            0
        }
        WM_RBUTTONUP => {
            menu(hwnd);
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                1 => {
                    std::thread::spawn(window::show);
                }
                2 => {
                    std::thread::spawn(|| monitor::trim_apps(None));
                }
                3 => {
                    let mut c = cfg();
                    c["minibar"] = "off".into();
                    let _ = store::save_cfg(&c);
                }
                4 => {
                    std::thread::spawn(|| crate::life::quit(true));
                }
                _ => {}
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// The notch's own thread: window, timers and message loop.
pub fn run() {
    unsafe {
        let scale = match GetDpiForSystem() {
            0 => 1.0,
            dpi => f64::from(dpi) / 96.0,
        };
        let notch = Notch::new(scale);
        NOTCH.with(|n| *n.borrow_mut() = Some(notch));
        let class = win::wide("RamCapperMiniBar");
        let title = win::wide("RamCapper mini bar");
        let instance = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.lpszClassName = class.as_ptr();
        wc.hInstance = instance;
        wc.hCursor = LoadCursorW(null_mut(), IDC_HAND);
        RegisterClassW(&wc);
        // topmost tool window (no taskbar button), per-pixel-alpha layered, never activated
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(ex, class.as_ptr(), title.as_ptr(), WS_POPUP, 0, 0, 10, 10, null_mut(), null_mut(), instance, null());
        SetTimer(hwnd, 1, 500, None);
        SetTimer(hwnd, 3, 80, None); // mouse watcher for the "pop out at the edge" behaviour
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_and_layout_items() {
        assert_eq!((rate_text(500.0), rate_text(2048.0), rate_text(MB)), ("500 B/s".into(), "2 KB/s".into(), "1.0 MB/s".into()));
        let d = Data { pct: 50.0, used: GB, total: 2.0 * GB, level: OK, alarm: false, cpu: 1.0, gpu: None, net: None, top: Some(("a.exe".into(), GB)), flash: None, hist: vec![] };
        assert_eq!(items(&d).len(), 12);
        assert_eq!(app_color("a.exe") >> 24, 255);
    }

    /// Set RC_NOTCH_PNG to a folder to also save the pictures.
    #[test]
    fn renders_on_every_side() {
        {
            let mut s = monitor::state();
            s.sys = monitor::SysInfo { total: 16 << 30, used: 13 << 30, percent: 82.0, ..Default::default() };
            let name = "startmenuexperiencehost.exe".to_string();
            s.apps.insert(name.clone(), monitor::App { name, rss: 2 << 30, ..Default::default() });
        }
        set_gpu(Some(100.0));
        let mut n = Notch::new(1.0);
        n.hist.extend([60.0, 64.0, 63.0, 70.0, 74.0, 73.0, 80.0, 82.0]);
        n.net = Some((118.4 * MB, 1023.0 * 1024.0));
        for side in SIDES {
            cfg()["notch_side"] = side.into();
            assert!(n.render());
            let (w, h) = n.size;
            assert!(if side == "top" || side == "bottom" { w > 500 && h == 36 } else { w == 204 && h > 250 }, "{side} {w}x{h}");
            // premultiplied BGRA -> RGBA
            let bgra = unsafe { std::slice::from_raw_parts(n.bits, (w * h * 4) as usize) };
            let rgba: Vec<u8> = bgra
                .chunks_exact(4)
                .flat_map(|p| {
                    let c = |v: u8| if p[3] == 0 { 0 } else { (u32::from(v) * 255 / u32::from(p[3])).min(255) as u8 };
                    [c(p[2]), c(p[1]), c(p[0]), p[3]]
                })
                .collect();
            assert!(rgba.chunks_exact(4).filter(|p| p[3] > 200).count() as i32 > w * h / 2, "{side} body not filled");
            if let Ok(dir) = std::env::var("RC_NOTCH_PNG") {
                std::fs::write(format!("{dir}/rs_notch_{side}.png"), crate::icons::png(w as u32, h as u32, &rgba)).unwrap();
            }
        }
    }

    #[test]
    fn draws_both_layouts() {
        draw::startup();
        let st = Style::new(1.0);
        let d = Data { pct: 80.0, used: GB, total: 2.0 * GB, level: WARN, alarm: false, cpu: 100.0, gpu: Some(5.0), net: Some((MB, 10.0)),
            top: Some(("x.exe".into(), GB)), flash: None, hist: vec![1.0, 2.0, 3.0] };
        let h = column(&st, None, &d, 204);
        let mut px = vec![0u8; (204 * h * 4) as usize];
        let c = unsafe { Canvas::over(px.as_mut_ptr(), 204, h) };
        assert_eq!(column(&st, Some(&c), &d, 204), h);
        drop(c);
        assert!(px.chunks_exact(4).filter(|p| p[3] > 0).count() > 500);
    }
}
