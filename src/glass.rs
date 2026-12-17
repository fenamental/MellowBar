//! Liquid-glass material for the island body.
//!
//! The panel is not painted with a flat colour: the desktop behind the island
//! is captured, blurred, bent near the rim (refraction), split into slightly
//! different offsets per colour channel (chromatic aberration) and finished
//! with a specular rim, sheen and a touch of noise. The result is a
//! premultiplied BGRA bitmap that the renderer draws under the interface.
//!
//! Everything in this module is pure CPU code over buffers, so it can be tuned
//! and tested without a window: `compose` takes a captured backdrop and returns
//! the glass pixels for the same rectangle.

use crate::render::Color;

/// One frame of the material, in device pixels.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Pixels per logical point (the renderer scale).
    pub px: f32,
    /// Width of the island body (the part left of the mixer, if any).
    pub body_w: f32,
    /// Extra width of the mixer card sliding out to the right.
    pub mixer_w: f32,
    /// How far the mixer card overlaps the body, so their join is seamless.
    pub overlap: f32,
    pub rad_top: f32,
    pub rad_bottom: f32,
    /// Refraction band along the rim, in pixels.
    pub depth: f32,
    /// Backdrop blur, in pixels.
    pub blur: f32,
    /// How far the rim samples the backdrop inward, as a fraction of `depth`.
    pub shift: f32,
    /// Chromatic aberration spread.
    pub ca: f32,
    pub tint: Color,
    /// Strength of the specular rim.
    pub spec: f32,
    /// Direction the light comes from.
    pub light: (f32, f32),
    /// Grain amplitude in 0..1.
    pub noise: f32,
}

impl Params {
    /// Sensible defaults for a given device scale.
    pub fn new(px: f32) -> Self {
        Self {
            px,
            body_w: 460.0 * px,
            mixer_w: 0.0,
            overlap: 0.0,
            rad_top: 230.0 * px,
            rad_bottom: 230.0 * px,
            depth: 32.0 * px,
            blur: 2.0 * px,
            shift: 0.75,
            ca: 0.055,
            tint: Color::rgba(0x141110, 0.26),
            spec: 0.72,
            light: (-0.55, -0.85),
            noise: 0.004,
        }
    }

    /// The same material computed at `f` times the resolution. Lengths shrink,
    /// strengths and angles stay put.
    pub fn scaled(&self, f: f32) -> Self {
        Self {
            px: self.px * f,
            body_w: self.body_w * f,
            mixer_w: self.mixer_w * f,
            overlap: self.overlap * f,
            rad_top: self.rad_top * f,
            rad_bottom: self.rad_bottom * f,
            depth: self.depth * f,
            blur: self.blur * f,
            shift: self.shift,
            ca: self.ca,
            tint: self.tint,
            spec: self.spec,
            light: self.light,
            noise: self.noise,
        }
    }
}

/// Signed distance to a rounded rectangle with independent corner radii.
/// Negative inside, positive outside, in pixels.
fn sd_rrect(
    x: f32,
    y: f32,
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    rtl: f32,
    rtr: f32,
    rbr: f32,
    rbl: f32,
) -> f32 {
    let r = if x < cx {
        if y < cy {
            rtl
        } else {
            rbl
        }
    } else if y < cy {
        rtr
    } else {
        rbr
    };
    let r = r.min(hw).min(hh).max(0.0);
    let qx = (x - cx).abs() - (hw - r);
    let qy = (y - cy).abs() - (hh - r);
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - r
}

