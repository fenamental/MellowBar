//! Application icons built from the MellowBar logo.
//!
//! The executable embeds `assets/app.ico` (a multi-resolution icon: 16 to
//! 256 px, a graphite tile with the glossy "m", orbit and stars). Windows
//! picks the exact bitmap it needs from that resource, so the tray, title bar,
//! taskbar and Alt+Tab all stay sharp at any DPI. If the resource is missing
//! (e.g. a test binary without it), the same tile is rendered procedurally
//! from `assets/logo.png` at the requested size.

use std::ptr::null_mut;

use windows::core::PCWSTR;
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GetSystemMetrics, LoadImageW, HICON, IMAGE_ICON, LR_DEFAULTCOLOR,
    SM_CXICON, SM_CXSMICON,
};

/// High resolution source logo, with transparent background.
const LOGO: &[u8] = include_bytes!("../assets/logo.png");

/// Tight bounds of the artwork inside `LOGO` (mark, orbit and stars).
const CROP_X: f32 = 55.0;
const CROP_Y: f32 = 82.0;
const CROP_W: f32 = 1189.0;
const CROP_H: f32 = 969.0;

/// Premultiplied BGRA sample, used while compositing.
#[derive(Clone, Copy, Default)]
struct Sample {
    b: f32,
    g: f32,
    r: f32,
    a: f32,
}

