//! Blurred desktop backdrop for the translucent island.
//!
//! Windows does not blur the desktop behind a layered window
//! (`UpdateLayeredWindow` simply ignores the DWM blur), so the island takes a
//! small copy of the screen below itself, blurs it on the CPU and paints the
//! result under the panel. The panel colour then goes on top with the opacity
//! slider as its alpha: at 40 % the wallpaper is clearly visible but frosted, at
//! 100 % the island is solid again and the backdrop is not drawn at all.
//!
//! Everything here is pure CPU code over buffers, so it can be checked without
//! a window.

/// Blur a top-down BGRA capture of `w × h` (`stride` bytes per row).
///
/// `sigma` is the blur radius in capture pixels. The result is an opaque BGRA
/// image of the same size, meant to be stretched back over the island by
/// Direct2D: the blur is computed on a small copy, which keeps it cheap on
/// high-DPI screens and hides the upscaling anyway.
pub fn blur(src: &[u8], stride: usize, w: usize, h: usize, sigma: f32) -> Vec<u8> {
    let n = w * h;
    let mut out = vec![0u8; n * 4];
    if n == 0 || stride < w * 4 || src.len() < stride * h {
        return out;
    }
    let mut planes = [vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]];
    for y in 0..h {
        for x in 0..w {
            let i = y * stride + x * 4;
            let o = y * w + x;
            planes[0][o] = src[i] as f32;
            planes[1][o] = src[i + 1] as f32;
            planes[2][o] = src[i + 2] as f32;
        }
    }
    let r = ((sigma * 0.9).round() as usize).clamp(0, 96);
    let inv = 1.0 / (2 * r + 1) as f32;
    let mut planes = [vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]];
    for y in 0..h {
        for x in 0..w {
            let i = y * stride + x * 4;
            let o = y * w + x;
            planes[0][o] = src[i] as f32;
            planes[1][o] = src[i + 1] as f32;
            planes[2][o] = src[i + 2] as f32;
        }
    }
    if r > 0 {
        // Reuse one scratch plane for all three channels and all passes: the
        // old version allocated six temporary buffers per call, which showed
        // up at 60 fps.
        let mut tmp = vec![0.0f32; n];
        for plane in &mut planes {
            for _ in 0..3 {
                box_blur_h(plane, &mut tmp, w, h, r, inv);
                box_blur_v(&tmp, plane, w, h, r, inv);
            }
        }
    }
    for y in 0..h {
        for x in 0..w {
            let o = y * w + x;
            out[o * 4] = planes[0][o].clamp(0.0, 255.0).round() as u8;
            out[o * 4 + 1] = planes[1][o].clamp(0.0, 255.0).round() as u8;
            out[o * 4 + 2] = planes[2][o].clamp(0.0, 255.0).round() as u8;
            out[o * 4 + 3] = 255;
        }
    }
    out
}

/// One horizontal box-blur pass using a sliding window (O(1) per pixel, edges
/// replicated). `inv` is `1 / (2r + 1)`.
fn box_blur_h(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, inv: f32) {
    for y in 0..h {
        let s = &src[y * w..(y + 1) * w];
        let d = &mut dst[y * w..(y + 1) * w];
        let mut sum = (r as f32 + 1.0) * s[0];
        for k in 1..=r {
            sum += s[k.min(w - 1)];
        }
        for x in 0..w {
            d[x] = sum * inv;
            let add = s[(x + r + 1).min(w - 1)];
            let sub = s[x.saturating_sub(r)];
            sum += add - sub;
        }
    }
}

/// Vertical box-blur pass, same sliding-window logic as the horizontal one.
fn box_blur_v(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, inv: f32) {
    for x in 0..w {
        let mut sum = (r as f32 + 1.0) * src[x];
        for k in 1..=r {
            sum += src[k.min(h - 1) * w + x];
        }
        for y in 0..h {
            dst[y * w + x] = sum * inv;
            let add = src[(y + r + 1).min(h - 1) * w + x];
            let sub = src[y.saturating_sub(r) * w + x];
            sum += add - sub;
        }
    }
}