/// Three box passes approximate a gaussian blur closely enough and stay O(n).
/// Edges replicate, so the border does not darken.
fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if r == 0 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let pw = w + 2 * r;
    let k = (2 * r + 1) as f64;
    let mut mid = vec![0.0f32; w * h];
    let mut cum = vec![0.0f64; pw.max(h + 2 * r) + 1];
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        for i in 0..pw {
            let xi = (i as isize - r as isize).clamp(0, w as isize - 1) as usize;
            cum[i + 1] = cum[i] + row[xi] as f64;
        }
        for x in 0..w {
            mid[y * w + x] = ((cum[x + 2 * r + 1] - cum[x]) / k) as f32;
        }
    }
    let ph = h + 2 * r;
    let mut out = vec![0.0f32; w * h];
    for x in 0..w {
        for i in 0..ph {
            let yi = (i as isize - r as isize).clamp(0, h as isize - 1) as usize;
            cum[i + 1] = cum[i] + mid[yi * w + x] as f64;
        }
        for y in 0..h {
            out[y * w + x] = ((cum[y + 2 * r + 1] - cum[y]) / k) as f32;
        }
    }
    out
}

fn blur_plane(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    if sigma < 0.6 {
        return src.to_vec();
    }
    let r = ((sigma * 0.9).round() as usize).clamp(1, 120);
    let mut a = src.to_vec();
    for _ in 0..3 {
        a = box_blur(&a, w, h, r);
    }
    a
}

