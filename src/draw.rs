//! Just enough GDI+ for the notch: anti-aliased shapes and text into a 32-bit premultiplied bitmap.
use std::ptr::null_mut;

use windows_sys::Win32::Graphics::GdiPlus::*;

use crate::win;

/// Fonts and string formats; created once. `scale` is the screen's DPI factor.
pub struct Style {
    pub scale: f64,
    reg: *mut GpFont,
    bold: *mut GpFont,
    small: *mut GpFont,
    big: *mut GpFont,
    /// one line, trailing spaces measured, vertically centred
    line: *mut GpStringFormat,
    left: *mut GpStringFormat,
    right: *mut GpStringFormat,
    wrap: *mut GpStringFormat,
}

#[derive(Clone, Copy)]
pub enum Font {
    Reg,
    Bold,
    Small,
    Big,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Line,
    Left,
    Right,
    Wrap,
}

pub fn startup() {
    let input = GdiplusStartupInput { GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0 };
    let mut token = 0usize;
    unsafe { GdiplusStartup(&mut token, &input, null_mut()) };
}

impl Style {
    pub fn new(scale: f64) -> Style {
        unsafe {
            let mut family: *mut GpFontFamily = null_mut();
            let segoe = win::wide("Segoe UI");
            GdipCreateFontFamilyFromName(segoe.as_ptr(), null_mut(), &mut family);
            if family.is_null() {
                let arial = win::wide("Arial");
                GdipCreateFontFamilyFromName(arial.as_ptr(), null_mut(), &mut family);
            }
            let font = |style: i32, size: f64| {
                let mut f: *mut GpFont = null_mut();
                GdipCreateFont(family, (size * scale) as f32, style, 2, &mut f); // unit: pixels
                f
            };
            let mut generic: *mut GpStringFormat = null_mut();
            GdipStringFormatGetGenericTypographic(&mut generic);
            let format = |flags: i32, align: i32, line_align: i32, trim: bool| {
                let mut f: *mut GpStringFormat = null_mut();
                GdipCloneStringFormat(generic, &mut f);
                GdipSetStringFormatFlags(f, flags);
                GdipSetStringFormatAlign(f, align);
                GdipSetStringFormatLineAlign(f, line_align);
                if trim {
                    GdipSetStringFormatTrimming(f, 3); // ellipsis
                }
                f
            };
            Style {
                scale,
                reg: font(0, 13.0),
                bold: font(1, 13.0),
                small: font(0, 11.5),
                big: font(1, 15.0),
                line: format(0x1000 | 0x0800, 0, 1, false), // no wrap, measure trailing spaces
                left: format(0x1000, 0, 1, true),
                right: format(0x1000, 2, 1, true),
                wrap: format(0, 0, 0, true),
            }
        }
    }
    fn font(&self, f: Font) -> *mut GpFont {
        match f {
            Font::Reg => self.reg,
            Font::Bold => self.bold,
            Font::Small => self.small,
            Font::Big => self.big,
        }
    }
    fn format(&self, a: Align) -> *mut GpStringFormat {
        match a {
            Align::Line => self.line,
            Align::Left => self.left,
            Align::Right => self.right,
            Align::Wrap => self.wrap,
        }
    }
    /// A length in 96-dpi pixels on this screen.
    pub fn px(&self, v: i32) -> i32 {
        (f64::from(v) * self.scale).round_ties_even() as i32
    }
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub struct Canvas {
    g: *mut GpGraphics,
    image: *mut GpBitmap,
}

impl Canvas {
    /// Draw into the pixels of a top-down 32bpp DIB of `w` x `h`.
    ///
    /// # Safety
    /// `bits` must stay valid for `w * h * 4` bytes as long as the canvas lives.
    pub unsafe fn over(bits: *mut u8, w: i32, h: i32) -> Canvas {
        let mut image: *mut GpBitmap = null_mut();
        GdipCreateBitmapFromScan0(w, h, w * 4, 0x000E_200B, bits, &mut image); // 32bppPARGB
        let mut g: *mut GpGraphics = null_mut();
        GdipGetImageGraphicsContext(image as *mut GpImage, &mut g);
        GdipSetSmoothingMode(g, 5); // anti-alias, 8x8 sub-pixel sampling
        GdipSetCompositingQuality(g, 2);
        GdipSetTextRenderingHint(g, 3); // anti-aliased, grid-fitted (crisp) text
        GdipSetPixelOffsetMode(g, 2);
        GdipGraphicsClear(g, 0);
        Canvas { g, image }
    }

