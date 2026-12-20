// Low level rendering: Direct2D into a 32-bit premultiplied DIB, shown with
// UpdateLayeredWindow (per-pixel alpha, no window chrome, no focus stealing).

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::mem::{size_of, ManuallyDrop};
use std::ptr::null;

use windows::core::{HSTRING, GUID, Interface};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, HICON, UpdateLayeredWindow, ULW_ALPHA,
};

pub const FONT_DISPLAY: &str = "Segoe UI Variable Display";
pub const FONT_TEXT: &str = "Segoe UI Variable Text";

#[derive(Clone, Copy, Debug)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgb(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as f32 / 255.0,
            g: ((hex >> 8) & 0xFF) as f32 / 255.0,
            b: (hex & 0xFF) as f32 / 255.0,
            a: 1.0,
        }
    }
    pub const fn rgba(hex: u32, a: f32) -> Self {
        let mut c = Self::rgb(hex);
        c.a = a;
        c
    }
    pub const WHITE: Color = Color::rgb(0xFFFFFF);
    pub const BLACK: Color = Color::rgb(0x000000);
    pub fn with_a(self, a: f32) -> Self {
        Self { a, ..self }
    }
    pub fn mul_a(self, k: f32) -> Self {
        Self { a: (self.a * k).clamp(0.0, 1.0), ..self }
    }

    /// Hue in degrees (0..360), saturation and value in 0..1.
    /// Pack the opaque RGB channels into `0xRRGGBB`.
    pub fn to_hex(self) -> u32 {
        let r = (self.r.clamp(0.0, 1.0) * 255.0).round() as u32;
        let g = (self.g.clamp(0.0, 1.0) * 255.0).round() as u32;
        let b = (self.b.clamp(0.0, 1.0) * 255.0).round() as u32;
        (r << 16) | (g << 8) | b
    }

    pub fn to_hsv(self) -> (f32, f32, f32) {
        let max = self.r.max(self.g).max(self.b);
        let min = self.r.min(self.g).min(self.b);
        let d = max - min;
        let h = if d <= 1e-6 {
            0.0
        } else if max == self.r {
            60.0 * (((self.g - self.b) / d) % 6.0)
        } else if max == self.g {
            60.0 * ((self.b - self.r) / d + 2.0)
        } else {
            60.0 * ((self.r - self.g) / d + 4.0)
        };
        let h = if h < 0.0 { h + 360.0 } else { h };
        let s = if max <= 1e-6 { 0.0 } else { d / max };
        (h, s, max)
    }

    pub fn from_hsv(h: f32, s: f32, v: f32) -> Self {
        let h = h.rem_euclid(360.0) / 60.0;
        let s = s.clamp(0.0, 1.0);
        let v = v.clamp(0.0, 1.0);
        let c = v * s;
        let x = c * (1.0 - (h % 2.0 - 1.0).abs());
        let m = v - c;
        let (r, g, b) = match h as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        Self { r: r + m, g: g + m, b: b + m, a: 1.0 }
    }
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.r, g: self.g, b: self.b, a: self.a }
    }
}

/// UTF-16 offset of a char index (DWrite works in UTF-16 code units).
fn char_to_utf16(s: &str, char_idx: usize) -> usize {
    s.chars()
        .take(char_idx)
        .map(|c| c.len_utf16())
        .sum()
}

/// Convert a UTF-16 offset from DWrite back into a char index.
fn utf16_to_char(s: &str, mut u: usize) -> usize {
    let mut chars = 0usize;
    for c in s.chars() {
        let n = c.len_utf16();
        if u < n {
            return chars;
        }
        u -= n;
        chars += 1;
    }
    chars
}