/// Colourful stand-in for the desktop, used by the documentation snapshots so
/// the transparency has something to blur.
pub fn demo_desktop(w: usize, h: usize) -> Vec<u8> {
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
            let mut r = 0.04 + 0.06 * fx;
            let mut g = 0.04 + 0.05 * fy;
            let mut b = 0.08 + 0.06 * (1.0 - fx);
            let b1 = blob(fx, fy, 0.20, 0.32, 0.36, 0.58);
            let b2 = blob(fx, fy, 0.80, 0.24, 0.44, 0.62);
            let b3 = blob(fx, fy, 0.56, 0.90, 0.48, 0.46);
            r += 0.90 * b1 + 0.16 * b2 + 0.80 * b3;
            g += 0.20 * b1 + 0.60 * b2 + 0.52 * b3;
            b += 0.52 * b1 + 0.82 * b2 + 0.16 * b3;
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

    #[test]
    fn blur_keeps_flat_colours_and_makes_the_image_opaque() {
        let (w, h) = (40usize, 24usize);
        let src = flat(w, h, 40, 120, 200);
        let img = blur(&src, w * 4, w, h, 3.0);
        assert_eq!(img.len(), w * h * 4);
        for px in img.chunks_exact(4) {
            assert!((px[0] as i32 - 40).abs() <= 1, "b {}", px[0]);
            assert!((px[1] as i32 - 120).abs() <= 1, "g {}", px[1]);
            assert!((px[2] as i32 - 200).abs() <= 1, "r {}", px[2]);
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn blur_spreads_a_bright_spot() {
        let (w, h) = (48usize, 48usize);
        let mut src = flat(w, h, 0, 0, 0);
        src[(24 * w + 24) * 4] = 255;
        let img = blur(&src, w * 4, w, h, 2.0);
        // Neighbours pick up some of the spot, the far corner stays dark.
        assert!(img[(24 * w + 26) * 4] > 0);
        assert!(img[(24 * w + 22) * 4] > 0);
        assert_eq!(img[0], 0);
    }

    #[test]
    fn padding_in_the_stride_is_ignored() {
        let (w, h, stride) = (16usize, 8usize, 16usize * 4 + 32);
        let mut src = vec![7u8; stride * h];
        for y in 0..h {
            for x in 0..w * 4 {
                src[y * stride + x] = if x % 4 == 3 { 200 } else { (x % 256) as u8 };
            }
        }
        let img = blur(&src, stride, w, h, 0.0);
        for y in 0..h {
            for x in 0..w * 4 {
                let got = img[y * w * 4 + x];
                if x % 4 == 3 {
                    // The backdrop is painted opaque; the capture alpha is dropped.
                    assert_eq!(got, 255);
                } else {
                    assert_eq!(got, (x % 256) as u8);
                }
            }
        }
    }

    #[test]
    fn short_buffers_do_not_panic() {
        assert!(blur(&[], 64, 16, 16, 2.0).iter().all(|&v| v == 0));
        assert!(blur(&[1, 2, 3, 4], 64, 16, 16, 2.0).iter().all(|&v| v == 0));
    }

    #[test]
    fn demo_desktop_is_opaque_bgra() {
        let img = demo_desktop(32, 20);
        assert_eq!(img.len(), 32 * 20 * 4);
        assert!(img.chunks_exact(4).all(|px| px[3] == 255));
    }

    #[test]
    #[ignore = "timing probe, run manually"]
    fn perf_probe() {
        let (w, h) = (208usize, 89usize);
        let src = demo_desktop(w, h);
        let t = std::time::Instant::now();
        let n = 200;
        for _ in 0..n {
            let img = blur(&src, w * 4, w, h, 5.0);
            std::hint::black_box(img);
        }
        println!("backdrop blur {:?} / frame", t.elapsed() / n);
    }
}
