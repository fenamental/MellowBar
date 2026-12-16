//! Procedural tray icon.
//!
//! The island itself is the brand mark, so the tray icon is a tiny black glass
//! capsule: a near-black body that is a shade lighter along the top, a silver
//! hairline around the silhouette, a soft highlight underneath the top edge and
//! a white sparkle on the right. The rim is what keeps the icon readable on the
//! dark notification area, where a plain black pill would blend into the bar.
//! Everything is drawn at four times the target size and box-filtered down,
//! which keeps the rounded ends and the sparkle crisp at 16 px.

use windows::Win32::Foundation::BOOL;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GetSystemMetrics, HICON, LR_DEFAULTCOLOR, SM_CXSMICON,
};

/// Icon geometry lives in a 32 × 32 design space, independent of the pixel size.
const CAP_X: f32 = 2.2;
const CAP_Y: f32 = 8.9;
const CAP_W: f32 = 27.6;
const CAP_H: f32 = 14.2;
const CAP_R: f32 = 7.1;
const STAR_X: f32 = 22.6;
const STAR_Y: f32 = 16.0;
const STAR_R: f32 = 3.3;

/// Premultiplied RGBA sample, used while drawing.
#[derive(Clone, Copy, Default)]
struct Sample {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

impl Sample {
    const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self {
            r: r * a,
            g: g * a,
            b: b * a,
            a,
        }
    }

    /// Source-over with `self` on top of `under`.
    fn over(self, under: Self) -> Self {
        Self {
            r: self.r + under.r * (1.0 - self.a),
            g: self.g + under.g * (1.0 - self.a),
            b: self.b + under.b * (1.0 - self.a),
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

/// Near-black body: almost pure black at the bottom, a hair lighter on top so
/// the pill reads as a glass slab instead of a hole punched in the taskbar.
fn graphite(uy: f32) -> Sample {
    let y = uy.clamp(0.0, 1.0);
    let t = y * y * (3.0 - 2.0 * y);
    const TOP: (f32, f32, f32) = (0.100, 0.104, 0.118);
    const BOTTOM: (f32, f32, f32) = (0.012, 0.012, 0.018);
    Sample::rgba(
        TOP.0 + (BOTTOM.0 - TOP.0) * t,
        TOP.1 + (BOTTOM.1 - TOP.1) * t,
        TOP.2 + (BOTTOM.2 - TOP.2) * t,
        1.0,
    )
}

/// True if (x, y) lies inside the eight-point sparkle polygon.
fn inside_star(x: f32, y: f32) -> bool {
    let dx = x - STAR_X;
    let dy = y - STAR_Y;
    let r = STAR_R;
    let inner = r * 0.42;
    let pts = [
        (0.0, -r),
        (inner, -inner),
        (r, 0.0),
        (inner, inner),
        (0.0, r),
        (-inner, inner),
        (-r, 0.0),
        (-inner, -inner),
    ];
    let mut hit = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if (yi > dy) != (yj > dy) && dx < (xj - xi) * (dy - yi) / (yj - yi) + xi {
            hit = !hit;
        }
        j = i;
    }
    hit
}

/// Render the icon at `size` pixels into straight (non-premultiplied) RGBA,
/// top-down. Supersampling happens here so the encoder only has to pack bytes.
fn render_rgba(size: usize) -> Vec<u8> {
    let ss = 4usize;
    let big = size * ss;
    let mut acc = vec![Sample::default(); size * size];

    for sy in 0..big {
        for sx in 0..big {
            // Sample centre in design space.
            let x = (sx as f32 + 0.5) / ss as f32 * 32.0 / size as f32;
            let y = (sy as f32 + 0.5) / ss as f32 * 32.0 / size as f32;
            let d = sd_rrect(x, y, CAP_X, CAP_Y, CAP_W, CAP_H, CAP_R);
            if d > 0.0 {
                continue;
            }

            let uy = (y - CAP_Y) / CAP_H;
            let mut c = graphite(uy);

            // Silver hairline around the silhouette. The width is given in
            // pixels, not design units, so it stays roughly one pixel wide at
            // every icon size instead of turning into a fat border at 48 px.
            let rim = 16.0 / size as f32;
            let edge = 1.0 - smoothstep(0.0, rim, -d);
            if edge > 0.0 {
                let silver = Sample::rgba(0.90, 0.92, 0.97, 0.68 * edge);
                c = silver.over(c);
            }

            // Glass highlight: an inset bar that fades from the top edge down.
            let hx = CAP_X + 1.8;
            let hy = CAP_Y + 1.0;
            let hw = CAP_W - 3.6;
            let hh = CAP_H * 0.34;
            if sd_rrect(x, y, hx, hy, hw, hh, hh * 0.5) <= 0.0 {
                let fade = 1.0 - ((y - hy) / (CAP_H * 0.45)).clamp(0.0, 1.0);
                let glint = Sample::rgba(1.0, 1.0, 1.0, 0.08 * fade);
                c = glint.over(c);
            }

            // Sparkle on the right end, drawn last so it stays pure white.
            if inside_star(x, y) {
                c = Sample::rgba(1.0, 1.0, 1.0, 1.0).over(c);
            }

            // Sum the supersamples; the buffer is premultiplied, so a plain
            // average survives anti-aliased edges without dark fringes.
            let cell = &mut acc[(sy / ss) * size + (sx / ss)];
            cell.r += c.r;
            cell.g += c.g;
            cell.b += c.b;
            cell.a += c.a;
        }
    }

    // Average the premultiplied samples, then un-premultiply for the icon.
    let n = (ss * ss) as f32;
    let mut out = vec![0u8; size * size * 4];
    for i in 0..size * size {
        let s = acc[i];
        let a = (s.a / n).clamp(0.0, 1.0);
        let (r, g, b) = if a > 0.0001 {
            (s.r / n / a, s.g / n / a, s.b / n / a)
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

/// Build the island icon at the size the notification area asks for.
pub fn create() -> Option<HICON> {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 48) as usize;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capsule_is_opaque_and_corners_are_clear() {
        let px = render_rgba(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[3], 0, "top-left corner must stay transparent");
        assert_eq!(px[(31 * 32 + 31) * 4 + 3], 0, "bottom-right corner");
        let centre = (16 * 32 + 16) * 4;
        assert!(px[centre + 3] > 240, "capsule centre must be opaque");
        assert!(
            px[centre] < 48 && px[centre + 1] < 48 && px[centre + 2] < 56,
            "body must be black, got {:?}",
            &px[centre..centre + 3]
        );
        // Something in the sprite has to be bright: the silver rim and the
        // sparkle are what make the black pill visible on a dark taskbar.
        let brightest = px.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).max();
        assert!(
            brightest.unwrap_or(0) > 200,
            "icon needs a bright rim or sparkle"
        );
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
