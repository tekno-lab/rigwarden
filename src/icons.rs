//! Program icons as PNG, for the tables.
use std::collections::HashMap;
use std::io::Write;
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex};

use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Shell::ExtractIconExW;
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

use crate::store::lock;
use crate::{monitor, procs, win};

pub fn png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
    for row in rgba.chunks_exact(w as usize * 4).take(h as usize) {
        let _ = z.write_all(&[0]); // filter type: none
        let _ = z.write_all(row);
    }
    let idat = z.finish().unwrap_or_default();
    let mut ihdr = [w.to_be_bytes(), h.to_be_bytes()].concat();
    ihdr.extend([8, 6, 0, 0, 0]); // 8 bits, RGBA
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(b"IHDR", ihdr.as_slice()), (b"IDAT", &idat), (b"IEND", &[])] {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(data);
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend(crc.sum().to_be_bytes());
    }
    out
}

/// Pixels of a picture written by `png` above (8-bit RGBA, unfiltered rows): all this program ever makes.
pub fn decode(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let word = |at: usize| data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let (w, h) = (word(16)?, word(20)?);
    if w == 0 || h == 0 || w > 8192 || h > 8192 || data.get(12..16)? != b"IHDR" || data.get(37..41)? != b"IDAT" {
        return None;
    }
    let packed = data.get(41..41 + word(33)? as usize)?;
    let row = w as usize * 4 + 1;
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(flate2::read::ZlibDecoder::new(packed), (row * h as usize) as u64), &mut raw).ok()?;
    if raw.len() != row * h as usize || raw.chunks_exact(row).any(|r| r[0] != 0) {
        return None;
    }
    Some((w, h, raw.chunks_exact(row).flat_map(|r| r[1..].iter().copied()).collect()))
}

unsafe fn pixels(dc: HDC, bitmap: HBITMAP, w: i32, h: i32) -> Vec<u8> {
    let mut info: BITMAPINFO = std::mem::zeroed();
    info.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    GetDIBits(dc, bitmap, 0, h as u32, buf.as_mut_ptr() as *mut _, &mut info, DIB_RGB_COLORS);
    buf
}

/// BGRA pixels of an icon -> RGBA, taking the transparency from the mask when there is no alpha channel.
fn to_rgba(px: &mut [u8], mask: Option<&[u8]>) {
    if px.iter().skip(3).step_by(4).all(|&a| a == 0) {
        for i in 0..px.len() / 4 {
            px[i * 4 + 3] = if mask.is_some_and(|m| m[i * 4] != 0) { 0 } else { 255 };
        }
    }
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
}

pub fn extract(path: &str, index: i32) -> Option<Vec<u8>> {
    let file = win::wide(path);
    let mut icon: HICON = null_mut();
    unsafe {
        let n = ExtractIconExW(file.as_ptr(), index, &mut icon, null_mut(), 1);
        if n == 0 || n == u32::MAX || icon.is_null() {
            return None;
        }
        let mut info: ICONINFO = std::mem::zeroed();
        let mut out = None;
        if GetIconInfo(icon, &mut info) != 0 && !info.hbmColor.is_null() {
            let mut bm: BITMAP = std::mem::zeroed();
            GetObjectW(info.hbmColor, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut _);
            let (w, h) = (bm.bmWidth, bm.bmHeight);
            if w > 0 && h > 0 && w <= 512 && h <= 512 {
                let dc = GetDC(null_mut());
                let mut px = pixels(dc, info.hbmColor, w, h);
                let mask = (!info.hbmMask.is_null()).then(|| pixels(dc, info.hbmMask, w, h));
                ReleaseDC(null_mut(), dc);
                to_rgba(&mut px, mask.as_deref());
                out = Some(png(w as u32, h as u32, &px));
            }
        }
        if !info.hbmColor.is_null() {
            DeleteObject(info.hbmColor);
        }
        if !info.hbmMask.is_null() {
            DeleteObject(info.hbmMask);
        }
        DestroyIcon(icon);
        out
    }
}

static ICONS: LazyLock<Mutex<HashMap<String, Option<Vec<u8>>>>> = LazyLock::new(Default::default);

/// The icon of a running app (by executable name), falling back to Windows' generic program icon.
pub fn for_app(name: &str) -> Option<Vec<u8>> {
    let mut cache = lock(&ICONS);
    if let Some(png) = cache.get(name) {
        return png.clone();
    }
    let pids: Vec<u32> = monitor::state().apps.get(name).map(|a| a.pids.iter().map(|p| p.0).collect()).unwrap_or_default();
    let mut found = pids.into_iter().find_map(|pid| procs::exe(pid).and_then(|path| extract(&path, 0)));
    if found.is_none() {
        let generic = cache.entry(String::new()).or_insert_with(|| {
            let shell = format!(r"{}\System32\shell32.dll", win::env_or("SystemRoot", r"C:\Windows"));
            extract(&shell, 2)
        });
        found = generic.clone();
    }
    // names come from the web page, so keep the cache bounded
    if cache.len() < 2000 {
        cache.insert(name.to_string(), found.clone());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_is_well_formed() {
        let p = png(2, 1, &[1, 2, 3, 255, 4, 5, 6, 0]);
        assert_eq!(&p[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&p[12..24], b"IHDR\0\0\0\x02\0\0\0\x01");
        assert!(p.ends_with(b"IEND\xae\x42\x60\x82"));
    }

    #[test]
    fn our_pictures_can_be_read_back() {
        let pixels = [1, 2, 3, 255, 4, 5, 6, 0];
        assert_eq!(decode(&png(2, 1, &pixels)), Some((2, 1, pixels.to_vec())));
        assert_eq!(decode(&png(2, 1, &pixels)[..40]), None);
        assert_eq!(decode(b"not a picture at all, just some text that is long enough"), None);
    }

    #[test]
    fn mask_supplies_missing_alpha() {
        let mut px = [10, 20, 30, 0, 40, 50, 60, 0];
        to_rgba(&mut px, Some(&[0, 0, 0, 0, 255, 255, 255, 0]));
        assert_eq!(px, [30, 20, 10, 255, 60, 50, 40, 0]);
    }

    #[test]
    fn real_icon_is_extracted() {
        assert!(extract(&format!(r"{}\explorer.exe", win::env_or("SystemRoot", r"C:\Windows")), 0).is_some());
    }
}