fn bilinear(src: &[f32], w: usize, h: usize, x: f32, y: f32) -> f32 {
    let x = x.clamp(0.0, (w - 1) as f32);
    let y = y.clamp(0.0, (h - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let a = src[y0 * w + x0];
    let b = src[y0 * w + x1];
    let c = src[y1 * w + x0];
    let d = src[y1 * w + x1];
    (a * (1.0 - fx) + b * fx) * (1.0 - fy) + (c * (1.0 - fx) + d * fx) * fy
}

fn hash(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(0x27D4_EB2D) ^ y.wrapping_mul(0x1656_67B1);
    h ^= h >> 15;
    h = h.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    (h & 0xFFFF) as f32 / 65535.0 * 2.0 - 1.0
}

/// Compose the glass over a captured backdrop.
///
/// `src` is a top-down BGRA buffer with `stride` bytes per row; only the
/// `w × h` top-left area is read. The returned buffer is premultiplied BGRA of
/// the same size, ready to be uploaded as an alpha bitmap. `alpha` fades the
/// whole material (welcome animation, hide fade).
pub fn compose(src: &[u8], stride: usize, w: usize, h: usize, p: &Params, alpha: f32) -> Vec<u8> {
    let n = w * h;
    if n == 0 || stride < w * 4 {
        return vec![0u8; n * 4];
    }
    let mut r = vec![0.0f32; n];
    let mut g = vec![0.0f32; n];
    let mut b = vec![0.0f32; n];
    for y in 0..h {
        for x in 0..w {
            let i = y * stride + x * 4;
            let o = y * w + x;
            b[o] = src[i] as f32 / 255.0;
            g[o] = src[i + 1] as f32 / 255.0;
            r[o] = src[i + 2] as f32 / 255.0;
        }
    }
    let r = blur_plane(&r, w, h, p.blur);
    let g = blur_plane(&g, w, h, p.blur);
    let b = blur_plane(&b, w, h, p.blur);

    // Signed distance of the union (body + mixer card).
    let mut sd = vec![0.0f32; n];
    let hh = h as f32 / 2.0;
    for y in 0..h {
        let fy = y as f32 + 0.5;
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let body = sd_rrect(
                fx,
                fy,
                p.body_w / 2.0,
                hh,
                p.body_w / 2.0,
                hh,
                p.rad_top,
                p.rad_top,
                p.rad_bottom,
                p.rad_bottom,
            );
            let d = if p.mixer_w > 0.5 {
                let card_w = p.mixer_w + p.overlap;
                let mix = sd_rrect(
                    fx,
                    fy,
                    p.body_w - p.overlap + card_w / 2.0,
                    hh,
                    card_w / 2.0,
                    hh,
                    0.0,
                    p.rad_top,
                    p.rad_bottom,
                    0.0,
                );
                body.min(mix)
            } else {
                body
            };
            sd[y * w + x] = d;
        }
    }

    let depth = p.depth.max(1.0);
    let tint_a = p.tint.a.clamp(0.0, 1.0);
    let px = p.px.max(0.5);
    let mut out = vec![0u8; n * 4];
    for y in 0..h {
        let fy = y as f32 + 0.5;
        for x in 0..w {
            let o = y * w + x;
            let d = sd[o];
            let a_mask = (0.5 - d).clamp(0.0, 1.0) * alpha.clamp(0.0, 1.0);
            if a_mask <= 0.004 {
                continue;
            }
            // The distance field grows towards the centre, so its gradient is
            // the inward normal.
            let xl = sd[y * w + x.saturating_sub(1)];
            let xr = sd[y * w + (x + 1).min(w - 1)];
            let yt = sd[y.saturating_sub(1) * w + x];
            let yb = sd[(y + 1).min(h - 1) * w + x];
            let mut nx = xr - xl;
            let mut ny = yb - yt;
            let nl = (nx * nx + ny * ny).sqrt();
            if nl > 1e-6 {
                nx /= nl;
                ny /= nl;
            } else {
                nx = 0.0;
                ny = 0.0;
            }

            // Bend the backdrop near the rim; smoothstep keeps the centre flat.
            // `d` is negative inside, so `-d` is the distance to the edge.
            let t = (1.0 + d / depth).clamp(0.0, 1.0);
            let prof = t * t * (3.0 - 2.0 * t);
            let off = prof * depth * p.shift;
            // Only the rim band is resampled; the flat centre is a direct copy,
            // which keeps the expensive bilinear work to a small fraction.
            let (sr, sg, sb) = if off < 0.35 {
                (r[o], g[o], b[o])
            } else {
                // Chromatic aberration bends each channel a little differently.
                let sx = x as f32 + 0.5;
                let sy = fy;
                let kr = off * (1.0 + p.ca);
                let kb = off * (1.0 - p.ca);
                (
                    bilinear(&r, w, h, sx + nx * kr, sy + ny * kr),
                    bilinear(&g, w, h, sx + nx * off, sy + ny * off),
                    bilinear(&b, w, h, sx + nx * kb, sy + ny * kb),
                )
            };

            let mut rr = sr * (1.0 - tint_a) + p.tint.r * tint_a;
            let mut gg = sg * (1.0 - tint_a) + p.tint.g * tint_a;
            let mut bb = sb * (1.0 - tint_a) + p.tint.b * tint_a;

            // Specular rim lit from `light`, a hairline border and a soft sheen.
            let ndl = (-(nx * p.light.0 + ny * p.light.1)).clamp(0.0, 1.0);
            let rim = (1.0 - (d + 0.8 * px).abs() / (2.4 * px)).clamp(0.0, 1.0);
            let spec = rim * ndl * p.spec;
            let line = (1.0 - (d + 0.7 * px).abs() / (1.1 * px)).clamp(0.0, 1.0) * 0.10;
            let top = (1.0 - fy / (h as f32 * 0.55)).clamp(0.0, 1.0);
            let sheen = top * top * 0.10;
            let bottom = (1.0 - (d + 2.0 * px).abs() / (9.0 * px)).clamp(0.0, 1.0) * (-ny).max(0.0);
            let grain = hash(x as u32, y as u32) * p.noise;

            rr += spec + line + sheen + grain - bottom * 0.10;
            gg += spec + line + sheen + grain - bottom * 0.10;
            bb += spec + line + sheen + grain - bottom * 0.10;

            let a = a_mask;
            out[o * 4] = (bb.clamp(0.0, 1.0) * a * 255.0).round() as u8;
            out[o * 4 + 1] = (gg.clamp(0.0, 1.0) * a * 255.0).round() as u8;
            out[o * 4 + 2] = (rr.clamp(0.0, 1.0) * a * 255.0).round() as u8;
            out[o * 4 + 3] = (a * 255.0).round() as u8;
        }
    }
    out
}

/// Colourful stand-in for the desktop, used by the documentation snapshots so
/// the glass has something worth refracting: dark chrome with magenta, cyan and
/// amber pools plus a few thin diagonal streaks.
pub fn demo_backdrop(w: usize, h: usize) -> Vec<u8> {
    let mut buf = vec![0u8; w * h * 4];
    let blob = |fx: f32, fy: f32, cx: f32, cy: f32, rx: f32, ry: f32| {
        let dx = (fx - cx) / rx;
        let dy = (fy - cy) / ry;
        (1.0 - (dx * dx + dy * dy).sqrt()).max(0.0).powf(2.4)
    };
    for y in 0..h {
        let fy = y as f32 / h as f32;
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let mut r = 0.02 + 0.05 * fx;
            let mut g = 0.02 + 0.04 * fy;
            let mut b = 0.05 + 0.05 * (1.0 - fx);
            let b1 = blob(fx, fy, 0.20, 0.32, 0.34, 0.52);
            let b2 = blob(fx, fy, 0.78, 0.22, 0.42, 0.60);
            let b3 = blob(fx, fy, 0.56, 0.88, 0.46, 0.42);
            r += 0.95 * b1 + 0.10 * b2 + 0.85 * b3;
            g += 0.12 * b1 + 0.62 * b2 + 0.52 * b3;
            b += 0.52 * b1 + 0.85 * b2 + 0.08 * b3;
            // Thin diagonal streaks make the refraction legible at the rim.
            let s = ((fx * 7.0 + fy * 2.4) * std::f32::consts::PI).sin() * 0.5 + 0.5;
            let streak = s.powf(22.0) * 0.35;
            let s2 = ((fx * 3.0 - fy * 5.0) * std::f32::consts::PI).sin() * 0.5 + 0.5;
            let streak2 = s2.powf(30.0) * 0.22;
            r += streak * 0.9 + streak2 * 0.4;
            g += streak * 0.8 + streak2 * 0.7;
            b += streak * 0.7 + streak2;
            let i = (y * w + x) * 4;
            buf[i] = (b.clamp(0.0, 1.0) * 255.0) as u8;
            buf[i + 1] = (g.clamp(0.0, 1.0) * 255.0) as u8;
            buf[i + 2] = (r.clamp(0.0, 1.0) * 255.0) as u8;
            buf[i + 3] = 255;
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(w: usize, h: usize) -> Params {
        let mut p = Params::new(1.0);
        p.body_w = w as f32;
        p.mixer_w = 0.0;
        p.overlap = 0.0;
        p.rad_top = h as f32 / 2.0;
        p.rad_bottom = h as f32 / 2.0;
        p.depth = 12.0;
        p.blur = 6.0;
        p.tint = Color::rgba(0x141110, 0.0);
        p.spec = 0.0;
        p.noise = 0.0;
        p
    }

    fn flat(w: usize, h: usize, b: u8, g: u8, r: u8) -> Vec<u8> {
        let mut v = vec![0u8; w * h * 4];
        for px in v.chunks_exact_mut(4) {
            px[0] = b;
            px[1] = g;
            px[2] = r;
            px[3] = 255;
        }
        v
    }

    fn alpha_at(img: &[u8], w: usize, x: usize, y: usize) -> u8 {
        img[(y * w + x) * 4 + 3]
    }

    #[test]
    fn glass_is_transparent_outside_the_shape() {
        let (w, h) = (240usize, 80usize);
        let src = flat(w, h, 30, 30, 30);
        let img = compose(&src, w * 4, w, h, &params(w, h), 1.0);
        // Corners of the bounding box fall outside the pill.
        assert_eq!(alpha_at(&img, w, 0, 0), 0);
        assert_eq!(alpha_at(&img, w, w - 1, 0), 0);
        assert_eq!(alpha_at(&img, w, 0, h - 1), 0);
        // The middle of the pill is fully covered.
        assert_eq!(alpha_at(&img, w, w / 2, h / 2), 255);
        assert!(alpha_at(&img, w, 4, h / 2) > 200);
    }

    #[test]
    fn alpha_scales_the_whole_material() {
        let (w, h) = (240usize, 80usize);
        let src = flat(w, h, 30, 30, 30);
        let img = compose(&src, w * 4, w, h, &params(w, h), 0.5);
        let a = alpha_at(&img, w, w / 2, h / 2);
        assert!((126..=128).contains(&a), "alpha {a}");
    }

    #[test]
    fn zero_alpha_produces_an_empty_frame() {
        let (w, h) = (64usize, 32usize);
        let src = flat(w, h, 200, 100, 50);
        let img = compose(&src, w * 4, w, h, &params(w, h), 0.0);
        assert!(img.iter().all(|&v| v == 0));
    }

    #[test]
    fn the_centre_keeps_the_backdrop_colour() {
        let (w, h) = (240usize, 80usize);
        let src = flat(w, h, 40, 120, 200);
        let img = compose(&src, w * 4, w, h, &params(w, h), 1.0);
        let i = ((h / 2) * w + w / 2) * 4;
        assert!((img[i] as i32 - 40).abs() <= 3, "b {}", img[i]);
        assert!((img[i + 1] as i32 - 120).abs() <= 3, "g {}", img[i + 1]);
        assert!((img[i + 2] as i32 - 200).abs() <= 3, "r {}", img[i + 2]);
    }

    #[test]
    fn mixer_card_extends_the_shape_to_the_right() {
        let (w, h) = (240usize, 80usize);
        let src = flat(w, h, 30, 30, 30);
        let mut p = params(w, h);
        // Body is half the buffer, the card fills the rest.
        p.body_w = 140.0;
        p.overlap = 20.0;
        p.mixer_w = 100.0;
        p.rad_top = 30.0;
        p.rad_bottom = 30.0;
        let img = compose(&src, w * 4, w, h, &p, 1.0);
        // Far right is inside the card, just above the rounded corner is not.
        assert_eq!(alpha_at(&img, w, w - 10, h / 2), 255);
        assert_eq!(alpha_at(&img, w, w - 2, 1), 0);
        // The join between body and card stays solid.
        assert_eq!(alpha_at(&img, w, 140, h / 2), 255);
    }

    #[test]
    fn blur_spreads_a_bright_spot_and_keeps_flat_areas() {
        let (w, h) = (64usize, 64usize);
        let mut plane = vec![0.0f32; w * h];
        plane[32 * w + 32] = 1.0;
        let out = box_blur(&plane, w, h, 3);
        // The spot spreads to its immediate neighbours.
        assert!(out[32 * w + 33] > 0.0);
        assert!(out[32 * w + 31] > 0.0);
        // Far away nothing changes.
        assert_eq!(out[0], 0.0);
        // A constant plane stays constant, including the replicated border.
        let flat_plane = vec![0.25f32; w * h];
        let same = box_blur(&flat_plane, w, h, 5);
        assert!(same.iter().all(|v| (v - 0.25).abs() < 1e-5));
    }

    #[test]
    #[ignore = "timing probe, run manually"]
    fn perf_probe() {
        let (w, h) = (299usize, 310usize);
        let mut p = Params::new(0.65);
        p.body_w = w as f32;
        p.mixer_w = 0.0;
        p.overlap = 0.0;
        p.rad_top = 17.5;
        p.rad_bottom = 17.5;
        p.depth = 21.0;
        p.blur = 1.3;
        let src = demo_backdrop(w, h);
        for (label, blur) in [("full", p.blur), ("noblur", 0.0)] {
            let mut q = p;
            q.blur = blur;
            let t = std::time::Instant::now();
            let n = 40;
            for _ in 0..n {
                let img = compose(&src, w * 4, w, h, &q, 1.0);
                std::hint::black_box(img);
            }
            println!("glass {label} {:?} / frame", t.elapsed() / n);
        }
    }
}