    fn brush<R>(&self, color: u32, f: impl FnOnce(*mut GpBrush) -> R) {
        unsafe {
            let mut b: *mut GpSolidFill = null_mut();
            GdipCreateSolidFill(color, &mut b);
            f(b as *mut GpBrush);
            GdipDeleteBrush(b as *mut GpBrush);
        }
    }
    fn pen<R>(&self, color: u32, width: f64, f: impl FnOnce(*mut GpPen) -> R) {
        unsafe {
            let mut p: *mut GpPen = null_mut();
            GdipCreatePen1(color, width as f32, 2, &mut p);
            GdipSetPenLineCap197819(p, 2, 2, 0); // round caps
            GdipSetPenLineJoin(p, 2);
            f(p);
            GdipDeletePen(p);
        }
    }
    pub fn line(&self, color: u32, width: f64, x1: f64, y1: f64, x2: f64, y2: f64) {
        self.pen(color, width, |p| unsafe { GdipDrawLine(self.g, p, x1 as f32, y1 as f32, x2 as f32, y2 as f32) });
    }
    pub fn polyline(&self, color: u32, width: f64, points: &[(f64, f64)]) {
        let pts: Vec<PointF> = points.iter().map(|p| PointF { X: p.0 as f32, Y: p.1 as f32 }).collect();
        self.pen(color, width, |p| unsafe { GdipDrawLines(self.g, p, pts.as_ptr(), pts.len() as i32) });
    }
    pub fn curve(&self, color: u32, width: f64, points: &[(f64, f64)]) {
        let pts: Vec<PointF> = points.iter().map(|p| PointF { X: p.0 as f32, Y: p.1 as f32 }).collect();
        self.pen(color, width, |p| unsafe { GdipDrawCurve(self.g, p, pts.as_ptr(), pts.len() as i32) });
    }
    pub fn rect(&self, color: u32, width: f64, x: f64, y: f64, w: f64, h: f64) {
        self.pen(color, width, |p| unsafe { GdipDrawRectangle(self.g, p, x as f32, y as f32, w as f32, h as f32) });
    }
    pub fn fill_rect(&self, color: u32, x: f64, y: f64, w: f64, h: f64) {
        self.brush(color, |b| unsafe { GdipFillRectangle(self.g, b, x as f32, y as f32, w as f32, h as f32) });
    }
    pub fn ellipse(&self, color: u32, width: f64, x: f64, y: f64, d: f64) {
        self.pen(color, width, |p| unsafe { GdipDrawEllipse(self.g, p, x as f32, y as f32, d as f32, d as f32) });
    }
    pub fn dot(&self, color: u32, x: f64, y: f64, d: f64) {
        self.brush(color, |b| unsafe { GdipFillEllipse(self.g, b, x as f32, y as f32, d as f32, d as f32) });
    }
    /// A filled and outlined shape made of arcs and lines.
    pub fn shape(&self, parts: &[Part], fill: u32, rim: u32, rim_width: f64) {
        unsafe {
            let mut path: *mut GpPath = null_mut();
            GdipCreatePath(0, &mut path);
            for part in parts {
                match *part {
                    Part::Line(a, b, c, d) => GdipAddPathLine(path, a as f32, b as f32, c as f32, d as f32),
                    Part::Arc(x, y, size, start, sweep) => GdipAddPathArc(path, x as f32, y as f32, size as f32, size as f32, start as f32, sweep as f32),
                };
            }
            self.brush(fill, |b| GdipFillPath(self.g, b, path));
            self.pen(rim, rim_width, |p| GdipDrawPath(self.g, p, path));
            GdipDeletePath(path);
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, style: &Style, s: &str, font: Font, align: Align, color: u32, x: f64, y: f64, w: f64, h: f64) {
        let t = utf16(s);
        let rc = RectF { X: x as f32, Y: y as f32, Width: w as f32, Height: h as f32 };
        self.brush(color, |b| unsafe { GdipDrawString(self.g, t.as_ptr(), t.len() as i32, style.font(font), &rc, style.format(align), b) });
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.g);
            GdipDisposeImage(self.image as *mut GpImage);
        }
    }
}

pub enum Part {
    Line(f64, f64, f64, f64),
    /// x, y, diameter, start angle, sweep
    Arc(f64, f64, f64, f64, f64),
}

/// Width of one line of text, measured on a screen graphics.
pub struct Measure(*mut GpGraphics);

impl Measure {
    pub fn new(screen: windows_sys::Win32::Graphics::Gdi::HDC) -> Measure {
        let mut g: *mut GpGraphics = null_mut();
        unsafe { GdipCreateFromHDC(screen, &mut g) };
        Measure(g)
    }
    pub fn width(&self, style: &Style, s: &str, bold: bool) -> i32 {
        let t = utf16(s);
        let inside = RectF { X: 0.0, Y: 0.0, Width: 4000.0, Height: 100.0 };
        let mut out = RectF { X: 0.0, Y: 0.0, Width: 0.0, Height: 0.0 };
        let font = style.font(if bold { Font::Bold } else { Font::Reg });
        unsafe { GdipMeasureString(self.0, t.as_ptr(), t.len() as i32, font, &inside, style.line, &mut out, null_mut(), null_mut()) };
        out.Width.ceil() as i32
    }
}