impl Sample {
    /// Source-over with `self` on top of `under`.
    fn over(self, under: Self) -> Self {
        Self {
            b: self.b + under.b * (1.0 - self.a),
            g: self.g + under.g * (1.0 - self.a),
            r: self.r + under.r * (1.0 - self.a),
            a: self.a + under.a * (1.0 - self.a),
        }
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Signed distance to a rounded rectangle (negative inside).
fn sd_rrect(x: f32, y: f32, x0: f32, y0: f32, w: f32, h: f32, r: f32) -> f32 {
    let cx = x0 + w * 0.5;
    let cy = y0 + h * 0.5;
    let r = r.min(w * 0.5).min(h * 0.5);
    let qx = (x - cx).abs() - (w * 0.5 - r);
    let qy = (y - cy).abs() - (h * 0.5 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Graphite tile behind the mark: lighter at the top so it reads as glass.
fn graphite(uy: f32) -> (f32, f32, f32) {
    let t = uy.clamp(0.0, 1.0);
    let t = t * t * (3.0 - 2.0 * t);
    const TOP: (f32, f32, f32) = (0.185, 0.185, 0.220);
    const BOTTOM: (f32, f32, f32) = (0.055, 0.055, 0.075);
    (
        TOP.0 + (BOTTOM.0 - TOP.0) * t,
        TOP.1 + (BOTTOM.1 - TOP.1) * t,
        TOP.2 + (BOTTOM.2 - TOP.2) * t,
    )
}

/// Decode a PNG into straight-ish premultiplied BGRA via WIC.
fn decode_png(bytes: &[u8]) -> Option<(Vec<u8>, usize, usize)> {
    unsafe {
        // `create` can run before/inside tests, where COM is not initialised
        // yet; a second call from the app simply returns S_FALSE.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = SHCreateMemStream(Some(bytes))?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, null_mut(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let mut w = 0u32;
        let mut h = 0u32;
        conv.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut buf).ok()?;
        Some((buf, w as usize, h as usize))
    }
}

/// Bilinear sample of a premultiplied BGRA image at fractional coordinates.
fn sample(src: &[u8], w: usize, h: usize, x: f32, y: f32) -> Sample {
    let x = x.clamp(0.0, (w - 1) as f32);
    let y = y.clamp(0.0, (h - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let fetch = |px: usize, py: usize| {
        let o = (py * w + px) * 4;
        Sample {
            b: src[o] as f32 / 255.0,
            g: src[o + 1] as f32 / 255.0,
            r: src[o + 2] as f32 / 255.0,
            a: src[o + 3] as f32 / 255.0,
        }
    };
    let mix = |a: Sample, b: Sample, t: f32| Sample {
        b: a.b + (b.b - a.b) * t,
        g: a.g + (b.g - a.g) * t,
        r: a.r + (b.r - a.r) * t,
        a: a.a + (b.a - a.a) * t,
    };
    let top = mix(fetch(x0, y0), fetch(x1, y0), fx);
    let bot = mix(fetch(x0, y1), fetch(x1, y1), fx);
    mix(top, bot, fy)
}

/// Render the branded tile at `size` pixels into straight RGBA, top-down.
/// Used as a fallback when the embedded icon resource cannot be loaded.
fn render_rgba(size: usize) -> Vec<u8> {
    let Some((src, sw, sh)) = decode_png(LOGO) else {
        return vec![0u8; size * size * 4];
    };
    let ss = 4usize;
    let big = size * ss;
    let mut acc = vec![[0.0f32; 4]; size * size];

    // The full logo keeps its 1.23:1 proportions and sits centred on the tile.
    let draw_w = size as f32 * 0.74;
    let draw_h = draw_w * CROP_H / CROP_W;
    let dx = (size as f32 - draw_w) * 0.5;
    let dy = (size as f32 - draw_h) * 0.5;

    for sy in 0..big {
        let py = (sy as f32 + 0.5) / ss as f32;
        for sx in 0..big {
            let px = (sx as f32 + 0.5) / ss as f32;
            let d = sd_rrect(
                px,
                py,
                0.55,
                0.55,
                size as f32 - 1.1,
                size as f32 - 1.1,
                size as f32 * 0.235,
            );
            if d > 1.0 {
                continue;
            }
            let cov = 1.0 - smoothstep(0.0, 0.9, d);
            let (tr, tg, tb) = graphite(py / size as f32);
            let tile = Sample {
                r: tr * cov,
                g: tg * cov,
                b: tb * cov,
                a: cov,
            };

            // A hairline rim keeps the tile visible on a black taskbar.
            let rim = 1.0 - smoothstep(0.0, 0.55, d.abs());
            let tile = if d < 0.0 {
                Sample {
                    r: tile.r + 0.10 * rim * cov,
                    g: tile.g + 0.10 * rim * cov,
                    b: tile.b + 0.12 * rim * cov,
                    a: tile.a,
                }
            } else {
                tile
            };

            let u = (px - dx) / draw_w;
            let v = (py - dy) / draw_h;
            let logo = if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                let cx = CROP_X + u * (CROP_W - 1.0);
                let cy = CROP_Y + v * (CROP_H - 1.0);
                if cx < sw as f32 && cy < sh as f32 {
                    sample(&src, sw, sh, cx, cy)
                } else {
                    Sample::default()
                }
            } else {
                Sample::default()
            };
            let c = logo.over(tile);
            let cell = &mut acc[(sy / ss) * size + (sx / ss)];
            cell[0] += c.r;
            cell[1] += c.g;
            cell[2] += c.b;
            cell[3] += c.a;
        }
    }

    // Average the supersamples, then un-premultiply for the icon encoder.
    let n = (ss * ss) as f32;
    let mut out = vec![0u8; size * size * 4];
    for i in 0..size * size {
        let s = acc[i];
        let a = (s[3] / n).clamp(0.0, 1.0);
        let (r, g, b) = if a > 0.0001 {
            (s[0] / n / a, s[1] / n / a, s[2] / n / a)
        } else {
            (0.0, 0.0, 0.0)
        };
        let o = i * 4;
        out[o] = (r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        out[o + 1] = (g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        out[o + 2] = (b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        out[o + 3] = (a * 255.0 + 0.5) as u8;
    }
    out
}

/// Pack RGBA pixels into the RT_ICON image layout that
/// `CreateIconFromResourceEx` expects: a double-height BITMAPINFOHEADER with
/// the XOR colours and the AND transparency mask, both bottom-up.
fn encode_icon_image(size: usize, rgba: &[u8]) -> Vec<u8> {
    let w = size;
    let h = size;
    let xor_stride = w * 4;
    let mask_stride = (w + 31) / 32 * 4;
    let image_size = xor_stride * h + mask_stride * h;
    let mut v = Vec::with_capacity(40 + image_size);

    v.extend_from_slice(&40u32.to_le_bytes()); // biSize
    v.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
    v.extend_from_slice(&((h * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    v.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    v.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    v.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    v.extend_from_slice(&(image_size as u32).to_le_bytes()); // biSizeImage
    v.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    v.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    v.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    v.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Colour bitmap, bottom-up BGRA.
    for y in (0..h).rev() {
        for x in 0..w {
            let o = (y * w + x) * 4;
            v.push(rgba[o + 2]);
            v.push(rgba[o + 1]);
            v.push(rgba[o]);
            v.push(rgba[o + 3]);
        }
    }

    // AND mask: 1 = transparent. 32-bpp icons rely on the alpha channel, but a
    // correct mask keeps legacy paths (and the explorer) happy.
    for y in (0..h).rev() {
        let mut row = vec![0u8; mask_stride];
        for x in 0..w {
            if rgba[(y * w + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        v.extend_from_slice(&row);
    }
    v
}

/// Load the embedded icon resource (`assets/app.ico`, id 1) at `size` pixels.
fn load_resource(size: i32) -> Option<HICON> {
    unsafe {
        let h = LoadImageW(None, PCWSTR(1 as *const u16), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)
            .ok()?;
        if h.0.is_null() {
            None
        } else {
            Some(HICON(h.0))
        }
    }
}

fn create_at(size: i32) -> Option<HICON> {
    if let Some(icon) = load_resource(size) {
        return Some(icon);
    }
    let size = size.clamp(16, 256) as usize;
    let rgba = render_rgba(size);
    let image = encode_icon_image(size, &rgba);
    unsafe {
        CreateIconFromResourceEx(
            &image,
            BOOL(1),
            0x0003_0000,
            size as i32,
            size as i32,
            LR_DEFAULTCOLOR,
        )
        .ok()
    }
}

/// Small icon: notification area and title bar, at the system's small icon size.
pub fn create() -> Option<HICON> {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64);
    create_at(size)
}

/// Large icon: window class, taskbar button and Alt+Tab, at the system's large
/// icon size (32 px at 100 %, larger on high-DPI displays).
pub fn create_large() -> Option<HICON> {
    let size = unsafe { GetSystemMetrics(SM_CXICON) }.clamp(32, 128);
    create_at(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_is_opaque_and_corners_are_clear() {
        let px = render_rgba(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[3], 0, "top-left corner must stay transparent");
        assert_eq!(px[(31 * 32 + 31) * 4 + 3], 0, "bottom-right corner");
        let centre = (16 * 32 + 16) * 4;
        assert!(px[centre + 3] > 240, "tile centre must be opaque");
        // The mark is silver on graphite: both very light and dark pixels
        // have to exist, otherwise the icon would vanish on one taskbar.
        let brightest = px.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).max();
        assert!(brightest.unwrap_or(0) > 190, "icon needs the bright mark");
        let darkest = px
            .chunks_exact(4)
            .filter(|p| p[3] > 240)
            .map(|p| p[0].max(p[1]).max(p[2]))
            .min();
        assert!(darkest.unwrap_or(255) < 90, "icon needs the dark tile");
    }

    #[test]
    fn encoded_image_is_a_double_height_dib() {
        let px = render_rgba(16);
        let image = encode_icon_image(16, &px);
        assert_eq!(&image[0..4], &40u32.to_le_bytes());
        assert_eq!(&image[4..8], &16i32.to_le_bytes());
        assert_eq!(&image[8..12], &32i32.to_le_bytes());
        let mask_stride = 4;
        assert_eq!(image.len(), 40 + 16 * 16 * 4 + mask_stride * 16);
        // Corners of the colour bitmap are fully transparent.
        let xor_start = 40;
        assert_eq!(image[xor_start + 3], 0);
        let last = xor_start + 16 * 16 * 4 - 1;
        assert_eq!(image[last], 0);
    }
}