/// Pick a vivid colour representative of a cover image. Pixels are sampled in
/// premultiplied BGRA; mostly-grey and near-black pixels are ignored so the
/// result reflects the artwork's dominant saturated hue.
fn dominant_accent(px: &[u8]) -> Option<Color> {
    const BINS: usize = 24;
    let mut weight = [0f32; BINS];
    let mut sr = [0f32; BINS];
    let mut sg = [0f32; BINS];
    let mut sb = [0f32; BINS];
    let mut total = 0f32;

    for p in px.chunks_exact(4) {
        let a = p[3] as f32 / 255.0;
        if a < 0.35 {
            continue;
        }
        let inv = 1.0 / a.max(0.01);
        let b = (p[0] as f32 / 255.0 * inv).min(1.0);
        let g = (p[1] as f32 / 255.0 * inv).min(1.0);
        let r = (p[2] as f32 / 255.0 * inv).min(1.0);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let v = max;
        let s = if max > 1e-6 { (max - min) / max } else { 0.0 };
        if s < 0.18 || v < 0.10 {
            continue;
        }
        let (h, _, _) = Color { r, g, b, a: 1.0 }.to_hsv();
        let bin = ((h / 360.0 * BINS as f32) as usize).min(BINS - 1);
        let w = s * s * (0.35 + 0.65 * v);
        weight[bin] += w;
        sr[bin] += r * w;
        sg[bin] += g * w;
        sb[bin] += b * w;
        total += w;
    }

    if total < 0.05 {
        return None;
    }

    let mut best = 0usize;
    for i in 1..BINS {
        if weight[i] > weight[best] {
            best = i;
        }
    }

    // Blend the winning hue with its two neighbours to avoid flicker between
    // adjacent bins when the cover is noisy.
    let mut r = 0.0;
    let mut g = 0.0;
    let mut b = 0.0;
    let mut w = 0.0;
    for d in -1i32..=1 {
        let i = (best as i32 + d + BINS as i32) as usize % BINS;
        r += sr[i];
        g += sg[i];
        b += sb[i];
        w += weight[i];
    }
    if w <= 0.0 {
        return None;
    }
    let (h, s, v) = Color { r: r / w, g: g / w, b: b / w, a: 1.0 }.to_hsv();
    Some(Color::from_hsv(h, s.max(0.5), v.max(0.82)))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Left = 0,
    Right = 1,
    Center = 2,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FmtKey {
    size: i32,
    weight: i32,
    align: i32,
    wrap: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct LayoutKey {
    text: String,
    size: i32,
    weight: i32,
    align: i32,
    wrap: bool,
    w: i32,
    h: i32,
}

pub struct Renderer {
    pub d2d: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    pub rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    hdc: HDC,
    hbm: HBITMAP,
    bits_ptr: *mut u8,
    _old: HGDIOBJ,
    pub w: u32,
    pub h: u32,
    pub scale: f32,
    stroke_round: ID2D1StrokeStyle,
    stroke_dash: ID2D1StrokeStyle,
    formats: HashMap<FmtKey, (IDWriteTextFormat, Option<IDWriteInlineObject>)>,
    layouts: HashMap<LayoutKey, IDWriteTextLayout>,
    cover: Option<(String, ID2D1Bitmap)>,
    cover_key: Option<String>,
    /// Signature of the bytes the current cover was built from, so artwork that
    /// arrives later for the same track is decoded instead of being ignored.
    cover_sig: Option<u64>,
    cover_accent: Option<Color>,
    /// Small per-process icons for the volume mixer, keyed by pid string.
    proc_icons: HashMap<String, ID2D1Bitmap>,
    /// Pids whose icon lookup was already attempted, so a process without an
    /// extractable icon is not re-queried every frame.
    proc_icons_tried: HashSet<String>,
    /// Decoded image files for the file shelf and clipboard screenshots.
    file_thumbs: HashMap<String, Option<ID2D1Bitmap>>,
    /// Discord avatars, keyed by their CDN URL.
    avatars: HashMap<String, Option<ID2D1Bitmap>>,
    wic: IWICImagingFactory,
    masks: Vec<(ID2D1Geometry, ID2D1Layer)>,
    /// Transform stack, used to draw the real island into the settings preview.
    transforms: Vec<Matrix3x2>,
    /// Lets the caller suspend the captured backdrop for an embedded render.
    backdrop_on: bool,
    font_display: String,
    /// Vertical gradients are cached per stop list; themes rarely change.
    grads: HashMap<u64, ID2D1LinearGradientBrush>,
    /// Size of the frame currently on screen, in device pixels.
    cur_w: u32,
    cur_h: u32,
    /// Blurred desktop copy drawn under the translucent panel, in device
    /// pixels. `None` when the island is fully opaque or the capture failed.
    backdrop: Option<ID2D1Bitmap>,
    /// Same bitmap as a brush, so the glass card can be filled with a rounded
    /// rectangle without pushing a full-window layer.
    backdrop_brush: Option<ID2D1BitmapBrush>,
    backdrop_dims: (u32, u32),
    /// Cached frame/background of a window, blitted 1:1 before the controls.
    bg_bitmap: Option<ID2D1Bitmap>,
    bg_dims: (u32, u32),
    /// Desktop copy used to build the backdrop. Grown on demand, never shrunk.
    cap: Option<DesktopCapture>,
}

/// Off-screen copy of the desktop, kept between frames so the backdrop refresh
/// does not allocate a DIB every time.
#[allow(dead_code)]
struct DesktopCapture {
    hdc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Renderer {
    pub fn new(logical_w: f32, logical_h: f32, scale: f32) -> windows::core::Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let w = (logical_w * scale).round() as u32;
            let h = (logical_h * scale).round() as u32;

            let screen = GetDC(None);
            let hdc = CreateCompatibleDC(screen);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }],
            };
            let mut bits: *mut c_void = null::<c_void>() as *mut c_void;
            let hbm = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(hdc, hbm);

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = d2d.CreateDCRenderTarget(&props)?;
            let rect = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            rt.BindDC(hdc, &rect)?;

            let white = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
            let brush = rt.CreateSolidColorBrush(&white, None)?;

            let ss = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 8.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let stroke_round = d2d.CreateStrokeStyle(&ss, None)?;
            let ds = D2D1_STROKE_STYLE_PROPERTIES {
                dashStyle: D2D1_DASH_STYLE_DASH,
                dashCap: D2D1_CAP_STYLE_ROUND,
                ..ss
            };
            let stroke_dash = d2d.CreateStrokeStyle(&ds, None)?;

            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;

            let font_display = pick_font(&dwrite);

            let r = Self {
                d2d,
                dwrite,
                rt,
                brush,
                hdc,
                hbm,
                bits_ptr: bits as *mut u8,
                _old: old,
                w,
                h,
                scale,
                stroke_round,
                stroke_dash,
                formats: HashMap::new(),
                layouts: HashMap::new(),
                cover: None,
                cover_key: None,
                cover_sig: None,
                cover_accent: None,
                proc_icons: HashMap::new(),
                proc_icons_tried: HashSet::new(),
                file_thumbs: HashMap::new(),
                avatars: HashMap::new(),
                wic,
                masks: Vec::new(),
                transforms: Vec::new(),
                backdrop_on: true,
                font_display,
                grads: HashMap::new(),
                cur_w: 0,
                cur_h: 0,
                backdrop: None,
                backdrop_brush: None,
                backdrop_dims: (0, 0),
                bg_bitmap: None,
                bg_dims: (0, 0),
                cap: None,
            };
            r.brush.SetColor(&Color::WHITE.d2d());
            Ok(r)
        }
    }

    pub fn hdc(&self) -> HDC {
        self.hdc
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Compose a translation + uniform scale on top of the current transform.
    /// Used for the settings-window intro and for embedding the real island in
    /// its preview. Coordinates stay in the caller's logical space.
    pub fn push_transform(&mut self, dx: f32, dy: f32, k: f32) {
        unsafe {
            let mut cur = Matrix3x2 {
                M11: self.scale,
                M12: 0.0,
                M21: 0.0,
                M22: self.scale,
                M31: 0.0,
                M32: 0.0,
            };
            let _ = self.rt.GetTransform(&mut cur);
            self.transforms.push(cur);
            let next = Matrix3x2 {
                M11: cur.M11 * k,
                M12: 0.0,
                M21: 0.0,
                M22: cur.M22 * k,
                M31: cur.M31 + dx * cur.M11,
                M32: cur.M32 + dy * cur.M22,
            };
            self.rt.SetTransform(&next);
        }
    }

    pub fn pop_transform(&mut self) {
        unsafe {
            let base = self.transforms.pop().unwrap_or(Matrix3x2 {
                M11: self.scale,
                M12: 0.0,
                M21: 0.0,
                M22: self.scale,
                M31: 0.0,
                M32: 0.0,
            });
            self.rt.SetTransform(&base);
        }
    }

    /// Temporarily stop drawing the captured desktop backdrop. The island
    /// preview uses this so it shows its own translucency instead of the
    /// settings window's frozen wallpaper.
    pub fn set_backdrop_enabled(&mut self, on: bool) {
        self.backdrop_on = on;
    }

    /// Copy the desktop rectangle `w × h` at (`x`, `y`) squeezed into a
    /// `dw × dh` buffer. The copy is blurred before it is used, so a smaller
    /// buffer keeps the cost low without a visible difference.
    pub fn capture_scaled(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        dw: u32,
        dh: u32,
    ) -> Option<(&[u8], usize)> {
        if w == 0 || h == 0 || dw == 0 || dh == 0 {
            return None;
        }
        unsafe {
            let grow = match &self.cap {
                Some(c) => dw as i32 > c.w || dh as i32 > c.h,
                None => true,
            };
            if grow {
                self.cap = None;
                let aw = ((dw as i32 + 127) / 128) * 128;
                let ah = ((dh as i32 + 127) / 128) * 128;
                let screen = GetDC(None);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: aw,
                        biHeight: -ah,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }],
                };
                let mut bits: *mut c_void = null::<c_void>() as *mut c_void;
                let bmp = match CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(b) => b,
                    Err(_) => {
                        ReleaseDC(None, screen);
                        log("backdrop: capture DIB failed");
                        return None;
                    }
                };
                let hdc = CreateCompatibleDC(screen);
                let old = SelectObject(hdc, bmp);
                ReleaseDC(None, screen);
                self.cap = Some(DesktopCapture {
                    hdc,
                    bmp,
                    old,
                    bits: bits as *mut u8,
                    w: aw,
                    h: ah,
                });
            }
            let cap = self.cap.as_ref()?;
            let screen = GetDC(None);
            let ok = if w == dw && h == dh {
                BitBlt(cap.hdc, 0, 0, dw as i32, dh as i32, screen, x, y, SRCCOPY).is_ok()
            } else {
                // COLORONCOLOR is a plain nearest-neighbour stretch: the buffer
                // is blurred right after, so halftone sampling would only cost
                // time without being visible.
                SetStretchBltMode(cap.hdc, COLORONCOLOR);
                let _ = SetBrushOrgEx(cap.hdc, 0, 0, None);
                StretchBlt(
                    cap.hdc,
                    0,
                    0,
                    dw as i32,
                    dh as i32,
                    screen,
                    x,
                    y,
                    w as i32,
                    h as i32,
                    SRCCOPY,
                )
                .as_bool()
            };
            ReleaseDC(None, screen);
            if !ok {
                return None;
            }
            let stride = cap.w as usize * 4;
            let len = cap.h as usize * stride;
            Some((std::slice::from_raw_parts(cap.bits, len), stride))
        }
    }

    /// Upload the blurred backdrop (opaque BGRA) used by `draw_backdrop`.
    pub fn set_backdrop(&mut self, rgba: &[u8], w: u32, h: u32) {
        if w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize {
            return;
        }
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let size = D2D_SIZE_U { width: w, height: h };
            match self
                .rt
                .CreateBitmap(size, Some(rgba.as_ptr() as *const c_void), w * 4, &props as *const _)
            {
                Ok(bmp) => {
                    let brush = self.rt.CreateBitmapBrush(&bmp, None, None).ok();
                    self.backdrop = Some(bmp);
                    self.backdrop_brush = brush;
                    self.backdrop_dims = (w, h);
                }
                Err(e) => log(&format!("backdrop: bitmap failed {:?}", e)),
            }
        }
    }

    /// Draw the blurred backdrop at a logical rect, at `opacity`. Returns false
    /// when no capture is ready, so the caller can fall back to a solid fill.
    pub fn draw_backdrop(&mut self, x: f32, y: f32, w: f32, h: f32, opacity: f32) -> bool {
        if !self.backdrop_on {
            return false;
        }
        if self.backdrop_dims.0 == 0 || w <= 0.0 || h <= 0.0 || opacity <= 0.0 {
            return false;
        }
        let Some(bmp) = self.backdrop.clone() else { return false };
        unsafe {
            let dst = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
            let _ = self.rt.DrawBitmap(
                &bmp,
                Some(&dst),
                opacity.clamp(0.0, 1.0),
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        true
    }

    /// Fill a rounded rectangle with the blurred desktop backdrop. The bitmap
    /// is mapped onto the logical rectangle `(mx, my, mw, mh)` and clipped to
    /// the rounded shape `(x, y, w, h)` by Direct2D itself, so no layer is
    /// needed. Returns false when no capture is ready.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_backdrop_rrect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rad: f32,
        mx: f32,
        my: f32,
        mw: f32,
        mh: f32,
        opacity: f32,
    ) -> bool {
        if !self.backdrop_on {
            return false;
        }
        if self.backdrop_dims.0 == 0 || w <= 0.0 || h <= 0.0 || opacity <= 0.0 {
            return false;
        }
        let Some(brush) = self.backdrop_brush.clone() else {
            return false;
        };
        unsafe {
            let (bw, bh) = (self.backdrop_dims.0 as f32, self.backdrop_dims.1 as f32);
            let m = Matrix3x2 {
                M11: mw / bw,
                M12: 0.0,
                M21: 0.0,
                M22: mh / bh,
                M31: mx,
                M32: my,
            };
            brush.SetTransform(&m);
            brush.SetOpacity(opacity.clamp(0.0, 1.0));
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                radiusX: rad.min(w / 2.0),
                radiusY: rad.min(h / 2.0),
            };
            let _ = self.rt.FillRoundedRectangle(&rr, &brush);
        }
        true
    }

    /// Drop the captured backdrop, e.g. when the island becomes opaque again.
    pub fn clear_backdrop(&mut self) {
        self.backdrop = None;
        self.backdrop_brush = None;
        self.backdrop_dims = (0, 0);
    }

    /// Device-pixel size of the render target.
    pub fn pixel_dims(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    /// Copy the rendered frame (premultiplied BGRA) out of the backing DIB.
    pub fn snapshot_pixels(&mut self, out: &mut Vec<u8>) {
        let len = self.w as usize * self.h as usize * 4;
        out.resize(len, 0);
        unsafe {
            std::ptr::copy_nonoverlapping(self.bits_ptr, out.as_mut_ptr(), len);
        }
    }

    /// Upload a cached window background as a bitmap, so subsequent frames can
    /// blit it 1:1 instead of re-rasterising gradients, shadows and the blur.
    pub fn set_bg_bitmap(&mut self, pixels: &[u8], w: u32, h: u32) {
        if w == 0 || h == 0 || pixels.len() < (w * h * 4) as usize {
            return;
        }
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let size = D2D_SIZE_U { width: w, height: h };
            match self.rt.CreateBitmap(
                size,
                Some(pixels.as_ptr() as *const c_void),
                w * 4,
                &props as *const _,
            ) {
                Ok(bmp) => {
                    self.bg_bitmap = Some(bmp);
                    self.bg_dims = (w, h);
                }
                Err(e) => log(&format!("bg bitmap failed {:?}", e)),
            }
        }
    }

    /// Blit the cached background over the whole frame. Returns false when no
    /// cache has been uploaded.
    pub fn draw_bg_bitmap(&mut self) -> bool {
        if self.bg_dims.0 != self.w || self.bg_dims.1 != self.h {
            return false;
        }
        let Some(bmp) = self.bg_bitmap.clone() else {
            return false;
        };
        let lw = self.w as f32 / self.scale;
        let lh = self.h as f32 / self.scale;
        unsafe {
            let dst = D2D_RECT_F { left: 0.0, top: 0.0, right: lw, bottom: lh };
            let _ = self.rt.DrawBitmap(
                &bmp,
                Some(&dst),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
            );
        }
        true
    }

    /// Present the top `logical_w × logical_h` pixels of the frame and resize
    /// the layered window to match. The DIB is allocated for the tallest and
    /// widest page we support, so the island can grow (settings, mixer) without
    /// reserving that space on screen the rest of the time.
    pub fn present_size(&mut self, hwnd: HWND, logical_w: f32, logical_h: f32) {
        unsafe {
            let screen = GetDC(None);
            let pt_src = POINT { x: 0, y: 0 };
            let cx = (logical_w * self.scale).round() as i32;
            let cx = cx.clamp(1, self.w as i32);
            let cy = (logical_h * self.scale).round() as i32;
            let cy = cy.clamp(1, self.h as i32);
            self.cur_w = cx as u32;
            self.cur_h = cy as u32;
            let size = SIZE { cx, cy };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                screen,
                None,
                Some(&size),
                self.hdc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen);
        }
    }

    /// Present the frame with an extra constant alpha on top of the scene.
    /// The DIB holds premultiplied BGRA, so scaling all four channels fades the
    /// whole island (background, text and icons together) without re-rendering.
    pub fn present_faded_size(&mut self, hwnd: HWND, logical_w: f32, logical_h: f32, alpha: f32) {
        self.apply_fade(alpha);
        self.present_size(hwnd, logical_w, logical_h);
    }

    /// Logical size of the frame that is currently on screen.
    pub fn frame_logical(&self) -> (f32, f32) {
        (self.cur_w as f32 / self.scale, self.cur_h as f32 / self.scale)
    }

    /// Vertical gradient clipped to a rounded rectangle. Avoids pushing a
    /// layer just to give a gradient-filled panel rounded corners.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_rrect_vgradient(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rad: f32,
        stops: &[(f32, Color)],
    ) {
        if w <= 0.0 || h <= 0.0 || stops.is_empty() {
            return;
        }
        let Some(mut brush) = self.vgradient(stops) else { return };
        unsafe {
            brush.SetStartPoint(D2D_POINT_2F { x, y });
            brush.SetEndPoint(D2D_POINT_2F { x, y: y + h });
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
                radiusX: rad.min(w / 2.0),
                radiusY: rad.min(h / 2.0),
            };
            let _ = self.rt.FillRoundedRectangle(&rr, &brush);
        }
    }

    /// Cheap rectangular clip for scrolling content; unlike `push_round_clip`
    /// it does not allocate an intermediate layer.
    pub fn push_axis_clip(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let rect = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
        unsafe {
            self.rt.PushAxisAlignedClip(&rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn pop_axis_clip(&mut self) {
        unsafe {
            self.rt.PopAxisAlignedClip();
        }
    }

    /// Fill a rectangle with a vertical gradient. Stop positions are relative to
    /// `y .. y + h`, so callers can describe a top fade or a bottom shade.
    pub fn fill_vgradient(&mut self, x: f32, y: f32, w: f32, h: f32, stops: &[(f32, Color)]) {
        if w <= 0.0 || h <= 0.0 || stops.is_empty() {
            return;
        }
        let Some(brush) = self.vgradient(stops) else { return };
        unsafe {
            brush.SetStartPoint(D2D_POINT_2F { x, y });
            brush.SetEndPoint(D2D_POINT_2F { x, y: y + h });
            let rect = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
            let _ = self.rt.FillRectangle(&rect, &brush);
        }
    }

    /// Fill a rectangle with a gradient along an arbitrary axis. Used for the
    /// diagonal gloss band and the rim light that follows the glass edge.    #[allow(clippy::too_many_arguments)]
    pub fn fill_lgradient(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stops: &[(f32, Color)],
    ) {
        if w <= 0.0 || h <= 0.0 || stops.is_empty() {
            return;
        }
        let Some(brush) = self.vgradient(stops) else { return };
        unsafe {
            brush.SetStartPoint(D2D_POINT_2F { x: x1, y: y1 });
            brush.SetEndPoint(D2D_POINT_2F { x: x2, y: y2 });
            let rect = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
            let _ = self.rt.FillRectangle(&rect, &brush);
        }
    }

    /// Stroke a path with a gradient along the given axis, so a rim can run hot
    /// along the top and cool towards the bottom instead of being one colour.
    pub fn stroke_path_lgradient(
        &mut self,
        g: &ID2D1PathGeometry,
        sw: f32,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stops: &[(f32, Color)],
    ) {
        if stops.is_empty() {
            return;
        }
        let Some(brush) = self.vgradient(stops) else { return };
        unsafe {
            brush.SetStartPoint(D2D_POINT_2F { x: x1, y: y1 });
            brush.SetEndPoint(D2D_POINT_2F { x: x2, y: y2 });
            let _ = self.rt.DrawGeometry(g, &brush, sw, &self.stroke_round);
        }
    }

    /// Soft radial glow, used for the light that gathers in the top-left of a
    /// glass slab. Built per call: only the glass body uses it, and it changes
    /// with the panel size anyway.
    pub fn fill_radial(
        &mut self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        stops: &[(f32, Color)],
    ) {
        if rx <= 0.0 || ry <= 0.0 || stops.is_empty() {
            return;
        }
        unsafe {
            let d2d_stops: Vec<D2D1_GRADIENT_STOP> = stops
                .iter()
                .map(|(pos, c)| D2D1_GRADIENT_STOP { position: *pos, color: c.d2d() })
                .collect();
            let Ok(coll) = self.rt.CreateGradientStopCollection(
                &d2d_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) else {
                return;
            };
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: D2D_POINT_2F { x: cx, y: cy },
                gradientOriginOffset: D2D_POINT_2F { x: 0.0, y: 0.0 },
                radiusX: rx,
                radiusY: ry,
            };
            let Ok(brush) = self.rt.CreateRadialGradientBrush(&props, None, &coll) else {
                return;
            };
            let e = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            };
            let _ = self.rt.FillEllipse(&e, &brush);
        }
    }

    fn vgradient(&mut self, stops: &[(f32, Color)]) -> Option<ID2D1LinearGradientBrush> {
        let mut key: u64 = 0xcbf2_9ce4_8422_2325;
        for (pos, c) in stops {
            key ^= (*pos * 1000.0) as u64;
            key = key.wrapping_mul(0x0100_0000_01b3);
            for v in [c.r, c.g, c.b, c.a] {
                key ^= v.to_bits() as u64;
                key = key.wrapping_mul(0x0100_0000_01b3);
            }
        }
        if let Some(b) = self.grads.get(&key) {
            return Some(b.clone());
        }
        unsafe {
            let d2d_stops: Vec<D2D1_GRADIENT_STOP> = stops
                .iter()
                .map(|(pos, c)| D2D1_GRADIENT_STOP { position: *pos, color: c.d2d() })
                .collect();
            let coll = self
                .rt
                .CreateGradientStopCollection(&d2d_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: D2D_POINT_2F { x: 0.0, y: 0.0 },
                endPoint: D2D_POINT_2F { x: 0.0, y: 1.0 },
            };
            let brush = self.rt.CreateLinearGradientBrush(&props, None, &coll).ok()?;
            self.grads.insert(key, brush.clone());
            Some(brush)
        }
    }

    /// Scale the rendered frame's premultiplied alpha by `alpha` (0..1).
    pub fn apply_fade(&self, alpha: f32) {
        let k = alpha.clamp(0.0, 1.0);
        if k >= 0.999 {
            return;
        }
        unsafe {
            let len = self.w as usize * self.h as usize * 4;
            let px = std::slice::from_raw_parts_mut(self.bits_ptr, len);
            for v in px.iter_mut() {
                *v = (*v as f32 * k + 0.5) as u8;
            }
        }
    }

    // BindDC is deliberately done once in `new`: rebinding before every frame
    // made Direct2D's BeginDraw take ~2 ms on each frame.
    pub fn begin(&mut self) {
        unsafe {
            self.rt.BeginDraw();
            self.transforms.clear();
            let clear = Color::rgba(0x000000, 0.0).d2d();
            let _ = self.rt.Clear(Some(&clear));
            let m = Matrix3x2 {
                M11: self.scale,
                M12: 0.0,
                M21: 0.0,
                M22: self.scale,
                M31: 0.0,
                M32: 0.0,
            };
            self.rt.SetTransform(&m);
        }
    }

    pub fn end(&self) {
        unsafe {
            if let Err(e) = self.rt.EndDraw(None, None) {
                log(&format!("EndDraw failed: {:?}", e));
            }
        }
    }

    fn set_color(&mut self, c: Color) {
        unsafe {
            let _ = self.brush.SetColor(&c.d2d());
        }
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Color) {
        self.set_color(c);
        let r = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
        unsafe {
            let _ = self.rt.FillRectangle(&r, &self.brush);
        }
    }

    pub fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, rad: f32, c: Color) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.set_color(c);
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
            radiusX: rad.min(w / 2.0),
            radiusY: rad.min(h / 2.0),
        };
        unsafe {
            let _ = self.rt.FillRoundedRectangle(&rr, &self.brush);
        }
    }

    /// Fill a rectangle with independent corner radii. Needed for the notch
    /// shape (square top corners, rounded bottom).
    pub fn fill_rrect_corners(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tl: f32,
        tr: f32,
        br: f32,
        bl: f32,
        c: Color,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let geo = self
            .path(|p| p.round_rect_corners(x, y, w, h, tl, tr, br, bl))
            .ok();
        if let Some(geo) = geo {
            self.fill_path(&geo, c);
        }
    }

    /// Fill the island sheet (body + mixer card) as one shape. Filling the two
    /// rects separately would blend a translucent colour twice in their overlap
    /// and leave a darker stripe at the join.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_sheet(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tl: f32,
        tr: f32,
        br: f32,
        bl: f32,
        mix: f32,
        join: f32,
        rad: f32,
        c: Color,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        if let Ok(geo) = self.sheet_geometry(x, y, w, h, tl, tr, br, bl, mix, join, rad) {
            self.fill_path(&geo, c);
        }
    }

    /// Clip subsequent drawing to the same sheet, e.g. the blurred backdrop.
    #[allow(clippy::too_many_arguments)]
    pub fn push_sheet_clip(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tl: f32,
        tr: f32,
        br: f32,
        bl: f32,
        mix: f32,
        join: f32,
        rad: f32,
        opacity: f32,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let geo = match self.sheet_geometry(x, y, w, h, tl, tr, br, bl, mix, join, rad) {
            Ok(geo) => geo,
            Err(_) => return,
        };
        unsafe {
            let Ok(layer) = self.rt.CreateLayer(None) else { return };
            let mut lp: D2D1_LAYER_PARAMETERS = std::mem::zeroed();
            lp.contentBounds = D2D_RECT_F {
                left: x,
                top: y,
                right: x + w + mix.max(0.0),
                bottom: y + h,
            };
            lp.geometricMask = ManuallyDrop::new(Some(geo.clone().into()));
            lp.maskAntialiasMode = D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;
            lp.maskTransform = Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 };
            lp.opacity = opacity.clamp(0.0, 1.0);
            lp.layerOptions = D2D1_LAYER_OPTIONS_NONE;
            self.rt.PushLayer(&lp, &layer);
            self.masks.push((geo.into(), layer));
        }
    }

    /// Body plus the mixer card as one winding geometry, so their deliberate
    /// overlap fills and clips exactly once.
    fn sheet_geometry(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tl: f32,
        tr: f32,
        br: f32,
        bl: f32,
        mix: f32,
        join: f32,
        rad: f32,
    ) -> windows::core::Result<ID2D1PathGeometry> {
        self.path_union(|p| {
            p.round_rect_corners(x, y, w, h, tl, tr, br, bl);
            if mix > 0.5 {
                p.round_rect_corners(x + w - join, y, mix + join, h, 0.0, rad, rad, 0.0);
            }
        })
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, c: Color) {
        if r <= 0.0 {
            return;
        }
        self.set_color(c);
        let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r, radiusY: r };
        unsafe {
            let _ = self.rt.FillEllipse(&e, &self.brush);
        }
    }

    pub fn fill_ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, c: Color) {
        self.set_color(c);
        let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: rx, radiusY: ry };
        unsafe {
            let _ = self.rt.FillEllipse(&e, &self.brush);
        }
    }

    pub fn stroke_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, rad: f32, sw: f32, c: Color, dashed: bool) {
        self.set_color(c);
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
            radiusX: rad.min(w / 2.0),
            radiusY: rad.min(h / 2.0),
        };
        let style = if dashed { &self.stroke_dash } else { &self.stroke_round };
        unsafe {
            let _ = self.rt.DrawRoundedRectangle(&rr, &self.brush, sw, style);
        }
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, sw: f32, c: Color) {
        self.set_color(c);
        unsafe {
            let _ = self.rt.DrawLine(
                D2D_POINT_2F { x: x1, y: y1 },
                D2D_POINT_2F { x: x2, y: y2 },
                &self.brush,
                sw,
                &self.stroke_round,
            );
        }
    }

    pub fn path(&self, build: impl FnOnce(&PathBuilder)) -> windows::core::Result<ID2D1PathGeometry> {
        self.path_mode(D2D1_FILL_MODE_ALTERNATE, build)
    }

    /// A path filled by the winding rule: overlapping sub-paths merge into one
    /// union instead of punching a hole, which is what the island body and the
    /// mixer card need.
    fn path_union(&self, build: impl FnOnce(&PathBuilder)) -> windows::core::Result<ID2D1PathGeometry> {
        self.path_mode(D2D1_FILL_MODE_WINDING, build)
    }

    fn path_mode(
        &self,
        mode: D2D1_FILL_MODE,
        build: impl FnOnce(&PathBuilder),
    ) -> windows::core::Result<ID2D1PathGeometry> {
        unsafe {
            let g = self.d2d.CreatePathGeometry()?;
            let sink = g.Open()?;
            let _ = sink.SetFillMode(mode);
            build(&PathBuilder { sink: &sink, open: std::cell::Cell::new(false) });
            if let Err(e) = sink.Close() {
                log(&format!("geometry close failed: {:?}", e));
            }
            Ok(g)
        }
    }

    pub fn fill_path(&mut self, g: &ID2D1PathGeometry, c: Color) {
        self.set_color(c);
        unsafe {
            let _ = self.rt.FillGeometry(g, &self.brush, None);
        }
    }

    pub fn stroke_path(&mut self, g: &ID2D1PathGeometry, sw: f32, c: Color) {
        self.set_color(c);
        unsafe {
            let _ = self.rt.DrawGeometry(g, &self.brush, sw, &self.stroke_round);
        }
    }

    /// Clip subsequent drawing to a rounded rectangle (used for album art).
    pub fn push_round_clip(&mut self, x: f32, y: f32, w: f32, h: f32, rad: f32, opacity: f32) {
        self.push_rrect_corners_clip(x, y, w, h, rad, rad, rad, rad, opacity);
    }

    /// Clip with independent corner radii, e.g. a notch shape with a flat top.
    pub fn push_rrect_corners_clip(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tl: f32,
        tr: f32,
        br: f32,
        bl: f32,
        opacity: f32,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let geo = self
            .path(|p| {
                p.round_rect_corners(x, y, w, h, tl, tr, br, bl);
            })
            .ok();
        if let Some(geo) = geo {
            unsafe {
                let Ok(layer) = self.rt.CreateLayer(None) else { return };
                let mut lp: D2D1_LAYER_PARAMETERS = std::mem::zeroed();
                lp.contentBounds = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
                lp.geometricMask = ManuallyDrop::new(Some(geo.clone().into()));
                lp.maskAntialiasMode = D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;
                lp.maskTransform = Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 };
                lp.opacity = opacity.clamp(0.0, 1.0);
                lp.layerOptions = D2D1_LAYER_OPTIONS_NONE;
                self.rt.PushLayer(&lp, &layer);
                self.masks.push((geo.into(), layer));
            }
        }
    }

    pub fn pop_round_clip(&mut self) {
        if self.masks.pop().is_some() {
            unsafe {
                let _ = self.rt.PopLayer();
            }
        }
    }

    fn fmt(&mut self, size: f32, weight: i32, align: Align, wrap: bool) -> IDWriteTextFormat {
        let key = FmtKey { size: (size * 20.0).round() as i32, weight, align: align as i32, wrap };
        if let Some((f, _)) = self.formats.get(&key) {
            return f.clone();
        }
        unsafe {
            let family = HSTRING::from(self.font_display.clone());
            let locale = HSTRING::from("ru-RU");
            let fmt = self
                .dwrite
                .CreateTextFormat(
                    &family,
                    None,
                    DWRITE_FONT_WEIGHT(weight),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    &locale,
                )
                .expect("text format");
            let _ = fmt.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            let sign = self.dwrite.CreateEllipsisTrimmingSign(&fmt).ok();
            if let Some(sign) = &sign {
                let tr = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = fmt.SetTrimming(&tr, sign);
            }
            self.formats.insert(key, (fmt.clone(), sign));
            fmt
        }
    }

    fn layout(&mut self, text: &str, size: f32, weight: i32, align: Align, wrap: bool, w: f32, h: f32) -> Option<IDWriteTextLayout> {
        let key = LayoutKey {
            text: text.to_string(),
            size: (size * 20.0).round() as i32,
            weight,
            align: align as i32,
            wrap,
            w: (w * 10.0).round() as i32,
            h: (h * 10.0).round() as i32,
        };
        if let Some(l) = self.layouts.get(&key) {
            return Some(l.clone());
        }
        let fmt = self.fmt(size, weight, align, wrap);
        let utf: Vec<u16> = text.encode_utf16().collect();
        let l = unsafe { self.dwrite.CreateTextLayout(&utf, &fmt, w.max(1.0), h.max(1.0)).ok() }?;
        if !wrap {
            if let Some((_, Some(sign))) = self.formats.get(&FmtKey {
                size: (size * 20.0).round() as i32,
                weight,
                align: align as i32,
                wrap,
            }) {
                let tr = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                unsafe {
                    let _ = l.SetTrimming(&tr, sign);
                }
            }
        }
        if self.layouts.len() > 160 {
            self.layouts.clear();
        }
        self.layouts.insert(key, l.clone());
        Some(l)
    }

    /// Draw a single line with ellipsis. (x, y) is the top-left of the layout box.
    pub fn text(
        &mut self,
        s: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        weight: i32,
        align: Align,
        c: Color,
    ) {
        if s.is_empty() {
            return;
        }
        if let Some(l) = self.layout(s, size, weight, align, false, w, h) {
            self.set_color(c);
            unsafe {
                let _ = self.rt.DrawTextLayout(D2D_POINT_2F { x, y }, &l, &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        }
    }

    pub fn text_wrap(
        &mut self,
        s: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        weight: i32,
        align: Align,
        c: Color,
    ) {
        if s.is_empty() {
            return;
        }
        if let Some(l) = self.layout(s, size, weight, align, true, w, h) {
            self.set_color(c);
            unsafe {
                let _ = self.rt.DrawTextLayout(D2D_POINT_2F { x, y }, &l, &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        }
    }

    /// y is the vertical center of the text line.
    pub fn text_cy(
        &mut self,
        s: &str,
        x: f32,
        cy: f32,
        w: f32,
        size: f32,
        weight: i32,
        align: Align,
        c: Color,
    ) {
        let y = cy - size * 0.62;
        self.text(s, x, y, w, size * 1.5, size, weight, align, c);
    }

    /// Width of a single text line in logical pixels, for caret/scroll math.
    pub fn text_width(&mut self, s: &str, size: f32, weight: i32) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        if let Some(l) = self.layout(s, size, weight, Align::Left, false, 10_000.0, size * 2.0) {
            let mut m = DWRITE_TEXT_METRICS::default();
            unsafe {
                if l.GetMetrics(&mut m).is_ok() {
                    return m.width;
                }
            }
        }
        s.chars().count() as f32 * size * 0.55
    }

    /// Measure a wrapped text block and return its height plus the caret
    /// position just after the final character. Used by the note editor.
    pub fn text_block_metrics(
        &mut self,
        s: &str,
        w: f32,
        size: f32,
        weight: i32,
    ) -> (f32, (f32, f32)) {
        if s.is_empty() {
            return (size * 1.4, (0.0, 0.0));
        }
        let Some(l) = self.layout(s, size, weight, Align::Left, true, w, 20_000.0) else {
            return (size * 1.4, (0.0, 0.0));
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            if l.GetMetrics(&mut m).is_err() {
                return (size * 1.4, (0.0, 0.0));
            }
        }
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let mut hit = DWRITE_HIT_TEST_METRICS::default();
        let len = s.encode_utf16().count() as u32;
        unsafe {
            let _ = l.HitTestTextPosition(len, false, &mut x, &mut y, &mut hit);
        }
        (m.height.max(size * 1.4), (x, y))
    }

    /// Caret x position (relative to the layout box) after `char_idx` chars of a
    /// single-line run. The width must be large enough not to wrap.
    pub fn text_caret_x(&mut self, s: &str, size: f32, weight: i32, char_idx: usize) -> f32 {
        let Some(l) = self.layout(s, size, weight, Align::Left, false, 10_000.0, size * 2.0) else {
            return 0.0;
        };
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let mut hit = DWRITE_HIT_TEST_METRICS::default();
        let u = char_to_utf16(s, char_idx) as u32;
        unsafe {
            let _ = l.HitTestTextPosition(u, false, &mut x, &mut y, &mut hit);
        }
        x
    }

    /// Caret position inside a wrapped text block at `char_idx`.
    pub fn text_caret_pos(
        &mut self,
        s: &str,
        w: f32,
        h: f32,
        size: f32,
        weight: i32,
        wrap: bool,
        char_idx: usize,
    ) -> (f32, f32) {
        let Some(l) = self.layout(s, size, weight, Align::Left, wrap, w.max(1.0), h.max(1.0)) else {
            return (0.0, 0.0);
        };
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let mut hit = DWRITE_HIT_TEST_METRICS::default();
        let u = char_to_utf16(s, char_idx) as u32;
        unsafe {
            let _ = l.HitTestTextPosition(u, false, &mut x, &mut y, &mut hit);
        }
        (x, y)
    }

    /// Character index closest to a point inside a (single-line or wrapped)
    /// text layout. Used for mouse caret placement.
    pub fn text_index_at(
        &mut self,
        s: &str,
        w: f32,
        h: f32,
        size: f32,
        weight: i32,
        wrap: bool,
        x: f32,
        y: f32,
    ) -> usize {
        let Some(l) = self.layout(s, size, weight, Align::Left, wrap, w.max(1.0), h.max(1.0)) else {
            return 0;
        };
        let mut trailing = windows::Win32::Foundation::BOOL(0);
        let mut inside = windows::Win32::Foundation::BOOL(0);
        let mut hit = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = l.HitTestPoint(x, y, &mut trailing, &mut inside, &mut hit);
        }
        let mut u = hit.textPosition as usize;
        if trailing.as_bool() && hit.length > 0 {
            u += hit.length as usize;
        }
        utf16_to_char(s, u)
    }

    /// One rectangle per visual line covered by the selection. Coordinates are
    /// relative to the layout box; the caller adds its own origin.
    pub fn text_selection_rects(
        &mut self,
        s: &str,
        w: f32,
        h: f32,
        size: f32,
        weight: i32,
        wrap: bool,
        start_char: usize,
        end_char: usize,
    ) -> Vec<(f32, f32, f32, f32)> {
        let len = s.chars().count();
        let a = start_char.min(len);
        let b = end_char.min(len);
        if a >= b {
            return Vec::new();
        }
        let Some(l) = self.layout(s, size, weight, Align::Left, wrap, w.max(1.0), h.max(1.0)) else {
            return Vec::new();
        };
        let start = char_to_utf16(s, a) as u32;
        let count = (char_to_utf16(s, b) as u32) - start;
        if count == 0 {
            return Vec::new();
        }
        let mut total = 0u32;
        unsafe {
            let _ = l.HitTestTextRange(start, count, 0.0, 0.0, None, &mut total);
        }
        if total == 0 {
            return Vec::new();
        }
        let mut metrics = vec![DWRITE_HIT_TEST_METRICS::default(); total as usize];
        let mut actual = 0u32;
        unsafe {
            let _ = l.HitTestTextRange(start, count, 0.0, 0.0, Some(&mut metrics), &mut actual);
        }
        metrics.truncate(actual as usize);
        metrics
            .iter()
            .map(|m| (m.left, m.top, m.width, m.height))
            .collect()
    }

    /// Cheap fingerprint of image bytes: length plus a few head/tail bytes.
    /// Only used to detect "new artwork for the same track".
    fn cover_sig(bytes: &[u8]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ bytes.len() as u64;
        for b in bytes.iter().take(24).chain(bytes.iter().rev().take(8)) {
            h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3);
        }
        h
    }

    pub fn ensure_cover(&mut self, key: &str, bytes: Option<&[u8]>) {
        let sig = bytes.map(Self::cover_sig);
        // Re-decode when the track changes *or* when actual bytes arrive for a
        // track we already showed a placeholder for (players publish artwork
        // asynchronously, a second or two after the title).
        if self.cover_key.as_deref() == Some(key) && self.cover_sig == sig {
            return;
        }
        self.cover_key = Some(key.to_string());
        self.cover_sig = sig;
        self.cover = None;
        self.cover_accent = None;
        if let Some(bytes) = bytes {
            if let Some((bmp, accent)) = self.decode_image(bytes) {
                self.cover = Some((key.to_string(), bmp));
                self.cover_accent = accent;
            }
        }
    }

    pub fn cover_bitmap(&self) -> Option<ID2D1Bitmap> {
        self.cover.as_ref().map(|(_, b)| b.clone())
    }

    /// Dominant vivid colour of the currently loaded cover, if any.
    pub fn cover_accent(&self) -> Option<Color> {
        self.cover_accent
    }

    fn decode_image(&self, bytes: &[u8]) -> Option<(ID2D1Bitmap, Option<Color>)> {
        unsafe {
            let conv = self.wic_source(bytes)?;
            let accent = self.accent_from_source(&conv);
            let bmp = self
                .rt
                .CreateBitmapFromWicBitmap(&conv, None)
                .map_err(|e| log(&format!("cover: bitmap failed {:?}", e)))
                .ok()?;
            Some((bmp, accent))
        }
    }

    /// Decode bytes and convert them to 32-bit premultiplied BGRA.
    fn wic_source(&self, bytes: &[u8]) -> Option<IWICFormatConverter> {
        unsafe {
            use windows::Win32::UI::Shell::SHCreateMemStream;
            let stream = SHCreateMemStream(Some(bytes))?;
            let dec = self
                .wic
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
                .map_err(|e| log(&format!("cover: decoder failed {:?}", e)))
                .ok()?;
            let frame = dec
                .GetFrame(0)
                .map_err(|e| log(&format!("cover: frame failed {:?}", e)))
                .ok()?;
            let conv = self
                .wic
                .CreateFormatConverter()
                .map_err(|e| log(&format!("cover: converter failed {:?}", e)))
                .ok()?;
            conv.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| log(&format!("cover: convert failed {:?}", e)))
            .ok()?;
            Some(conv)
        }
    }

    /// Downscale the cover and pick its most prominent saturated hue.
    fn accent_from_source(&self, conv: &IWICFormatConverter) -> Option<Color> {
        unsafe {
            let src: IWICBitmapSource = conv.cast().ok()?;
            let scaler = self.wic.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&src, 28, 28, WICBitmapInterpolationModeFant)
                .ok()?;
            let mut buf = vec![0u8; 28 * 28 * 4];
            scaler
                .CopyPixels(std::ptr::null(), 28 * 4, &mut buf)
                .ok()?;
            dominant_accent(&buf)
        }
    }

    pub fn draw_cover(&mut self, x: f32, y: f32, size: f32, rad: f32, opacity: f32) {
        if opacity <= 0.01 {
            return;
        }
        if let Some(bmp) = self.cover_bitmap() {
            self.push_round_clip(x, y, size, size, rad, opacity);
            unsafe {
                let dst = D2D_RECT_F { left: x, top: y, right: x + size, bottom: y + size };
                let _ = self.rt.DrawBitmap(
                    &bmp,
                    Some(&dst),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
            self.pop_round_clip();
        }
    }

    /// Decode and cache a Discord avatar. Missing bytes are not cached so the
    /// image appears as soon as the background download finishes.
    pub fn ensure_avatar(&mut self, key: &str, bytes: Option<&[u8]>) {
        if key.is_empty() || self.avatars.contains_key(key) {
            return;
        }
        let Some(bytes) = bytes else { return };
        if self.avatars.len() >= 64 {
            self.avatars.clear();
        }
        let bmp = self.decode_image(bytes).map(|(bmp, _)| bmp);
        self.avatars.insert(key.to_string(), bmp);
    }

    /// Draw a cached avatar clipped to a circle. Returns false when the image
    /// is not downloaded yet, so the caller can paint an initial instead.
    pub fn draw_avatar(
        &mut self,
        key: &str,
        x: f32,
        y: f32,
        size: f32,
        rad: f32,
        opacity: f32,
    ) -> bool {
        if opacity <= 0.01 || size <= 0.0 {
            return false;
        }
        let Some(Some(bmp)) = self.avatars.get(key) else {
            return false;
        };
        let bmp = bmp.clone();
        self.push_round_clip(x, y, size, size, rad, opacity);
        unsafe {
            let dst = D2D_RECT_F { left: x, top: y, right: x + size, bottom: y + size };
            let _ = self.rt.DrawBitmap(
                &bmp,
                Some(&dst),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        self.pop_round_clip();
        true
    }

    /// Draw a cached image into an arbitrary rect without clipping, so
    /// non-square assets (like the Discord logo) keep their aspect ratio.
    pub fn draw_image(
        &mut self,
        key: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        opacity: f32,
    ) -> bool {
        if opacity <= 0.01 || w <= 0.0 || h <= 0.0 {
            return false;
        }
        let Some(Some(bmp)) = self.avatars.get(key) else {
            return false;
        };
        let bmp = bmp.clone();
        unsafe {
            let dst = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
            let _ = self.rt.DrawBitmap(
                &bmp,
                Some(&dst),
                opacity.clamp(0.0, 1.0),
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        true
    }

    /// Decode and cache a picture for the file shelf or the clipboard history.
    /// Missing/broken files are cached as `None` so they are not re-read every
    /// frame; the cache is small and gets dropped when it fills up.
    pub fn ensure_file_thumb(&mut self, path: &str) {
        if self.file_thumbs.contains_key(path) {
            return;
        }
        if self.file_thumbs.len() >= 48 {
            self.file_thumbs.clear();
        }
        let bytes = std::fs::read(path).ok();
        let bmp = bytes.and_then(|b| self.decode_image(&b).map(|(bmp, _)| bmp));
        self.file_thumbs.insert(path.to_string(), bmp);
    }

    pub fn file_thumb_known(&self, path: &str) -> bool {
        self.file_thumbs.contains_key(path)
    }

    /// Draw a cached picture cropped to fill the destination (aspect-fill).
    pub fn draw_file_thumb(
        &mut self,
        path: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rad: f32,
        opacity: f32,
    ) {
        if opacity <= 0.01 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let Some(Some(bmp)) = self.file_thumbs.get(path) else {
            return;
        };
        let bmp = bmp.clone();
        let size = unsafe { bmp.GetSize() };
        if size.width <= 0.0 || size.height <= 0.0 {
            return;
        }
        let scale = (w / size.width).max(h / size.height);
        let src_w = (w / scale).min(size.width);
        let src_h = (h / scale).min(size.height);
        let src_x = (size.width - src_w) / 2.0;
        let src_y = (size.height - src_h) / 2.0;
        self.push_round_clip(x, y, w, h, rad, opacity);
        unsafe {
            let dst = D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            let src = D2D_RECT_F {
                left: src_x,
                top: src_y,
                right: src_x + src_w,
                bottom: src_y + src_h,
            };
            let _ = self.rt.DrawBitmap(
                &bmp,
                Some(&dst),
                opacity,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&src),
            );
        }
        self.pop_round_clip();
    }

    /// True once an app icon was either loaded or definitively not found.
    pub fn process_icon_known(&self, key: &str) -> bool {        self.proc_icons.contains_key(key) || self.proc_icons_tried.contains(key)
    }

    pub fn has_process_icon(&self, key: &str) -> bool {
        self.proc_icons.contains_key(key)
    }

    /// Converts a shell icon to a D2D bitmap and takes ownership of `icon`
    /// (the HICON is destroyed here). `None` records a failed lookup so the
    /// shell is not asked again for that pid every frame.
    pub fn load_process_icon(&mut self, key: &str, icon: Option<HICON>) {
        if self.proc_icons_tried.contains(key) {
            if let Some(icon) = icon {
                unsafe {
                    let _ = DestroyIcon(icon);
                }
            }
            return;
        }
        if self.proc_icons_tried.len() >= 512 {
            self.proc_icons_tried.clear();
            self.proc_icons.clear();
        }
        self.proc_icons_tried.insert(key.to_string());
        let Some(icon) = icon else { return };
        unsafe {
            if let Ok(src) = self.wic.CreateBitmapFromHICON(icon) {
                // Shell icons may decode to BGRA, which D2D refuses; normalise
                // to premultiplied BGRA like every other WIC source in here.
                let conv = self
                    .wic
                    .CreateFormatConverter()
                    .and_then(|c| {
                        c.Initialize(
                            &src,
                            &GUID_WICPixelFormat32bppPBGRA,
                            WICBitmapDitherTypeNone,
                            None,
                            0.0,
                            WICBitmapPaletteTypeCustom,
                        )
                        .map(|_| c)
                    })
                    .ok();
                let bmp = match conv {
                    Some(conv) => self.rt.CreateBitmapFromWicBitmap(&conv, None).ok(),
                    None => self.rt.CreateBitmapFromWicBitmap(&src, None).ok(),
                };
                if let Some(bmp) = bmp {
                    // When the bitmap cache fills up, forget the "tried" marks
                    // too — otherwise all following icons would look "known"
                    // but have no bitmap and fall back to letters forever.
                    if self.proc_icons.len() >= 128 {
                        self.proc_icons.clear();
                        self.proc_icons_tried.clear();
                    }
                    self.proc_icons.insert(key.to_string(), bmp);
                    self.proc_icons_tried.insert(key.to_string());
                }
            }
            let _ = DestroyIcon(icon);
        }
    }

    pub fn draw_process_icon(&mut self, key: &str, x: f32, y: f32, size: f32, opacity: f32) {
        if opacity <= 0.01 {
            return;
        }
        if let Some(bmp) = self.proc_icons.get(key).cloned() {
            unsafe {
                let dst = D2D_RECT_F { left: x, top: y, right: x + size, bottom: y + size };
                let _ = self.rt.DrawBitmap(
                    &bmp,
                    Some(&dst),
                    opacity.clamp(0.0, 1.0),
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }

    /// Writes the current layer to a PNG, composited over `bg` (straight alpha).
    pub fn save_png(&self, path: &str, bg: Option<Color>) {
        unsafe {
            let n = (self.w * self.h) as usize;
            let src = std::slice::from_raw_parts(self.bits_ptr as *const u8, n * 4);
            let mut out = vec![0u8; n * 4];
            let bgc = bg.unwrap_or(Color::rgba(0x000000, 0.0));
            for i in 0..n {
                let b = src[i * 4] as f32 / 255.0;
                let g = src[i * 4 + 1] as f32 / 255.0;
                let r = src[i * 4 + 2] as f32 / 255.0;
                let a = src[i * 4 + 3] as f32 / 255.0;
                let (mut rr, mut gg, mut bb) = (r, g, b);
                if a > 0.0 {
                    rr = (r / a).min(1.0);
                    gg = (g / a).min(1.0);
                    bb = (b / a).min(1.0);
                }
                let or = rr * a + bgc.r * (1.0 - a);
                let og = gg * a + bgc.g * (1.0 - a);
                let ob = bb * a + bgc.b * (1.0 - a);
                out[i * 4] = (ob * 255.0).round() as u8;
                out[i * 4 + 1] = (og * 255.0).round() as u8;
                out[i * 4 + 2] = (or * 255.0).round() as u8;
                out[i * 4 + 3] = 255;
            }

            let stream = match self.wic.CreateStream() {
                Ok(s) => s,
                Err(_) => return,
            };
            if stream
                .InitializeFromFilename(&HSTRING::from(path), 0x4000_0000u32)
                .is_err()
            {
                return;
            }
            let enc = match self.wic.CreateEncoder(&GUID_ContainerFormatPng, null()) {
                Ok(e) => e,
                Err(_) => return,
            };
            if enc.Initialize(&stream, WICBitmapEncoderNoCache).is_err() {
                return;
            }
            let mut frame: Option<IWICBitmapFrameEncode> = None;
            if enc.CreateNewFrame(&mut frame, null_mut()).is_err() {
                return;
            }
            let frame = match frame {
                Some(f) => f,
                None => return,
            };
            if frame.Initialize(None).is_err() {
                return;
            }
            let _ = frame.SetSize(self.w, self.h);
            let mut pf: GUID = GUID_WICPixelFormat32bppBGRA;
            let _ = frame.SetPixelFormat(&mut pf);
            let _ = frame.WritePixels(self.h, self.w * 4, &out);
            let _ = frame.Commit();
            let _ = enc.Commit();
        }
    }
}

pub fn log(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::temp_dir().join("mellowbar.log"))
    {
        let _ = writeln!(f, "{}", msg);
    }
}

fn pick_font(dwrite: &IDWriteFactory) -> String {    for name in ["Segoe UI Variable Display", "Segoe UI", "Arial"] {
        let family = HSTRING::from(name);
        let locale = HSTRING::from("ru-RU");
        let ok = unsafe {
            dwrite
                .CreateTextFormat(
                    &family,
                    None,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    14.0,
                    &locale,
                )
                .is_ok()
        };
        if ok {
            return name.to_string();
        }
    }
    "Segoe UI".to_string()
}

impl<'a> Drop for PathBuilder<'a> {
    fn drop(&mut self) {
        if self.open.get() {
            unsafe {
                let _ = self.sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
        }
    }
}

pub struct PathBuilder<'a> {
    sink: &'a ID2D1GeometrySink,
    open: std::cell::Cell<bool>,
}

impl<'a> PathBuilder<'a> {
    pub fn m(&self, x: f32, y: f32) {
        if self.open.get() {
            unsafe {
                let _ = self.sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
        }
        unsafe {
            self.sink.BeginFigure(D2D_POINT_2F { x, y }, D2D1_FIGURE_BEGIN_FILLED);
        }
        self.open.set(true);
    }
    pub fn l(&self, x: f32, y: f32) {
        unsafe {
            self.sink.AddLine(D2D_POINT_2F { x, y });
        }
    }
    pub fn c(&self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        let seg = D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F { x: c1x, y: c1y },
            point2: D2D_POINT_2F { x: c2x, y: c2y },
            point3: D2D_POINT_2F { x, y },
        };
        unsafe {
            self.sink.AddBezier(&seg);
        }
    }
    pub fn close(&self) {
        if self.open.get() {
            unsafe {
                let _ = self.sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            }
            self.open.set(false);
        }
    }
    pub fn end(&self) {
        if self.open.get() {
            unsafe {
                let _ = self.sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            self.open.set(false);
        }
    }
    pub fn circle(&self, cx: f32, cy: f32, r: f32) {
        let k = 0.552_284_8 * r;
        self.m(cx, cy - r);
        self.c(cx + k, cy - r, cx + r, cy - k, cx + r, cy);
        self.c(cx + r, cy + k, cx + k, cy + r, cx, cy + r);
        self.c(cx - k, cy + r, cx - r, cy + k, cx - r, cy);
        self.c(cx - r, cy - k, cx - k, cy - r, cx, cy - r);
        self.close();
    }
    pub fn round_rect(&self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        self.round_rect_corners(x, y, w, h, r, r, r, r);
    }

    /// Rounded rectangle with independent corner radii (top-left, top-right,
    /// bottom-right, bottom-left). Used for the notch shape which is flush with
    /// the top screen edge.
    pub fn round_rect_corners(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tl: f32,
        tr: f32,
        br: f32,
        bl: f32,
    ) {
        let max = (w / 2.0).min(h / 2.0).max(0.0);
        let tl = tl.clamp(0.0, max);
        let tr = tr.clamp(0.0, max);
        let br = br.clamp(0.0, max);
        let bl = bl.clamp(0.0, max);
        let k = 0.552_284_8;
        self.m(x + tl, y);
        self.l(x + w - tr, y);
        if tr > 0.0 {
            self.c(x + w - tr + tr * k, y, x + w, y + tr - tr * k, x + w, y + tr);
        }
        self.l(x + w, y + h - br);
        if br > 0.0 {
            self.c(x + w, y + h - br + br * k, x + w - br + br * k, y + h, x + w - br, y + h);
        }
        self.l(x + bl, y + h);
        if bl > 0.0 {
            self.c(x + bl - bl * k, y + h, x, y + h - bl + bl * k, x, y + h - bl);
        }
        self.l(x, y + tl);
        if tl > 0.0 {
            self.c(x, y + tl - tl * k, x + tl - tl * k, y, x + tl, y);
        }
        self.close();
    }
}

