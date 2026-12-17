// Layout and painting of the island.

use crate::app::*;
use crate::render::{Align, Color, Renderer};
use crate::system::{format_time, IslandShape, IslandSkin, IslandTheme, TimeFormat};
use crate::weather::{self, WeatherIcon};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;
use windows::Win32::Graphics::Direct2D::ID2D1PathGeometry;

const C_GREEN: Color = Color::rgb(0x30D158);
/// Fixed warning / microphone colour. Privacy indicators and battery warnings
/// keep their meaning instead of following the user's accent.
const C_ORANGE: Color = Color::rgb(0xFF9F0A);
const C_YELLOW: Color = Color::rgb(0xFFD60A);

/// Accent colour for the current frame. Paint helpers are called from many
/// places without `App`, so the selected colour lives in a tiny atomic.
static ACCENT_HEX: AtomicU32 = AtomicU32::new(crate::system::DEFAULT_ACCENT);

fn accent_color() -> Color {
    Color::rgb(ACCENT_HEX.load(Ordering::Relaxed))
}

/// Ink that stays readable on a solid accent fill (send button, badges).
fn accent_ink() -> Color {
    if luminance(ACCENT_HEX.load(Ordering::Relaxed)) > 0.55 {
        Color::rgb(0x1A1206)
    } else {
        Color::WHITE
    }
}

/// Keep the accent readable on the active background: a very light accent on
/// the light theme is darkened while its hue stays the same.
fn readable_accent(hex: u32, light: bool) -> u32 {
    let mut hex = hex & 0xFFFFFF;
    if light {
        let l = luminance(hex);
        if l > 0.68 {
            let k = 0.55 / l.max(0.001);
            let r = (((hex >> 16) & 0xFF) as f32 * k).round() as u32;
            let g = (((hex >> 8) & 0xFF) as f32 * k).round() as u32;
            let b = ((hex & 0xFF) as f32 * k).round() as u32;
            hex = (r.min(255) << 16) | (g.min(255) << 8) | b.min(255);
        }
    }
    hex
}
/// Discord's blurple. Cards and the app tile keep their own brand colour
/// instead of following the island accent, like the native client.
const C_DISCORD: Color = Color::rgb(0x5865F2);
/// Lighter blurple for icons that sit on dark glass.
const C_DISCORD_LIGHT: Color = Color::rgb(0x8EA1FF);
/// Readable blurple for icons on light glass.
const C_DISCORD_INK: Color = Color::rgb(0x4752C4);
/// Soft periwinkle used by the compact metrics bars.
const C_LAV: Color = Color::rgb(0xC3C6F7);
/// Rain-bar blue on the weather page.
const C_RAIN: Color = Color::rgb(0x64B5F6);
const C_RED: Color = Color::rgb(0xFF453A);

/// Theme-dependent colours. Everything is derived from the island background,
/// so a custom colour automatically gets readable text.
#[derive(Clone, Copy)]
struct Pal {
    panel: Color,
    text: Color,
    muted: Color,
    dim: Color,
    icon_dim: Color,
    light: bool,
}

impl Pal {
    /// White overlay on dark islands, black overlay on light ones.
    fn ov(&self, a: f32) -> Color {
        if self.light {
            Color::rgba(0x000000, a)
        } else {
            Color::rgba(0xFFFFFF, a)
        }
    }
}

fn luminance(hex: u32) -> f32 {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn palette(app: &App) -> Pal {
    let theme_hex = match app.settings.theme {
        IslandTheme::Dark => 0x000000,
        IslandTheme::Light => 0xFFFFFF,
        IslandTheme::Auto => {
            if app.system_light {
                0xFFFFFF
            } else {
                0x000000
            }
        }
    };
    let hex = app.settings.island_color.unwrap_or(theme_hex);
    let light = luminance(hex) > 0.56;
    Pal {
        panel: Color::rgb(hex),
        text: if light {
            Color::rgb(0x111114)
        } else {
            Color::rgb(0xF5F5F7)
        },
        muted: if light {
            Color::rgba(0x000000, 0.62)
        } else {
            Color::rgb(0x9A9AA1)
        },
        dim: if light {
            Color::rgba(0x000000, 0.40)
        } else {
            Color::rgb(0x6C6C74)
        },
        icon_dim: if light {
            Color::rgba(0x000000, 0.55)
        } else {
            Color::rgb(0x8A8A91)
        },
        light,
    }
}

/// Tint of the liquid-glass material: the panel colour, veiled more strongly
/// as the opacity slider goes up, so 40 % is nearly clear glass and 100 % is a
/// smoked pane that still keeps the text readable.
pub fn glass_tint(app: &App) -> Color {
    let p = palette(app);
    let op = app.settings.opacity.clamp(40, 100) as f32 / 100.0;
    let t = ((op - 0.4) / 0.6).clamp(0.0, 1.0);
    let a = if p.light {
        0.30 + 0.30 * t
    } else {
        0.08 + 0.22 * t
    };
    p.panel.mul_a(a.clamp(0.0, 0.72))
}

/// Refresh the target equalizer colour from the cover art. The actual colour
/// is eased toward this target in `App::tick`, so switching tracks fades
/// smoothly instead of snapping.
fn sync_eq_color(r: &mut Renderer, app: &mut App) {
    let light = palette(app).light;
    let accent = if app.snap.has {
        r.ensure_cover(&app.snap.thumb_key, app.snap.thumb.as_deref());
        r.cover_accent()
    } else {
        None
    };
    app.eq_target = match accent {
        Some(c) => {
            let (h, s, _) = c.to_hsv();
            (h, s.clamp(0.55, 0.82), if light { 0.70 } else { 0.96 })
        }
        None => {
            // No artwork to sample: a plain white equalizer (near-black on the
            // light theme so the bars stay visible).
            let base = if light {
                Color::rgb(0x111114)
            } else {
                Color::rgb(0xFFFFFF)
            };
            base.to_hsv()
        }
    };
}

fn visible_hit(
    app: &mut App,
    interactive: bool,
    view_y: f32,
    view_h: f32,
    hit: Hit,
    rect: Rect4,
) {
    if interactive && rect.y >= view_y - 0.5 && rect.y + rect.h <= view_y + view_h + 0.5 {
        app.hits.push((hit, rect));
    }
}

/// Small uppercase section label with an accent bar, used by settings.
fn settings_header(r: &mut Renderer, p: &Pal, text: &str, x: f32, y: f32, w: f32, a: f32) {
    r.fill_rrect(x, y + 1.5, 2.5, 11.0, 1.2, accent_color().mul_a(0.9 * a));
    r.text_cy(
        text,
        x + 9.0,
        y + 8.0,
        w - 9.0,
        8.8,
        700,
        Align::Left,
        p.dim.mul_a(0.95 * a),
    );
}

fn divider(r: &mut Renderer, p: &Pal, x: f32, y: f32, w: f32, a: f32) {
    r.fill_rect(x, y, w, 1.0, p.ov(0.06).mul_a(a));
}

fn small_button(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    hit: Hit,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    let hover = app.hover == Some(hit);
    r.fill_rrect(
        x,
        y,
        w,
        h,
        h / 2.0,
        p.ov(if hover { 0.14 } else { 0.085 }).mul_a(a),
    );
    r.stroke_rrect(
        x + 0.5,
        y + 0.5,
        w - 1.0,
        h - 1.0,
        h / 2.0,
        1.0,
        p.ov(if hover { 0.10 } else { 0.05 }).mul_a(a),
        false,
    );
    r.text_cy(
        label,
        x,
        y + h / 2.0,
        w,
        10.2,
        650,
        Align::Center,
        p.text.mul_a(a),
    );
    visible_hit(app, interactive, view_y, view_h, hit, Rect4::new(x, y, w, h));
}

fn segmented(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    options: &[(&str, bool, Hit)],
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    let n = options.len() as f32;
    let gap = 2.0;
    let seg_w = (w - gap * 2.0 - (n - 1.0) * gap) / n;
    r.fill_rrect(x, y, w, h, h / 2.0, p.ov(0.065).mul_a(a));
    r.stroke_rrect(
        x + 0.5,
        y + 0.5,
        w - 1.0,
        h - 1.0,
        h / 2.0,
        1.0,
        p.ov(0.055).mul_a(a),
        false,
    );
    for (i, (label, active, hit)) in options.iter().enumerate() {
        let sx = x + gap + i as f32 * (seg_w + gap);
        if *active {
            r.fill_rrect(
                sx,
                y + gap,
                seg_w,
                h - gap * 2.0,
                (h - gap * 2.0) / 2.0,
                p.ov(0.20).mul_a(a),
            );
            r.fill_rrect(
                sx + 3.0,
                y + gap + 2.0,
                seg_w - 6.0,
                (h - gap * 2.0) / 2.0 - 1.0,
                ((h - gap * 2.0) / 2.0 - 1.0) / 2.0,
                p.ov(0.06).mul_a(a),
            );
        } else if app.hover == Some(*hit) {
            r.fill_rrect(
                sx,
                y + gap,
                seg_w,
                h - gap * 2.0,
                (h - gap * 2.0) / 2.0,
                p.ov(0.06).mul_a(a),
            );
        }
        r.text_cy(
            label,
            sx,
            y + h / 2.0,
            seg_w,
            9.8,
            650,
            Align::Center,
            if *active {
                p.text.mul_a(a)
            } else {
                p.muted.mul_a(a)
            },
        );
        visible_hit(app, interactive, view_y, view_h, *hit, Rect4::new(sx, y, seg_w, h));
    }
}

fn toggle_switch(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    tx: f32,
    ty: f32,
    on: bool,
    hit: Hit,
    a: f32,
) {
    let t = app.toggle_anim(hit, on);
    r.fill_rrect(tx, ty, 38.0, 21.0, 10.5, p.ov(0.15).mul_a(a));
    if t > 0.001 {
        r.fill_rrect(tx, ty, 38.0, 21.0, 10.5, C_GREEN.mul_a(a * t));
    }
    let kx = tx + 10.5 + 17.0 * t;
    r.fill_circle(kx, ty + 10.5, 8.5, Color::WHITE.mul_a(a));
}

fn toggle_row(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    on: bool,
    hit: Hit,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    let h = 32.0;
    let hover = app.hover == Some(hit);
    r.fill_rrect(
        x,
        y,
        w,
        h,
        11.0,
        p.ov(if hover { 0.07 } else { 0.045 }).mul_a(a),
    );
    r.text_cy(
        label,
        x + 12.0,
        y + h / 2.0,
        w - 70.0,
        11.6,
        600,
        Align::Left,
        p.text.mul_a(a),
    );
    let tx = x + w - 12.0 - 38.0;
    let ty = y + (h - 21.0) / 2.0;
    toggle_switch(r, app, p, tx, ty, on, hit, a);
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        hit,
        Rect4::new(tx - 8.0, y, 54.0, h),
    );
}

fn toggle_row_desc(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    desc: &str,
    on: bool,
    hit: Hit,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    let h = 46.0;
    let hover = app.hover == Some(hit);
    r.fill_rrect(
        x,
        y,
        w,
        h - 2.0,
        12.0,
        p.ov(if hover { 0.07 } else { 0.045 }).mul_a(a),
    );
    r.text_cy(
        label,
        x + 12.0,
        y + 12.0,
        w - 74.0,
        11.4,
        650,
        Align::Left,
        p.text.mul_a(a),
    );
    r.text_cy(
        desc,
        x + 12.0,
        y + 28.0,
        w - 74.0,
        8.8,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    let tx = x + w - 12.0 - 38.0;
    let ty = y + (h - 21.0) / 2.0;
    toggle_switch(r, app, p, tx, ty, on, hit, a);
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        hit,
        Rect4::new(x, y, w, h),
    );
}

/// Toggle chips for the nine island tabs, three per row. Enabled chips are
/// tinted with the accent; disabled ones fade out but stay clickable.
fn tab_toggle_grid(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    const COLS: usize = 3;
    let gap = 8.0;
    let chip_w = (w - gap * (COLS as f32 - 1.0)) / COLS as f32;
    let chip_h = 30.0;
    for (i, tab) in Tab::TABS.iter().enumerate() {
        let cx = x + (i % COLS) as f32 * (chip_w + gap);
        let cy = y + (i / COLS) as f32 * (chip_h + gap);
        let hit = Hit::ToggleTab(*tab);
        let hover = app.hover == Some(hit);
        let on = app.tab_visible(*tab);
        let (fill, edge, ink) = if on {
            (
                accent_color().with_a((if hover { 0.24 } else { 0.16 }) * a),
                accent_color().with_a(0.40 * a),
                p.text.mul_a(a),
            )
        } else {
            (
                p.ov(if hover { 0.075 } else { 0.045 }).mul_a(a),
                p.ov(0.10).mul_a(a),
                p.muted.mul_a(0.85 * a),
            )
        };
        r.fill_rrect(cx, cy, chip_w, chip_h, 10.0, fill);
        r.stroke_rrect(
            cx + 0.5,
            cy + 0.5,
            chip_w - 1.0,
            chip_h - 1.0,
            9.5,
            1.0,
            edge,
            false,
        );
        let icon_col = if on {
            accent_color().mul_a(a)
        } else {
            ink
        };
        let discord_op = (if on { 0.95 } else { 0.5 }) * a;
        tab_glyph(
            r,
            *tab,
            cx + 17.0,
            cy + chip_h / 2.0,
            13.0,
            icon_col,
            p.light,
            discord_op,
        );
        r.text_cy(
            tab_label(*tab),
            cx + 30.0,
            cy + chip_h / 2.0,
            chip_w - 36.0,
            10.2,
            650,
            Align::Left,
            ink,
        );
        visible_hit(
            app,
            interactive,
            view_y,
            view_h,
            hit,
            Rect4::new(cx, cy, chip_w, chip_h),
        );
    }
}

fn delay_row(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    desc: &str,
    value: u32,
    max: u32,
    hit: Hit,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    let hover = app.hover == Some(hit);
    r.fill_rrect(
        x,
        y,
        w,
        54.0,
        12.0,
        p.ov(if hover { 0.065 } else { 0.045 }).mul_a(a),
    );
    r.text_cy(
        label,
        x + 12.0,
        y + 12.0,
        w - 96.0,
        11.4,
        650,
        Align::Left,
        p.text.mul_a(a),
    );
    let val = format!("{} мс", value);
    r.text_cy(
        &val,
        x + w - 78.0,
        y + 12.0,
        66.0,
        9.8,
        650,
        Align::Right,
        p.muted.mul_a(a),
    );
    r.text_cy(
        desc,
        x + 12.0,
        y + 27.0,
        w - 24.0,
        8.6,
        500,
        Align::Left,
        p.dim.mul_a(a),
    );
    let tx = x + 12.0;
    let tw = w - 24.0;
    let ty = y + 43.0;
    let f = (value as f32 / max.max(1) as f32).clamp(0.0, 1.0);
    r.fill_rrect(tx, ty, tw, 3.5, 1.8, p.ov(0.13).mul_a(a));
    r.fill_rrect(tx, ty, tw * f, 3.5, 1.8, accent_color().mul_a(a));
    r.fill_circle(tx + tw * f, ty + 1.75, 7.0, accent_color().mul_a(a));
    r.fill_circle(tx + tw * f, ty + 1.75, 2.8, Color::WHITE.mul_a(a));
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        hit,
        Rect4::new(tx, ty - 9.0, tw, 22.0),
    );
}

fn scale_row(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    desc: &str,
    value: u32,
    min: u32,
    max: u32,
    hit: Hit,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    r.fill_rrect(x, y, w, 54.0, 12.0, p.ov(0.045).mul_a(a));
    r.text_cy(
        label,
        x + 12.0,
        y + 12.0,
        w - 96.0,
        11.4,
        650,
        Align::Left,
        p.text.mul_a(a),
    );
    let val = format!("{} %", value);
    r.text_cy(
        &val,
        x + w - 78.0,
        y + 12.0,
        66.0,
        9.8,
        650,
        Align::Right,
        p.muted.mul_a(a),
    );
    r.text_cy(
        desc,
        x + 12.0,
        y + 27.0,
        w - 24.0,
        8.6,
        500,
        Align::Left,
        p.dim.mul_a(a),
    );
    let tx = x + 12.0;
    let tw = w - 24.0;
    let ty = y + 43.0;
    let span = max.saturating_sub(min).max(1) as f32;
    let f = ((value.saturating_sub(min)) as f32 / span).clamp(0.0, 1.0);
    r.fill_rrect(tx, ty, tw, 3.5, 1.8, p.ov(0.13).mul_a(a));
    r.fill_rrect(tx, ty, tw * f, 3.5, 1.8, accent_color().mul_a(a));
    r.fill_circle(tx + tw * f, ty + 1.75, 7.0, accent_color().mul_a(a));
    r.fill_circle(tx + tw * f, ty + 1.75, 2.8, Color::WHITE.mul_a(a));
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        hit,
        Rect4::new(tx, ty - 9.0, tw, 22.0),
    );
}

#[allow(clippy::too_many_arguments)]
fn slider_row(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    desc: &str,
    value: u32,
    min: u32,
    max: u32,
    hit: Hit,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    r.fill_rrect(x, y, w, 54.0, 12.0, p.ov(0.045).mul_a(a));
    r.text_cy(
        label,
        x + 12.0,
        y + 12.0,
        w - 96.0,
        11.4,
        650,
        Align::Left,
        p.text.mul_a(a),
    );
    let val = format!("{}%", value);
    r.text_cy(
        &val,
        x + w - 78.0,
        y + 12.0,
        66.0,
        9.8,
        650,
        Align::Right,
        p.muted.mul_a(a),
    );
    r.text_cy(
        desc,
        x + 12.0,
        y + 27.0,
        w - 24.0,
        8.6,
        500,
        Align::Left,
        p.dim.mul_a(a),
    );
    let tx = x + 12.0;
    let tw = w - 24.0;
    let ty = y + 43.0;
    let span = max.saturating_sub(min).max(1) as f32;
    let f = ((value.saturating_sub(min)) as f32 / span).clamp(0.0, 1.0);
    r.fill_rrect(tx, ty, tw, 3.5, 1.8, p.ov(0.13).mul_a(a));
    r.fill_rrect(tx, ty, tw * f, 3.5, 1.8, accent_color().mul_a(a));
    r.fill_circle(tx + tw * f, ty + 1.75, 7.0, accent_color().mul_a(a));
    r.fill_circle(tx + tw * f, ty + 1.75, 2.8, Color::WHITE.mul_a(a));
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        hit,
        Rect4::new(tx, ty - 9.0, tw, 22.0),
    );
}

/// Scrollbar that can be grabbed with the mouse. Records its track and thumb
/// size for `App::drag_scroll`, brightens while hovered/dragged and registers a
/// wide hit strip so the 3 px thumb is easy to catch.
#[allow(clippy::too_many_arguments)]
fn scrollbar_drag(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    area: crate::app::ScrollArea,
    x: f32,
    y: f32,
    h: f32,
    scroll: f32,
    max: f32,
    a: f32,
    interactive: bool,
) {
    app.scroll_geoms[area.idx()] = None;
    if max <= 0.5 || h <= 1.0 {
        return;
    }
    let thumb = scrollbar_thumb_height(h, max);
    let t = (scroll / max).clamp(0.0, 1.0);
    let ty = y + (h - thumb) * t;
    let hit = Hit::Scrollbar(area);
    let hot = app.hover == Some(hit) || app.scroll_drag == Some(area);
    r.fill_rrect(x, y, 3.0, h, 1.5, p.ov(0.08).mul_a(a));
    r.fill_rrect(
        x,
        ty,
        3.0,
        thumb,
        1.5,
        p.ov(if hot { 0.48 } else { 0.30 }).mul_a(a),
    );
    app.scroll_geoms[area.idx()] = Some((Rect4::new(x, y, 3.0, h), thumb));
    if interactive {
        app.hits.push((hit, Rect4::new(x - 5.0, y, 14.0, h)));
    }
}

/// Fit the collapsed notification capsule to its content so the text does not
/// sit inside a wide black pill with big empty margins.
fn toast_width(r: &mut Renderer, app: &App) -> f32 {
    if app.toast_text.is_empty() {
        return app.toast_w;
    }
    if app.toast_kind == ToastKind::Download {
        let text = r
            .text_width(&app.toast_text, 12.4, 700)
            .max(r.text_width(&app.toast_sub, 9.8, 500));
        return (10.0 + 30.0 + 8.0 + text + 8.0 + 26.0 + 6.0).clamp(230.0, 360.0);
    }
    let (icon, gap, right) = if app.toast_sub.is_empty() {
        (16.0, 10.0, 16.0)
    } else {
        (31.0, 10.0, 16.0)
    };
    let text = if app.toast_sub.is_empty() {
        r.text_width(&app.toast_text, 13.0, 700)
    } else {
        r.text_width(&app.toast_text, 12.6, 700)
            .max(r.text_width(&app.toast_sub, 10.6, 500))
    };
    // A little slack, otherwise DWrite trims a character right at the edge.
    (14.0 + icon + gap + text + right + 6.0).clamp(TOAST_MIN_W, TOAST_MAX_W)
}

/// Opacity of the island body during the greeting. The text and the glass use
/// the same curve so the material does not pop in before the copy.
pub fn appear_alpha(app: &App) -> f32 {
    if app.welcome_active {
        ease_out_cubic((app.welcome_t / 0.70).clamp(0.0, 1.0))
    } else {
        1.0
    }
}

pub fn draw(r: &mut Renderer, app: &mut App) {
    app.hits.clear();
    app.mixer_sliders.clear();
    sync_eq_color(r, app);
    if app.toast_until.is_some() || app.toast_a > 0.001 {
        app.toast_w = toast_width(r, app);
    }
    let p = palette(app);
    // Accent is global for the duration of this frame, so deeply nested paint
    // helpers do not need `App` threaded through them.
    ACCENT_HEX.store(readable_accent(app.settings.accent_color, p.light), Ordering::Relaxed);
    let (px, py, pw, ph, rad) = app.panel_geom();
    // Corner radius at the top blends between the capsule radius and a square
    // notch, so switching shapes is a smooth morph rather than a jump.
    let top_r = rad * (1.0 - app.shape_t.clamp(0.0, 1.0));
    let body = if app.skin_t > 0.001 {
        liquid_path(r, app, px, py, pw, ph, rad)
    } else {
        None
    };

    // The greeting is the very first thing the app shows, so the whole island
    // fades in from fully transparent instead of popping onto the desktop.
    let appear = appear_alpha(app);

    // soft shadow (widens together with the mixer card)
    let mix_ext = app.mixer_extra() * app.t.clamp(0.0, 1.0);
    let shadow_w = pw + mix_ext;
    for i in (1..=11).rev() {
        let g = i as f32 * 1.25;
        r.fill_rrect(
            px - g,
            py - g + 3.5,
            shadow_w + g * 2.0,
            ph + g * 2.0,
            rad + g,
            Color::rgba(0x000000, 0.026 * appear),
        );
    }
    if let Some(g) = &body {
        // A soft halo instead of a hard drop shadow, so the deformed edge keeps
        // the same depth as the capsule theme.
        r.stroke_path(g, 9.0, Color::rgba(0x000000, 0.030 * appear));
        r.stroke_path(g, 4.0, Color::rgba(0x000000, 0.045 * appear));
    }

    // Only the island body gets translucent; text and controls stay opaque so
    // the interface remains readable at any opacity.
    let opacity = app.settings.opacity.clamp(40, 100) as f32 / 100.0;
    let solid_a = appear * opacity;
    // Liquid glass: the renderer holds a live, pre-composed material that
    // covers the body and the mixer card in one piece.
    let glass_on = app.settings.skin == IslandSkin::Glass;
    let glass_drawn = glass_on && body.is_none() && r.draw_glass(px, py, pw + mix_ext, ph);
    if let Some(g) = &body {
        r.fill_path(g, p.panel.mul_a(solid_a));
        // Wet-looking rim light around the jelly.
        r.stroke_path(g, 1.0, p.ov(0.055).mul_a(solid_a));
    } else if !glass_drawn {
        r.fill_rrect_corners(px, py, pw, ph, top_r, top_r, rad, rad, p.panel.mul_a(solid_a));
    }

    // Mixer card: the island visually stretches to the right instead of
    // opening a separate window. The overlay is the same colour, so the
    // player keeps its rounded left edge and the join is invisible.
    let mixer_ext = app.mixer_extra() * app.t.clamp(0.0, 1.0);
    if mixer_ext > 0.5 && !glass_drawn {
        r.fill_rrect_corners(
            px + pw - 30.0,
            py,
            mixer_ext + 30.0,
            ph,
            0.0,
            rad,
            rad,
            0.0,
            p.panel.mul_a(solid_a),
        );
    }
    let e = app.t.clamp(0.0, 1.0);
    let mut collapsed_a =
        ((1.0 - e * 1.6).clamp(0.0, 1.0)) * (1.0 - app.toast_a.clamp(0.0, 1.0));
    if app.welcome_active {
        // The normal clock/icons/equalizer fade in only after the welcome
        // message has had its moment.
        collapsed_a *= welcome_reveal(app.welcome_t);
    }
    if collapsed_a > 0.01 {
        draw_pill(r, app, px, py, pw, ph, collapsed_a);
    }
    if !app.welcome_active && app.toast_a > 0.01 {
        draw_toast(r, app, px, py, pw, ph, app.toast_a.clamp(0.0, 1.0));
    }

    let ca = app.c.clamp(0.0, 1.0);
    if ca > 0.01 {
        r.push_rrect_corners_clip(px, py, pw, ph, top_r, top_r, rad, rad, 1.0);
        draw_expanded(r, app, px, py, pw, ph, ca);
        if app.settings.new_year_snow && !app.welcome_active {
            draw_snow(r, app, &p, px, py, pw, ph, ca);
        }
        r.pop_round_clip();
    }
    // The lights sit outside the body, so they are drawn after the clipped
    // content and before the mixer, which should cover them when it slides out.
    let festive = if app.welcome_active {
        let t = ((app.welcome_t - 2.75) / 0.75).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    } else {
        1.0
    };
    if app.settings.new_year_garland && festive > 0.01 {
        draw_garland(r, &p, px, py, pw, ph, rad, top_r, appear * festive);
    }
    if app.mixer_t > 0.005 && app.t > 0.25 && !app.welcome_active {
        draw_mixer(r, app, px, py, pw, ph, rad, ca * app.mixer_t.clamp(0.0, 1.0));
    }

    if app.welcome_active {
        draw_welcome_text(r, app, px, py, pw, ph, rad);
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// 0 while the welcome text owns the island, 1 once the regular collapsed
/// content has fully taken over.
fn welcome_reveal(t: f32) -> f32 {
    // Wait until the greeting has fully faded before the normal content
    // starts appearing, so the two never overlap in the same pill.
    ease_in_out(((t - 2.80) / 0.70).clamp(0.0, 1.0))
}

/// First-run greeting drawn directly on the island body: plain white text,
/// then a crossfade into the normal clock/media content.
fn draw_welcome_text(
    r: &mut Renderer,
    app: &App,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    rad: f32,
) {
    let t = app.welcome_t.max(0.0);
    let intro = ease_out_cubic((t / 0.70).clamp(0.0, 1.0));
    let leave = ease_in_out(((t - 2.25) / 0.55).clamp(0.0, 1.0));
    // Tie the text to the island fade so the words never float above a
    // half-transparent capsule.
    let a = intro * (1.0 - leave);
    if a <= 0.005 {
        return;
    }
    let name = if app.settings.nickname.trim().is_empty() {
        "User"
    } else {
        app.settings.nickname.trim()
    };
    let line = format!("Welcome, {name}");
    let p = palette(app);
    let size = (20.5 + 1.2 * intro) * (1.0 - 0.04 * leave);
    let slide = (1.0 - intro) * 4.0;
    let top_r = rad * (1.0 - app.shape_t.clamp(0.0, 1.0));
    r.push_rrect_corners_clip(px, py, pw, ph, top_r, top_r, rad, rad, 1.0);
    r.text_cy(
        &line,
        px + 16.0,
        py + ph / 2.0 - slide,
        pw - 32.0,
        size,
        600,
        Align::Center,
        p.text.mul_a(a),
    );
    r.pop_round_clip();
}

/// One point on the rounded-rectangle outline, with its outward normal. The
/// top corners take `rt` and the bottom ones `rb`, which lets the jelly follow
/// the notch shape (square top) as well as the capsule.
#[allow(clippy::too_many_arguments)]
fn liquid_segment(
    k: usize,
    t: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rt: f32,
    rb: f32,
) -> (f32, f32, f32, f32) {
    use std::f32::consts::{FRAC_PI_2, PI};
    let ew_t = (w - 2.0 * rt).max(0.0);
    let ew_b = (w - 2.0 * rb).max(0.0);
    let eh = (h - rt - rb).max(0.0);
    match k {
        0 => (x + rt + ew_t * t, y, 0.0, -1.0),
        1 => {
            let a = -FRAC_PI_2 + FRAC_PI_2 * t;
            let cx = x + w - rt;
            let cy = y + rt;
            (cx + rt * a.cos(), cy + rt * a.sin(), a.cos(), a.sin())
        }
        2 => (x + w, y + rt + eh * t, 1.0, 0.0),
        3 => {
            let a = FRAC_PI_2 * t;
            let cx = x + w - rb;
            let cy = y + h - rb;
            (cx + rb * a.cos(), cy + rb * a.sin(), a.cos(), a.sin())
        }
        4 => (x + w - rb - ew_b * t, y + h, 0.0, 1.0),
        5 => {
            let a = FRAC_PI_2 + FRAC_PI_2 * t;
            let cx = x + rb;
            let cy = y + h - rb;
            (cx + rb * a.cos(), cy + rb * a.sin(), a.cos(), a.sin())
        }
        6 => (x, y + h - rb - eh * t, -1.0, 0.0),
        _ => {
            let a = PI + FRAC_PI_2 * t;
            let cx = x + rt;
            let cy = y + rt;
            (cx + rt * a.cos(), cy + rt * a.sin(), a.cos(), a.sin())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn liquid_point_at(
    mut s: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rt: f32,
    rb: f32,
) -> (f32, f32, f32, f32) {
    use std::f32::consts::FRAC_PI_2;
    let ew_t = (w - 2.0 * rt).max(0.0);
    let ew_b = (w - 2.0 * rb).max(0.0);
    let eh = (h - rt - rb).max(0.0);
    let lens = [
        ew_t,
        FRAC_PI_2 * rt,
        eh,
        FRAC_PI_2 * rb,
        ew_b,
        FRAC_PI_2 * rb,
        eh,
        FRAC_PI_2 * rt,
    ];
    for (k, len) in lens.iter().copied().enumerate() {
        if s <= len || k == 7 {
            let t = if len > 0.0001 {
                (s / len).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return liquid_segment(k, t, x, y, w, h, rt, rb);
        }
        s -= len;
    }
    (x, y, 0.0, -1.0)
}

/// Build the whole jelly outline: a rounded rectangle whose boundary ripples,
/// leans toward the pointer, dents on presses and springs back. Sampled points
/// are connected with a closed Catmull-Rom spline, so the silhouette stays
/// smooth at any amplitude.
fn liquid_path(
    r: &Renderer,
    app: &App,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    rad: f32,
) -> Option<ID2D1PathGeometry> {
    use std::f32::consts::{PI, TAU};
    let rb = rad.min(pw * 0.5).min(ph * 0.5).max(0.0);
    // The top corners morph with the notch; the bottom stays round.
    let rt = rb * (1.0 - app.shape_t.clamp(0.0, 1.0));
    let eh = (ph - rt - rb).max(0.0);
    let total = (pw - 2.0 * rt).max(0.0)
        + (pw - 2.0 * rb).max(0.0)
        + 2.0 * eh
        + PI * rt
        + PI * rb;
    if total <= 2.0 || pw <= 2.0 || ph <= 2.0 {
        return None;
    }

    const N: usize = 84;
    let mut base = Vec::with_capacity(N);
    let step = total / N as f32;
    let mut s = 0.0;
    for _ in 0..N {
        base.push(liquid_point_at(s, px, py, pw, ph, rt, rb));
        s += step;
    }

    let l = &app.liquid;
    // 0 while the skin is static, 1 when fully liquid. All deformation is
    // scaled by this so picking the liquid skin visibly melts the island.
    let jelly = app.skin_t.clamp(0.0, 1.0);
    let nearest = app.pointer.map(|(mx, my)| {
        let mut best = 0usize;
        let mut best_d = f32::MAX;
        for (i, (bx, by, _, _)) in base.iter().enumerate() {
            let d = (bx - mx) * (bx - mx) + (by - my) * (by - my);
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        best
    });

    let hscale = (ph / 110.0).sqrt().clamp(0.62, 1.25);
    let amp = l.energy.clamp(0.0, 1.4) * hscale * 3.2 * jelly;
    let cx = px + pw * 0.5;
    let cy = py + ph * 0.5;
    let sx = 1.0 + l.squash * jelly;
    let sy = (1.0 - l.squash * 0.75 * jelly).max(0.90);

    let mut out = Vec::with_capacity(N);
    for (i, (bx, by, nx, ny)) in base.iter().copied().enumerate() {
        let th = i as f32 / N as f32 * TAU;
        let ripple = amp
            * (0.95 * (l.phase * 2.3 + th * 2.0 + 0.7).sin()
                + 0.55 * (l.phase * 1.7 - th * 3.0 + 2.1).sin()
                + 0.32 * (l.phase * 3.1 + th * 5.0).sin());
        let local = match nearest {
            Some(near) => {
                let d = ((i as f32 - near as f32) / N as f32).rem_euclid(1.0);
                let d = if d > 0.5 { d - 1.0 } else { d };
                let g = (-(d * d) / (2.0 * 0.085 * 0.085)).exp();
                // Squeeze: dent under the finger, bulge on the far side, so the
                // body reads as displacing its volume instead of just denting.
                let rd = (d + 0.5).rem_euclid(1.0);
                let rd = if rd > 0.5 { rd - 1.0 } else { rd };
                let ga = (-(rd * rd) / (2.0 * 0.16 * 0.16)).exp();
                g * (l.pull * 3.2 - l.poke * 6.0) * hscale + ga * l.poke * 2.2 * hscale
            }
            None => 0.0,
        };
        let off = ripple + local * jelly;
        let mut x = bx + nx * off;
        let mut y = by + ny * off;
        x += (y - cy) * l.tilt * jelly;
        // Taller and thinner while the island is being pulled open, flatter
        // while it closes; the width gives way to keep the area stable.
        let st = l.stretch.clamp(-0.08, 0.08) * jelly;
        x = cx + (x - cx) * sx * (1.0 - st * 0.55);
        y = cy + (y - cy) * sy * (1.0 + st);
        x += l.lean_x * jelly;
        y += l.lean_y * jelly;
        // A notched island is glued to the top screen edge: pin the points that
        // sit on that edge so tugging the jelly never opens a slit above it.
        let notch = app.shape_t.clamp(0.0, 1.0);
        if notch > 0.001 && ny < -0.99 {
            y = lerp(y, py, notch);
        }
        out.push((x, y));
    }

    r.path(|p| {
        p.m(out[0].0, out[0].1);
        for i in 0..N {
            let p0 = out[(i + N - 1) % N];
            let p1 = out[i];
            let p2 = out[(i + 1) % N];
            let p3 = out[(i + 2) % N];
            p.c(
                p1.0 + (p2.0 - p0.0) / 6.0,
                p1.1 + (p2.1 - p0.1) / 6.0,
                p2.0 - (p3.0 - p1.0) / 6.0,
                p2.1 - (p3.1 - p1.1) / 6.0,
                p2.0,
                p2.1,
            );
        }
        p.close();
    })
    .ok()
}

fn draw_equalizer(r: &mut Renderer, app: &App, cx: f32, cy: f32, a: f32) {
    let accent = Color::from_hsv(app.eq_h, app.eq_s, app.eq_v);
    let bx = cx - EQ_W / 2.0;
    for i in 0..EQ_BARS {
        let h = app.eq[i].clamp(2.4, EQ_MAX_H);
        r.fill_rrect(
            bx + i as f32 * (EQ_BW + EQ_GAP),
            cy - h / 2.0,
            EQ_BW,
            h,
            EQ_BW / 2.0,
            accent.mul_a(a),
        );
    }
}

fn mic_group_w(app: &App) -> f32 {
    if !app.show_privacy_dots() {
        return 0.0;
    }
    let dots = app.privacy.0 as i32 + app.privacy.1 as i32;
    13.2 * dots as f32
}

/// Draw green camera dot and orange microphone dot as one right-aligned group.
/// `right` is the group's right edge. The microphone app name is not shown in
/// the collapsed capsule; it lives in the expanded header instead.
fn draw_mic_group(r: &mut Renderer, app: &App, right: f32, cy: f32, a: f32) {
    if !app.show_privacy_dots() {
        return;
    }
    let mut x = right;
    let draw_dot = |r: &mut Renderer, x: f32, c: Color| {
        r.fill_circle(x, cy, 6.6, c.with_a(0.18 * a));
        r.fill_circle(x, cy, 4.1, c.mul_a(a));
    };
    if app.privacy.0 {
        draw_dot(r, x - 6.6, C_ORANGE);
        x -= 13.2;
    }
    if app.privacy.1 {
        draw_dot(r, x - 6.6, C_GREEN);
    }
}

/// The expanded header has room for the microphone owner: an orange dot plus
/// the app name, right-aligned to `right` (just left of the VPN badge). The
/// label never pushes past `min_left` (the last tab icon), it is truncated.
fn draw_mic_app_tag(
    r: &mut Renderer,
    app: &App,
    right: f32,
    min_left: f32,
    cy: f32,
    a: f32,
) {
    if !app.privacy.0 {
        return;
    }
    let Some(name) = app.mic_app.as_deref() else {
        return;
    };
    let dot_x = right - 3.6;
    let text_right = dot_x - 9.0;
    let max_w = (text_right - min_left).clamp(16.0, 76.0);
    let mut label = String::new();
    let mut w = 0.0;
    for c in name.chars() {
        if w + 6.0 > max_w {
            break;
        }
        label.push(c);
        w += 6.0;
    }
    if label.is_empty() {
        return;
    }
    r.text_cy(
        &label,
        text_right - w,
        cy,
        w + 3.0,
        9.2,
        700,
        Align::Right,
        C_ORANGE.mul_a(0.95 * a),
    );
    r.fill_circle(dot_x, cy, 5.2, C_ORANGE.with_a(0.18 * a));
    r.fill_circle(dot_x, cy, 3.6, C_ORANGE.mul_a(a));
}

fn draw_pill(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32) {
    let p = palette(app);
    let cy = py + ph / 2.0;
    let media = app.media_active();
    let show_clock = app.settings.clock_in_island;

    if media {
        let size = 23.0;
        let x = px + 6.0;
        let y = cy - size / 2.0;
        r.ensure_cover(&app.snap.thumb_key, app.snap.thumb.as_deref());
        if r.cover_bitmap().is_some() {
            r.draw_cover(x, y, size, 7.0, a);
        } else {
            r.fill_rrect(x, y, size, size, 7.0, p.ov(0.12).mul_a(a));
            r.icon_music(x + size / 2.0, y + size / 2.0, 11.0, p.text.mul_a(0.7 * a));
        }
        if !show_clock {
            draw_equalizer(r, app, px + pw * 0.53, cy, a);
        }
    }

    if show_clock {
        let clock = app.clock_text();
        r.text_cy(
            &clock,
            px,
            cy,
            pw,
            13.2,
            700,
            Align::Center,
            p.text.mul_a(a),
        );
    }

    if media {
        if show_clock {
            // The equalizer takes the right edge; the privacy group sits to its
            // left and the clock stays in the middle of the island.
            let eq_cx = px + pw - 12.0 - EQ_W / 2.0;
            draw_equalizer(r, app, eq_cx, cy, a);
            let group_right = px + pw - 12.0 - EQ_W - 10.0;
            draw_mic_group(r, app, group_right, cy, a);
        } else {
            draw_mic_group(r, app, px + pw - 12.0, cy, a);
        }
        return;
    }

    let battery = if app.settings.battery_in_island {
        app.battery
    } else {
        None
    };
    if show_clock {
        // Clock stays in the middle; the battery sits on the left edge so it
        // never collides with the time, and privacy group keeps the right edge.
        if let Some(b) = battery {
            draw_battery(r, px + 12.0, cy, b, p.text.mul_a(a), a);
        }
        draw_mic_group(r, app, px + pw - 12.0, cy, a);
        return;
    }

    if let Some(b) = battery {
        draw_battery(r, px + 14.0, cy, b, p.text.mul_a(a), a);
        draw_mic_group(r, app, px + pw - 12.0, cy, a);
        return;
    }

    let group = mic_group_w(app);
    if group > 0.0 {
        draw_mic_group(r, app, px + pw / 2.0 + group / 2.0, cy, a);
    }
}

/// Slow snowfall over the expanded page. Flakes are tiny and translucent, so
/// they read as snow on glass without fighting the content underneath.
fn draw_snow(r: &mut Renderer, app: &App, p: &Pal, px: f32, py: f32, pw: f32, ph: f32, a: f32) {
    // On the light theme a white flake is invisible and a grey-blue one reads
    // as dust, so the same colour is used at roughly half the strength: it
    // stays legible without looking like specks on the page.
    let (flake, tone) = if p.light {
        (Color::rgb(0x7C93B0), 0.52)
    } else {
        (Color::rgb(0xF5F9FF), 1.0)
    };
    for f in &app.snow {
        let x = px + f.x * pw;
        let y = py + f.y * ph;
        let alpha = f.alpha * tone * a;
        if alpha <= 0.01 {
            continue;
        }
        let rad = f.r;
        r.fill_circle(x, y, rad * 3.1, flake.with_a(alpha * 0.055));
        r.fill_circle(x, y, rad * 1.85, flake.with_a(alpha * 0.12));
        r.fill_circle(x, y, rad, flake.with_a(alpha));
    }
}

/// Coloured lights strung around the island, 2.6 px outside the body so the
/// bulbs glow against the desktop and the wire itself stays barely visible.
/// The top row fades out as the island becomes a notch: there is no room above
/// a notched island, so only the sides and bottom keep their lights.
fn draw_garland(
    r: &mut Renderer,
    p: &Pal,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    rad: f32,
    top_r: f32,
    a: f32,
) {
    const BULBS: [u32; 8] = [
        0xFF5A5F, 0xFFB454, 0xFFE66D, 0x5BE37D, 0x53C8FF, 0x8E8BFF, 0xD98BFF, 0xFF7CD9,
    ];
    let out = 2.6;
    let gx = px - out;
    let gy = py - out;
    let gw = pw + out * 2.0;
    let gh = ph + out * 2.0;
    let grb = (rad + out).min(gw * 0.5).min(gh * 0.5).max(0.0);
    let grt = (top_r + out).min(grb);
    let total = (gw - 2.0 * grt).max(0.0)
        + (gw - 2.0 * grb).max(0.0)
        + 2.0 * (gh - grt - grb).max(0.0)
        + std::f32::consts::PI * grt
        + std::f32::consts::PI * grb;
    if total <= 12.0 || gw <= 2.0 || gh <= 2.0 {
        return;
    }

    // Wire: thin, warm and low contrast. Only samples that are safely inside
    // the window become part of the path.
    let wire = if p.light {
        Color::rgba(0x7A6A5A, 0.30 * a)
    } else {
        Color::rgba(0xFFE7C2, 0.17 * a)
    };
    if let Ok(g) = r.path(|path| {
        let mut pen = false;
        let step = 2.4;
        let mut s = 0.0;
        while s < total {
            let (x, y, _, _) = liquid_point_at(s, gx, gy, gw, gh, grt, grb);
            if y >= 6.5 {
                if pen {
                    path.l(x, y);
                } else {
                    path.m(x, y);
                    pen = true;
                }
            } else {
                pen = false;
            }
            s += step;
        }
    }) {
        r.stroke_path(&g, 1.15, wire);
    }

    // Bulbs: spaced a little wider on tall pages so the string does not turn
    // into a solid band of light.
    let spacing = 29.0 + (ph * 0.012).min(9.0);
    let count = (total / spacing).floor().max(1.0) as usize;
    let step = total / count as f32;
    for i in 0..count {
        let d = (i as f32 + 0.5) * step;
        let (x, y, _, _) = liquid_point_at(d, gx, gy, gw, gh, grt, grb);
        let vis = {
            let t = ((y - 5.0) / 4.5).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        if vis <= 0.01 {
            continue;
        }
        let wobble = (i as f32 * 1.913).sin();
        let rad = 2.55 + wobble * 0.25;
        let hex = BULBS[i % BULBS.len()];
        // A soft halo plus a bright core: no animation, so the string never
        // blinks or strobes.
        r.fill_circle(x, y, rad * 3.8, Color::rgba(hex, 0.06 * vis * a));
        r.fill_circle(x, y, rad * 2.5, Color::rgba(hex, 0.14 * vis * a));
        r.fill_circle(x, y, rad * 1.55, Color::rgba(hex, 0.27 * vis * a));
        r.fill_circle(x, y, rad, Color::rgba(hex, 0.96 * vis * a));
        r.fill_circle(
            x - rad * 0.34,
            y - rad * 0.36,
            rad * 0.36,
            Color::WHITE.with_a(0.58 * vis * a),
        );
    }
}

fn draw_battery(
    r: &mut Renderer,
    x: f32,
    cy: f32,
    b: crate::system::BatteryStatus,
    c: Color,
    a: f32,
) {
    let w = 15.0;
    let h = 9.0;
    let col = if b.charging {
        C_GREEN.mul_a(a)
    } else if b.percent <= 15 {
        C_ORANGE.mul_a(a)
    } else {
        c
    };
    r.stroke_rrect(x, cy - h / 2.0, w, h, 2.5, 1.1, col, false);
    r.fill_rrect(x + w + 0.8, cy - 2.0, 1.8, 4.0, 0.9, col);
    let inner = (w - 4.0) * (b.percent as f32 / 100.0);
    if inner > 0.6 {
        r.fill_rrect(x + 2.0, cy - h / 2.0 + 2.0, inner, h - 4.0, 1.0, col);
    }
    let label = format!("{}%", b.percent);
    r.text_cy(
        &label,
        x + w + 5.0,
        cy,
        22.0,
        10.4,
        600,
        Align::Left,
        c,
    );
}

fn draw_toast(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32) {
    let p = palette(app);
    let cy = py + ph / 2.0;
    let left = px + 14.0;
    if app.toast_kind == ToastKind::Update {
        app.hits
            .push((Hit::UpdateToast, Rect4::new(px, py, pw, ph)));
    }
    if app.toast_kind == ToastKind::Download {
        draw_download_toast(r, app, &p, px, py, pw, ph, a);
        return;
    }
    if !app.toast_sub.is_empty() {
        // two-line alert (timer finished / AI reply ready)
        let ix = left + 15.5;
        let (icon_col, icon) = match app.toast_kind {
            crate::app::ToastKind::Check => (C_GREEN, 0),
            crate::app::ToastKind::Keyboard => (C_GREEN, 1),
            crate::app::ToastKind::Timer => (accent_color(), 2),
            crate::app::ToastKind::Download => (C_GREEN, 0),
            crate::app::ToastKind::Update => (accent_color(), 3),
        };
        r.fill_circle(ix, cy, 15.5, icon_col.with_a(0.16 * a));
        match icon {
            0 => r.icon_check(ix, cy, 15.0, icon_col.mul_a(a), 2.4),
            1 => r.icon_keyboard(ix, cy, 15.0, icon_col.mul_a(a)),
            2 => r.icon_timer(ix, cy, 15.0, icon_col.mul_a(a)),
            _ => r.icon_refresh(ix, cy, 15.0, icon_col.mul_a(a)),
        }
        let tx = left + 31.0 + 10.0;
        let tw = (px + pw - 16.0 - tx).max(10.0);
        r.text_cy(&app.toast_text, tx, cy - 8.0, tw, 12.6, 700, Align::Left, p.text.mul_a(a));
        r.text_cy(&app.toast_sub, tx, cy + 8.5, tw, 10.6, 500, Align::Left, p.muted.mul_a(a));
        return;
    }
    // Centre the icon + label as one group inside the fitted capsule. Without
    // this a short toast like "EN" sat against the left edge of the minimum
    // 120 px pill.
    let text_w = r.text_width(&app.toast_text, 13.0, 700);
    let group_w = 16.0 + 10.0 + text_w;
    let (icon_cx, tx, tw) = if group_w <= pw - 24.0 {
        let group_x = px + (pw - group_w) / 2.0;
        (group_x + 8.0, group_x + 26.0, text_w + 4.0)
    } else {
        let group_x = left;
        (
            group_x + 8.0,
            group_x + 26.0,
            (px + pw - 16.0 - (group_x + 26.0)).max(10.0),
        )
    };
    match app.toast_kind {
        crate::app::ToastKind::Check => {
            r.icon_check(icon_cx, cy, 16.0, C_GREEN.mul_a(a), 2.6);
        }
        crate::app::ToastKind::Keyboard => {
            r.icon_keyboard(icon_cx, cy, 16.0, C_GREEN.mul_a(a));
        }
        crate::app::ToastKind::Timer => {
            r.icon_timer(icon_cx, cy, 16.0, accent_color().mul_a(a));
        }
        crate::app::ToastKind::Download => {
            r.icon_folder(icon_cx, cy, 16.0, C_GREEN.mul_a(a));
        }
        crate::app::ToastKind::Update => {
            r.icon_refresh(icon_cx, cy, 16.0, accent_color().mul_a(a));
        }
    }
    r.text_cy(
        &app.toast_text,
        tx,
        cy,
        tw,
        13.0,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
}

/// "Загружено" card: neutral tile with the file's real shell icon, title and
/// name · size, plus an outline folder button that reveals the file.
fn draw_download_toast(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    a: f32,
) {
    let cy = py + ph / 2.0;
    let path = app.toast_path.clone().unwrap_or_default();
    let ext = std::path::Path::new(&path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    // Left tile with the Windows shell icon for this file type.
    let tile_x = px + 10.0;
    let tile_y = cy - 15.0;
    r.fill_rrect(tile_x, tile_y, 30.0, 30.0, 9.0, p.ov(0.10).mul_a(a));
    let key = format!("dl:{ext}");
    if !path.is_empty() && !r.process_icon_known(&key) {
        let icon = crate::system::file_icon(&path);
        r.load_process_icon(&key, icon);
    }
    if !path.is_empty() && r.has_process_icon(&key) {
        let inner = 21.0;
        r.draw_process_icon(&key, tile_x + 15.0 - inner / 2.0, cy - inner / 2.0, inner, a);
    } else {
        r.icon_file(tile_x + 15.0, cy, 16.0, p.text.mul_a(0.9 * a));
    }

    let folder_w = 26.0;
    let tx = tile_x + 38.0;
    let tw = (px + pw - 10.0 - folder_w - tx).max(28.0);
    r.text_cy(
        "Загружено",
        tx,
        cy - 6.5,
        tw,
        11.0,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    let sub = fit_text(r, &app.toast_sub, 9.2, 500, tw);
    r.text_cy(
        &sub,
        tx,
        cy + 8.5,
        tw,
        9.2,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );

    // Round outline folder button on the right.
    let bx = px + pw - 8.0 - folder_w;
    let hover = app.hover == Some(Hit::ToastOpenFolder);
    r.fill_circle(
        bx + folder_w / 2.0,
        cy,
        folder_w / 2.0,
        p.ov(if hover { 0.22 } else { 0.13 }).mul_a(a),
    );
    r.icon_folder_outline(
        bx + folder_w / 2.0,
        cy,
        14.0,
        p.text.mul_a(0.92 * a),
        1.6,
    );
    if !path.is_empty() {
        app.hits.push((
            Hit::ToastOpenFolder,
            Rect4::new(bx - 2.0, cy - 15.0, folder_w + 4.0, 30.0),
        ));
    }
}

/// Trim a line with an ellipsis so it never spills out of its capsule.
fn fit_text(r: &mut Renderer, text: &str, size: f32, weight: i32, max_w: f32) -> String {
    if r.text_width(text, size, weight) <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut trial = out.clone();
        trial.push(ch);
        trial.push('…');
        if r.text_width(&trial, size, weight) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// Icon for one island tab. The Discord mark is a bitmap, so it takes opacity
/// instead of a tint; every other tab is a vector glyph painted in `col`.
fn tab_glyph(
    r: &mut Renderer,
    tab: Tab,
    cx: f32,
    cy: f32,
    size: f32,
    col: Color,
    light: bool,
    discord_opacity: f32,
) {
    match tab {
        Tab::Music => r.icon_music(cx, cy, size, col),
        Tab::Timer => r.icon_timer(cx, cy, size, col),
        Tab::Clip => r.icon_clip(cx, cy, size, col, 1.65),
        Tab::Notes => r.icon_note(cx, cy, size, col),
        Tab::Files => r.icon_folder(cx, cy - 0.5, size, col),
        Tab::Weather => r.icon_weather(cx, cy, size, col),
        Tab::Chat => r.icon_chat(cx, cy, size, col),
        Tab::Discord => discord_logo(r, light, cx, cy, size * 0.85, discord_opacity),
        Tab::Metrics => r.icon_bars(cx, cy, size, col),
        Tab::Settings => r.icon_gear(cx, cy, size, col),
    }
}

/// Human label used by the tab toggles in Appearance.
fn tab_label(tab: Tab) -> &'static str {
    match tab {
        Tab::Music => "Музыка",
        Tab::Timer => "Таймер",
        Tab::Clip => "Буфер",
        Tab::Notes => "Заметки",
        Tab::Files => "Файлы",
        Tab::Metrics => "Система",
        Tab::Weather => "Погода",
        Tab::Chat => "Чат",
        Tab::Discord => "Discord",
        Tab::Settings => "Настройки",
    }
}

fn draw_expanded(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32) {
    let p = palette(app);
    let t = app.t;
    let interactive = app.expanded && t > 0.7;

    // ---- top icon bar -------------------------------------------------
    let cy_icons = py + 23.0;
    let tabs = app.visible_tabs();
    for (i, tab) in tabs.iter().enumerate() {
        let cx = px + 27.0 + i as f32 * 34.0;
        let active = app.tab == *tab;
        let hovered = app.hover == Some(Hit::Tab(*tab));
        if active {
            r.fill_circle(cx, cy_icons, 14.5, p.ov(0.11).mul_a(a));
        } else if hovered {
            r.fill_circle(cx, cy_icons, 14.5, p.ov(0.055).mul_a(a));
        }
        let col = if active {
            p.text.mul_a(a)
        } else {
            p.icon_dim.mul_a(a)
        };
        let discord_opacity = if active {
            0.96 * a
        } else if hovered {
            0.78 * a
        } else {
            0.60 * a
        };
        tab_glyph(
            r,
            *tab,
            cx,
            cy_icons,
            17.0,
            col,
            p.light,
            discord_opacity,
        );
        if *tab == Tab::Settings && app.update_available() {
            // A newer build exists: mark the gear so the update card is easy
            // to find even after the capsule notification is gone.
            r.fill_circle(cx + 12.5, cy_icons - 12.0, 3.4, accent_color().mul_a(a));
        }
        if interactive {
            app.hits.push((Hit::Tab(*tab), Rect4::new(cx - 16.0, cy_icons - 16.0, 32.0, 32.0)));
        }
    }
    // Active microphone owner sits just left of the VPN badge in the header.
    {
        let tag_right = if app.vpn_active {
            let code = app.vpn_country.as_deref().unwrap_or("VPN");
            let bw = if code.chars().count() <= 2 { 44.0 } else { 54.0 };
            px + pw - 50.0 - bw - 8.0
        } else {
            px + pw - 46.0
        };
        let last_tab = tabs.len().saturating_sub(1) as f32;
        let min_left = px + 27.0 + last_tab * 34.0 + 22.0;
        draw_mic_app_tag(r, app, tag_right, min_left, cy_icons, a);
    }
    // VPN country badge, tucked between the tab row and the gear.
    if app.vpn_active {
        let code = app.vpn_country.as_deref().unwrap_or("VPN");
        let bw = if code.chars().count() <= 2 { 44.0 } else { 54.0 };
        let bx = px + pw - 50.0 - bw;
        let by = cy_icons - 11.0;
        r.fill_rrect(bx, by, bw, 22.0, 11.0, C_GREEN.with_a(0.13 * a));
        r.stroke_rrect(
            bx + 0.5,
            by + 0.5,
            bw - 1.0,
            21.0,
            10.5,
            1.0,
            C_GREEN.with_a(0.22 * a),
            false,
        );
        r.icon_shield(bx + 11.0, cy_icons, 12.5, C_GREEN.mul_a(a));
        // Centre the code inside the space that remains to the right of the
        // shield, so two-letter codes and "VPN" both sit balanced.
        r.text_cy(
            code,
            bx + 18.0,
            cy_icons,
            bw - 22.0,
            9.4,
            800,
            Align::Center,
            C_GREEN.mul_a(a),
        );
    }

    // gear / settings
    {
        let cx = px + pw - 28.0;
        let active = app.tab == Tab::Settings;
        let hovered = app.hover == Some(Hit::Tab(Tab::Settings));
        if active {
            r.fill_circle(cx, cy_icons, 14.5, p.ov(0.11).mul_a(a));
        } else if hovered {
            r.fill_circle(cx, cy_icons, 14.5, p.ov(0.055).mul_a(a));
        }
        let col = if active {
            p.text.mul_a(a)
        } else {
            p.icon_dim.mul_a(a)
        };
        r.icon_gear(cx, cy_icons, 17.5, col);
        if interactive {
            app.hits.push((Hit::Tab(Tab::Settings), Rect4::new(cx - 16.0, cy_icons - 16.0, 32.0, 32.0)));
        }
    }

    // thin separator
    r.fill_rect(px + 16.0, py + 44.0, pw - 32.0, 1.0, p.ov(0.035).mul_a(a));

    match app.tab {
        Tab::Music => music_view(r, app, px, py, pw, ph, a, interactive),
        Tab::Timer => timer_view(r, app, px, py, pw, ph, a, interactive),
        Tab::Clip => clip_view(r, app, px, py, pw, ph, a, interactive),
        Tab::Notes => notes_view(r, app, px, py, pw, ph, a, interactive),
        Tab::Files => files_view(r, app, px, py, pw, ph, a, interactive),
        Tab::Metrics => metrics_view(r, app, px, py, pw, ph, a, interactive),
        Tab::Weather => weather_view(r, app, px, py, pw, ph, a, interactive),
        Tab::Chat => chat_view(r, app, px, py, pw, ph, a, interactive),
        Tab::Discord => discord_view(r, app, px, py, pw, ph, a, interactive),
        Tab::Settings => settings_view(r, app, px, py, pw, ph, a, interactive),
    }
}

/// Discord's own white mark, shipped as a compressed 263×200 PNG so the tab
/// and the hero card use the real logo instead of a hand-drawn approximation.
const DISCORD_LOGO_WHITE: &[u8] = include_bytes!("../assets/discord_logo_white.png");
const DISCORD_LOGO_DARK: &[u8] = include_bytes!("../assets/discord_logo_dark.png");
const DISCORD_LOGO_ASPECT: f32 = 263.0 / 200.0;

fn discord_logo(r: &mut Renderer, light: bool, cx: f32, cy: f32, height: f32, opacity: f32) {
    let (key, bytes) = if light {
        ("discord-logo-dark", DISCORD_LOGO_DARK)
    } else {
        ("discord-logo-white", DISCORD_LOGO_WHITE)
    };
    r.ensure_avatar(key, Some(bytes));
    let w = height * DISCORD_LOGO_ASPECT;
    r.draw_image(key, cx - w * 0.5, cy - height * 0.5, w, height, opacity);
}

/// Handles that get the crew badge next to their name.
fn discord_tag(username: &str) -> Option<&'static str> {
    match username.trim_start_matches('@').to_ascii_lowercase().as_str() {
        "endervas" => Some("АЙДА"),
        "creeper" => Some("777"),
        _ => None,
    }
}

/// Small glowing gold pill with a crew tag.
fn discord_tag_badge(
    r: &mut Renderer,
    x: f32,
    cy: f32,
    label: &str,
    a: f32,
    t: f32,
    light: bool,
) -> f32 {
    let size = 7.8;
    let tw = r.text_width(label, size, 800);
    let w = tw + 15.0;
    let h = 15.0;
    let pulse = 0.5 + 0.5 * (t * 2.4).sin();
    // On light cards yellow text washes out, so switch to a deep amber while
    // keeping the warm glow around the pill.
    let ink = if light {
        Color::rgb(0x7A5A00)
    } else {
        C_YELLOW
    };
    let edge = if light {
        Color::rgb(0xD2A200)
    } else {
        C_YELLOW
    };
    r.fill_rrect(
        x - 2.5,
        cy - h * 0.5 - 2.5,
        w + 5.0,
        h + 5.0,
        (h + 5.0) * 0.5,
        C_YELLOW.with_a((0.12 + 0.07 * pulse) * a),
    );
    r.fill_rrect(
        x,
        cy - h * 0.5,
        w,
        h,
        h * 0.5,
        C_YELLOW.with_a((if light { 0.22 } else { 0.14 }) * a),
    );
    r.stroke_rrect(
        x + 0.5,
        cy - h * 0.5 + 0.5,
        w - 1.0,
        h - 1.0,
        h * 0.5 - 0.5,
        1.0,
        edge.with_a(0.82 * a),
        false,
    );
    r.text_cy(label, x, cy, w, size, 800, Align::Center, ink.mul_a(a));
    w
}

#[allow(clippy::too_many_arguments)]
fn discord_avatar(
    r: &mut Renderer,
    app: &App,
    key: &str,
    name: &str,
    color: u32,
    cx: f32,
    cy: f32,
    size: f32,
    a: f32,
    speaking: bool,
    t: f32,
) {
    let rad = size * 0.5;
    if speaking {
        let pulse = 0.5 + 0.5 * (t * 4.2).sin();
        r.fill_circle(cx, cy, rad + 4.5, C_GREEN.with_a((0.10 + 0.10 * pulse) * a));
    }
    r.fill_circle(cx, cy, rad + 0.8, Color::WHITE.with_a(0.10 * a));
    r.fill_circle(cx, cy, rad, Color::rgba(color, 0.95 * a));
    let initial = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string());
    r.text_cy(
        &initial,
        cx - rad,
        cy,
        size,
        size * 0.46,
        700,
        Align::Center,
        Color::WHITE.mul_a(a),
    );
    if !key.is_empty() {
        if let Some(Some(bytes)) = app.avatar_bytes.get(key) {
            r.ensure_avatar(key, Some(bytes.as_slice()));
        }
        r.draw_avatar(key, cx - rad, cy - rad, size, rad, a);
    }
    let ring = if speaking {
        C_GREEN.with_a(0.55 * a)
    } else {
        Color::WHITE.with_a(0.14 * a)
    };
    r.stroke_rrect(
        cx - rad - 0.5,
        cy - rad - 0.5,
        size + 1.0,
        size + 1.0,
        rad + 0.5,
        1.0,
        ring,
        false,
    );
}

fn discord_view(
    r: &mut Renderer,
    app: &mut App,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    a: f32,
    interactive: bool,
) {
    let p = palette(app);
    let margin = 14.0;
    let left = px + margin;
    let content_w = pw - margin * 2.0;
    let top = py + 52.0;
    let snap = app.discord_snap.clone();

    // Native-client wording: a calm status line under the app name instead of
    // a loud badge. The colour carries the state.
    let (mode_text, mode_col) = match snap.mode {
        crate::discord::Mode::Setup => ("Не настроено", accent_color()),
        crate::discord::Mode::Connecting => ("Подключение…", accent_color()),
        crate::discord::Mode::NeedAuth => ("Нужно войти", accent_color()),
        crate::discord::Mode::Connected => ("Клиент подключён", C_GREEN),
        crate::discord::Mode::Offline => ("Discord не запущен", C_RED),
        crate::discord::Mode::Error => ("Ошибка подключения", C_RED),
    };

    // ---- header card ----------------------------------------------------
    // A compact client card: brand tile, name, live status and the gear that
    // folds the page into connection settings.
    let head_h = 58.0;
    r.fill_rrect(left, top, content_w, head_h, 18.0, p.ov(0.042).mul_a(a));
    r.stroke_rrect(
        left + 0.5,
        top + 0.5,
        content_w - 1.0,
        head_h - 1.0,
        17.5,
        1.0,
        p.ov(0.06).mul_a(a),
        false,
    );
    r.push_round_clip(left, top, content_w, head_h, 18.0, 1.0);
    r.fill_circle(
        left + content_w - 18.0,
        top + head_h * 0.5,
        72.0,
        C_DISCORD.with_a(0.10 * a),
    );
    r.fill_circle(
        left + content_w - 74.0,
        top + head_h + 22.0,
        58.0,
        Color::rgba(0x8B5CF6, 0.05 * a),
    );
    r.pop_round_clip();

    let logo = 40.0;
    let logo_x = left + 9.0;
    let logo_y = top + (head_h - logo) / 2.0;
    r.fill_rrect(logo_x, logo_y, logo, logo, 12.0, C_DISCORD.with_a(0.98 * a));
    r.push_round_clip(logo_x, logo_y, logo, logo, 12.0, 1.0);
    r.fill_rrect(
        logo_x,
        logo_y,
        logo,
        logo * 0.5,
        12.0,
        Color::WHITE.with_a(0.09 * a),
    );
    r.pop_round_clip();
    discord_logo(
        r,
        false,
        logo_x + logo / 2.0,
        logo_y + logo / 2.0,
        22.0,
        0.99 * a,
    );

    let name_x = logo_x + logo + 11.0;
    let gear = if snap.mode == crate::discord::Mode::Connected {
        28.0
    } else {
        0.0
    };
    let avatar = if gear > 0.0 { 30.0 } else { 0.0 };
    let right_reserved = gear
        + if avatar > 0.0 { avatar + 8.0 } else { 0.0 };
    let name_w = (content_w - (name_x - left) - right_reserved - 20.0).max(80.0);
    r.text_cy(
        "Discord",
        name_x,
        top + 18.0,
        name_w,
        17.5,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    r.fill_circle(name_x + 3.5, top + 37.0, 3.6, mode_col.mul_a(a));
    r.text_cy(
        mode_text,
        name_x + 14.0,
        top + 37.0,
        name_w - 14.0,
        9.4,
        600,
        Align::Left,
        mode_col.with_a(0.96 * a),
    );

    if avatar > 0.0 {
        let ax = left + content_w - 9.0 - gear - 8.0 - avatar;
        discord_avatar(
            r,
            app,
            &snap.self_avatar,
            &snap.account,
            0x5865F2,
            ax + avatar / 2.0,
            top + head_h / 2.0,
            avatar,
            a,
            false,
            app.t,
        );
    }

    if gear > 0.0 {
        let gx = left + content_w - 9.0 - gear;
        let gy = top + (head_h - gear) / 2.0;
        let ghover = app.hover == Some(Hit::DiscordGear);
        let open = app.discord_settings;
        let bg = if open {
            C_DISCORD.with_a(0.90 * a)
        } else if ghover {
            p.ov(0.10).mul_a(a)
        } else {
            p.ov(0.055).mul_a(a)
        };
        r.fill_rrect(gx, gy, gear, gear, 9.0, bg);
        if !open {
            r.stroke_rrect(
                gx + 0.5,
                gy + 0.5,
                gear - 1.0,
                gear - 1.0,
                8.5,
                1.0,
                p.ov(0.07).mul_a(a),
                false,
            );
        }
        let gcol = if open {
            Color::WHITE.mul_a(a)
        } else if ghover {
            p.text.mul_a(a)
        } else {
            p.muted.mul_a(a)
        };
        if open {
            r.icon_x(gx + gear / 2.0, gy + gear / 2.0, 13.0, gcol, 1.8);
        } else {
            r.icon_gear(gx + gear / 2.0, gy + gear / 2.0, 15.0, gcol);
        }
        if interactive {
            app.hits.push((Hit::DiscordGear, Rect4::new(gx, gy, gear, gear)));
        }
    }

    if snap.mode != crate::discord::Mode::Connected {
        // A quiet watermark fills the lower half of the setup pages without
        // pretending to be content.
        discord_logo(
            r,
            p.light,
            left + content_w - 90.0,
            py + ph - 72.0,
            140.0,
            0.04 * a,
        );
        discord_setup(
            r,
            app,
            &p,
            left,
            top + head_h + 10.0,
            content_w,
            ph,
            a,
            interactive,
            &snap,
        );
        return;
    }

    if app.discord_settings {
        // A faint mark keeps the settings page from reading as an empty sheet.
        discord_logo(
            r,
            p.light,
            left + content_w - 78.0,
            py + ph - 118.0,
            92.0,
            0.035 * a,
        );
        discord_setup(
            r,
            app,
            &p,
            left,
            top + head_h + 10.0,
            content_w,
            ph,
            a,
            interactive,
            &snap,
        );
        discord_footer(r, app, &p, left, py, ph, content_w, a, interactive, &snap);
        return;
    }

    let joined = snap.joined;

    // ---- channel card ---------------------------------------------------
    // Big blurple glass panel: the connected voice channel sits on it, like
    // the client's "voice connected" strip.
    let chan_y = top + head_h + 10.0;
    let chan_h = 78.0;
    r.fill_rrect(
        left,
        chan_y,
        content_w,
        chan_h,
        18.0,
        C_DISCORD.with_a((if joined { 0.22 } else { 0.10 }) * a),
    );
    r.push_round_clip(left, chan_y, content_w, chan_h, 18.0, 1.0);
    r.fill_rrect(
        left,
        chan_y,
        content_w,
        chan_h * 0.52,
        18.0,
        Color::WHITE.with_a(0.055 * a),
    );
    r.fill_circle(
        left + content_w - 24.0,
        chan_y - 18.0,
        94.0,
        Color::rgba(0x8B5CF6, 0.16 * a),
    );
    r.fill_circle(
        left + 54.0,
        chan_y + chan_h + 22.0,
        64.0,
        Color::rgba(0x3B45C4, 0.18 * a),
    );
    r.fill_circle(
        left + content_w * 0.68,
        chan_y + chan_h * 0.42,
        44.0,
        Color::WHITE.with_a(0.035 * a),
    );
    r.pop_round_clip();
    r.stroke_rrect(
        left + 0.5,
        chan_y + 0.5,
        content_w - 1.0,
        chan_h - 1.0,
        17.5,
        1.0,
        C_DISCORD.with_a(if joined { 0.38 } else { 0.17 } * a),
        false,
    );

    let tile = 46.0;
    let tile_x = left + 13.0;
    let tile_y = chan_y + (chan_h - tile) / 2.0;
    // On the light theme the blurple glass turns lavender, so the ink and the
    // icon tile flip to a deep indigo instead of white.
    let on_chan = if p.light {
        Color::rgb(0x2B2D6E)
    } else {
        Color::WHITE
    };
    let on_chan_soft = if p.light {
        Color::rgb(0x4B4F91)
    } else {
        Color::WHITE
    };
    r.fill_rrect(
        tile_x,
        tile_y,
        tile,
        tile,
        14.0,
        if p.light {
            Color::WHITE.with_a(if joined { 0.38 } else { 0.24 } * a)
        } else {
            Color::WHITE.with_a(if joined { 0.14 } else { 0.07 } * a)
        },
    );

    // The tile is the server icon while in a call. When Discord has not sent
    // an icon (or the server has none) fall back to its initial, and to the
    // Discord mark when we are not in a call at all.
    let mut drew_icon = false;
    if joined && !snap.guild_icon.is_empty() {
        if let Some(Some(bytes)) = app.avatar_bytes.get(&snap.guild_icon) {
            r.ensure_avatar(&snap.guild_icon, Some(bytes.as_slice()));
        }
        drew_icon = r.draw_avatar(&snap.guild_icon, tile_x, tile_y, tile, 13.0, a);
    }
    if !drew_icon {
        if !joined {
            discord_logo(
                r,
                p.light,
                tile_x + tile / 2.0,
                tile_y + tile / 2.0,
                20.0,
                if p.light { 0.48 } else { 0.68 } * a,
            );
        } else {
            let source = if !snap.guild.is_empty() {
                snap.guild.as_str()
            } else if !snap.channel.is_empty() {
                snap.channel.as_str()
            } else {
                "D"
            };
            let initial = source
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "D".to_string());
            r.text_cy(
                &initial,
                tile_x,
                tile_y + tile / 2.0,
                tile,
                20.0,
                800,
                Align::Center,
                on_chan.with_a(if p.light { 0.92 } else { 0.96 } * a),
            );
        }
    }
    r.stroke_rrect(
        tile_x + 0.5,
        tile_y + 0.5,
        tile - 1.0,
        tile - 1.0,
        13.5,
        1.0,
        if p.light {
            Color::BLACK.with_a(0.07 * a)
        } else {
            Color::WHITE.with_a(0.10 * a)
        },
        false,
    );

    let (chan_title, chan_sub) = if joined {
        (
            if snap.channel.is_empty() {
                "Голосовой канал".to_string()
            } else {
                snap.channel.clone()
            },
            if snap.guild.is_empty() {
                "Discord".to_string()
            } else {
                snap.guild.clone()
            },
        )
    } else {
        (
            "Не в звонке".to_string(),
            "Выбери голосовой канал в Discord".to_string(),
        )
    };
    let live_w = if joined {
        r.text_width("LIVE", 7.8, 800) + 25.0
    } else {
        0.0
    };
    let text_right = 13.0 + live_w + if joined { 9.0 } else { 0.0 };
    r.text_cy(
        &chan_title,
        left + 71.0,
        chan_y + 28.0,
        content_w - 71.0 - text_right,
        16.0,
        700,
        Align::Left,
        if joined {
            on_chan.mul_a(a)
        } else {
            p.text.mul_a(a)
        },
    );
    r.text_cy(
        &chan_sub,
        left + 71.0,
        chan_y + 48.0,
        content_w - 71.0 - text_right,
        9.8,
        550,
        Align::Left,
        if joined {
            on_chan_soft.with_a(if p.light { 0.86 } else { 0.66 } * a)
        } else {
            p.muted.mul_a(0.95 * a)
        },
    );

    if joined {
        let lx = left + content_w - live_w - 13.0;
        let ly = chan_y + 13.0;
        let (live_bg, live_ink) = if p.light {
            (C_GREEN.with_a(0.16 * a), Color::rgb(0x16803A))
        } else {
            (
                Color::WHITE.with_a(0.13 * a),
                Color::WHITE.with_a(0.95 * a),
            )
        };
        r.fill_rrect(lx, ly, live_w, 19.0, 9.5, live_bg);
        r.fill_circle(lx + 10.0, ly + 9.5, 2.8, C_GREEN.mul_a(a));
        r.text_cy(
            "LIVE",
            lx + 17.0,
            ly + 9.5,
            live_w - 20.0,
            7.8,
            800,
            Align::Left,
            live_ink,
        );
    }

    // ---- call controls --------------------------------------------------
    let gap = 7.0;
    let ctl_y = chan_y + chan_h + 8.0;
    let ctl_h = 54.0;
    let ctl_w = (content_w - gap * 2.0) / 3.0;
    let mic_muted = snap.mic_muted;
    let deaf = snap.deafened;

    let controls: [(Hit, &str, bool); 3] = [
        (
            Hit::DiscordMic,
            if mic_muted { "Микрофон выкл" } else { "Микрофон вкл" },
            mic_muted,
        ),
        (
            Hit::DiscordDeafen,
            if deaf { "Звук выкл" } else { "Звук вкл" },
            deaf,
        ),
        (
            Hit::DiscordVoice,
            if joined { "Выйти" } else { "Войти" },
            joined,
        ),
    ];
    for (i, (hit, label, alert)) in controls.into_iter().enumerate() {
        let x = left + i as f32 * (ctl_w + gap);
        let hover = app.hover == Some(hit);
        // Leaving is always red; joining is the one green action. Mic/sound
        // stay neutral while enabled and only turn red when they alert.
        let join_green = hit == Hit::DiscordVoice && !joined;
        let accent = if join_green { C_GREEN } else { C_RED };
        let tinted = alert || join_green;
        let bg = if tinted {
            accent.with_a((if hover { 0.18 } else { 0.12 }) * a)
        } else {
            p.ov(if hover { 0.08 } else { 0.045 }).mul_a(a)
        };
        let edge = if tinted {
            accent.with_a((if hover { 0.42 } else { 0.28 }) * a)
        } else {
            p.ov(if hover { 0.11 } else { 0.065 }).mul_a(a)
        };
        let col = if tinted {
            accent.mul_a(a)
        } else {
            p.text.mul_a(0.92 * a)
        };
        r.fill_rrect(x, ctl_y, ctl_w, ctl_h, 14.0, bg);
        r.stroke_rrect(
            x + 0.5,
            ctl_y + 0.5,
            ctl_w - 1.0,
            ctl_h - 1.0,
            13.5,
            1.0,
            edge,
            false,
        );
        // Live state dot in the corner: green while the control is active.
        let dot = if tinted { accent } else { C_GREEN };
        r.fill_circle(x + ctl_w - 11.0, ctl_y + 11.0, 5.0, dot.with_a(0.16 * a));
        r.fill_circle(x + ctl_w - 11.0, ctl_y + 11.0, 2.6, dot.mul_a(a));
        let icon_cy = ctl_y + 19.0;
        match hit {
            Hit::DiscordMic => r.icon_mic(x + ctl_w / 2.0, icon_cy, 18.0, col, mic_muted),
            Hit::DiscordVoice if joined => {
                r.icon_x(x + ctl_w / 2.0, icon_cy, 16.0, col, 1.9)
            }
            _ => r.icon_headphones(x + ctl_w / 2.0, icon_cy, 18.0, col),
        }
        r.text_cy(
            label,
            x + 5.0,
            ctl_y + 40.0,
            ctl_w - 10.0,
            9.5,
            650,
            Align::Center,
            col,
        );
        if interactive {
            app.hits.push((hit, Rect4::new(x, ctl_y, ctl_w, ctl_h)));
        }
    }

    // ---- screen share / camera -----------------------------------------
    let sec_y = ctl_y + ctl_h + 8.0;
    let sec_h = 36.0;
    let sec_w = (content_w - gap) / 2.0;
    let screen_on = snap.screen_on;
    let camera_on = snap.camera_on;
    let buttons = [
        (
            Hit::DiscordShare,
            if screen_on {
                "Остановить показ"
            } else {
                "Демонстрация экрана"
            },
            screen_on,
            snap.can_screenshare,
        ),
        (
            Hit::DiscordCamera,
            if camera_on {
                "Выключить камеру"
            } else {
                "Включить камеру"
            },
            camera_on,
            snap.can_video,
        ),
    ];
    for (i, (hit, label, active, allowed)) in buttons.into_iter().enumerate() {
        let sx = left + i as f32 * (sec_w + gap);
        let hover = app.hover == Some(hit);
        let bg = if active {
            C_GREEN.with_a((if hover { 0.17 } else { 0.13 }) * a)
        } else if allowed {
            p.ov(if hover { 0.08 } else { 0.045 }).mul_a(a)
        } else {
            p.ov(0.025).mul_a(a)
        };
        let edge = if active {
            C_GREEN.with_a(0.34 * a)
        } else {
            p.ov(if hover { 0.11 } else { 0.06 }).mul_a(a)
        };
        r.fill_rrect(sx, sec_y, sec_w, sec_h, 12.0, bg);
        r.stroke_rrect(
            sx + 0.5,
            sec_y + 0.5,
            sec_w - 1.0,
            sec_h - 1.0,
            11.5,
            1.0,
            edge,
            false,
        );
        let cy = sec_y + sec_h / 2.0;
        let col = if active {
            C_GREEN.mul_a(a)
        } else if allowed {
            if p.light {
                C_DISCORD_INK.mul_a(a)
            } else {
                C_DISCORD_LIGHT.mul_a(a)
            }
        } else {
            p.dim.mul_a(0.65 * a)
        };
        match hit {
            Hit::DiscordShare => r.icon_screen(sx + 21.0, cy, 17.0, col),
            _ => r.icon_camera(sx + 21.0, cy, 17.0, col),
        }
        r.text_cy(
            label,
            sx + 39.0,
            cy,
            sec_w - 49.0,
            9.8,
            650,
            Align::Left,
            if active {
                C_GREEN.mul_a(a)
            } else if allowed {
                p.text.mul_a(0.92 * a)
            } else {
                p.dim.mul_a(a)
            },
        );
        if interactive {
            app.hits.push((hit, Rect4::new(sx, sec_y, sec_w, sec_h)));
        }
    }

    // ---- participants ---------------------------------------------------
    let list_y = sec_y + sec_h + 12.0;
    let notice = snap.notice.as_str();
    r.text_cy(
        "УЧАСТНИКИ КАНАЛА",
        left + 2.0,
        list_y + 6.0,
        content_w - 60.0,
        8.6,
        700,
        Align::Left,
        p.dim.mul_a(a),
    );
    if joined {
        let count = snap.users.len().to_string();
        let cw = (r.text_width(&count, 8.4, 700) + 14.0).max(24.0);
        let cx = left + content_w - cw - 2.0;
        r.fill_rrect(
            cx,
            list_y - 1.0,
            cw,
            15.0,
            7.5,
            p.ov(0.06).mul_a(a),
        );
        r.text_cy(
            &count,
            cx,
            list_y + 6.0,
            cw,
            8.4,
            700,
            Align::Center,
            p.muted.mul_a(a),
        );
    }
    if !notice.is_empty() {
        r.text_cy(
            notice,
            left + 2.0,
            list_y + 21.0,
            content_w - 4.0,
            8.6,
            600,
            Align::Left,
            accent_color().with_a(0.92 * a),
        );
    }
    let rows_y = list_y + if notice.is_empty() { 21.0 } else { 35.0 };
    let row_h = 44.0;
    let row_gap = 6.0;
    let step = row_h + row_gap;
    let view_h = (py + ph - 30.0 - rows_y).max(60.0);
    let total_h = (snap.users.len() as f32 * step - row_gap).max(0.0);
    let max_scroll = (total_h - view_h).max(0.0);
    app.discord_max_scroll = max_scroll;
    app.discord_list_rect = Rect4::new(left, list_y, content_w, rows_y + view_h - list_y);
    let scroll = app.discord_scroll.clamp(0.0, max_scroll);

    if snap.users.is_empty() {
        let cy = rows_y + 64.0;
        r.fill_circle(left + content_w / 2.0, cy, 22.0, p.ov(0.05).mul_a(a));
        r.icon_headphones(left + content_w / 2.0, cy, 20.0, p.dim.mul_a(a));
        r.text_cy(
            if snap.joined {
                "В канале пока никого"
            } else {
                "Ты не в голосовом канале"
            },
            left,
            cy + 35.0,
            content_w,
            11.2,
            650,
            Align::Center,
            p.muted.mul_a(a),
        );
        r.text_cy(
            if snap.joined {
                "Позови кого-нибудь или включи камеру"
            } else {
                "Зайди в канал в Discord — он появится здесь"
            },
            left,
            cy + 52.0,
            content_w,
            9.0,
            500,
            Align::Center,
            p.dim.mul_a(a),
        );
    }

    if !snap.users.is_empty() {
        r.push_rrect_corners_clip(left, rows_y, content_w, view_h, 0.0, 0.0, 0.0, 0.0, a);
    }
    for (i, user) in snap.users.iter().enumerate() {
        let ry = rows_y + i as f32 * step - scroll;
        let cy = ry + row_h / 2.0;
        let speaking = user.speaking;
        let muted = if user.is_self { snap.mic_muted } else { user.muted };
        if speaking {
            r.fill_rrect(left, ry, content_w, row_h, 14.0, C_GREEN.with_a(0.08 * a));
            r.stroke_rrect(
                left + 0.5,
                ry + 0.5,
                content_w - 1.0,
                row_h - 1.0,
                13.5,
                1.0,
                C_GREEN.with_a(0.26 * a),
                false,
            );
        } else {
            r.fill_rrect(left, ry, content_w, row_h, 14.0, p.ov(0.035).mul_a(a));
            r.stroke_rrect(
                left + 0.5,
                ry + 0.5,
                content_w - 1.0,
                row_h - 1.0,
                13.5,
                1.0,
                p.ov(0.045).mul_a(a),
                false,
            );
        }

        discord_avatar(
            r,
            app,
            &user.avatar,
            &user.name,
            user.color,
            left + 34.0,
            cy,
            32.0,
            a,
            speaking,
            app.t,
        );

        let name_col = if speaking { p.text.mul_a(a) } else { p.muted.mul_a(a) };
        let sub = if speaking {
            "говорит"
        } else if muted {
            "микрофон выключен"
        } else if user.is_self {
            "это ты"
        } else {
            "в канале"
        };
        let sub_col = if speaking {
            C_GREEN
        } else if muted {
            C_RED
        } else {
            p.dim
        };
        let max_name = content_w - 58.0 - 56.0;
        let name_w = r.text_width(&user.name, 11.4, 650).min(max_name);
        r.text_cy(
            &user.name,
            left + 58.0,
            cy - 7.0,
            max_name,
            11.4,
            650,
            Align::Left,
            name_col,
        );
        let username = user.username.trim_start_matches('@');
        let mut used_x = left + 58.0 + name_w + 7.0;
        if !username.is_empty() {
            let handle = format!("@{username}");
            let uw = (left + content_w - 54.0 - used_x).max(0.0);
            if uw > 12.0 {
                let hw = r.text_width(&handle, 9.2, 600);
                r.text_cy(
                    &handle,
                    used_x,
                    cy - 6.0,
                    uw,
                    9.2,
                    600,
                    Align::Left,
                    p.dim.mul_a(0.95 * a),
                );
                used_x += hw.min(uw) + 7.0;
            }
        }
        if let Some(tag) = discord_tag(&user.username) {
            let tag_w = r.text_width(tag, 7.8, 800) + 15.0;
            if used_x + tag_w <= left + content_w - 62.0 {
                discord_tag_badge(r, used_x, cy - 6.0, tag, a, app.t, p.light);
            }
        }
        r.text_cy(
            sub,
            left + 58.0,
            cy + 9.0,
            content_w - 58.0 - 54.0,
            8.8,
            600,
            Align::Left,
            sub_col.mul_a(a),
        );

        if muted {
            r.icon_mic(left + content_w - 16.0, cy, 14.0, C_RED.mul_a(0.95 * a), true);
        } else if speaking {
            r.icon_mic(left + content_w - 16.0, cy, 14.0, C_GREEN.mul_a(a), false);
        }
        if user.is_self {
            let pw = 32.0;
            let px = left + content_w - 64.0;
            r.fill_rrect(px, cy - 8.0, pw, 16.0, 8.0, p.ov(0.07).mul_a(a));
            r.text_cy("ты", px, cy, pw, 7.8, 700, Align::Center, p.dim.mul_a(a));
        }
    }
    if !snap.users.is_empty() {
        r.pop_round_clip();
    }

    // slim scrollbar on the panel edge when the list overflows
    let track_x = left + content_w + 5.0;
    scrollbar_drag(
        r,
        app,
        &p,
        crate::app::ScrollArea::Discord,
        track_x,
        rows_y,
        view_h,
        scroll,
        max_scroll,
        a,
        interactive,
    );
}

/// Account strip shown under the connection settings: who is signed in and
/// the button that forgets the stored token.
#[allow(clippy::too_many_arguments)]
fn discord_footer(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    left: f32,
    py: f32,
    ph: f32,
    content_w: f32,
    a: f32,
    interactive: bool,
    snap: &crate::discord::Snapshot,
) {
    let acc_y = py + ph - 23.0;
    r.fill_rect(left, acc_y - 21.0, content_w, 1.0, p.ov(0.055).mul_a(a));
    discord_avatar(
        r,
        app,
        &snap.self_avatar,
        &snap.account,
        0x5865F2,
        left + 12.0,
        acc_y,
        22.0,
        a,
        false,
        app.t,
    );

    let nick = if snap.account.is_empty() {
        "Discord подключён"
    } else {
        snap.account.as_str()
    };
    let text_max = content_w - 126.0;
    let nick_w = r.text_width(nick, 9.4, 650).min((text_max - 54.0).max(0.0));
    r.text_cy(
        nick,
        left + 30.0,
        acc_y,
        text_max,
        9.4,
        650,
        Align::Left,
        p.muted.mul_a(a),
    );
    let handle = snap.account_username.trim_start_matches('@');
    let mut used_x = left + 30.0 + nick_w + 7.0;
    if !handle.is_empty() {
        let label = format!("@{handle}");
        let hw = (left + 30.0 + text_max - used_x).max(0.0);
        if hw > 12.0 {
            let tw = r.text_width(&label, 9.0, 500);
            r.text_cy(
                &label,
                used_x,
                acc_y,
                hw,
                9.0,
                500,
                Align::Left,
                p.dim.mul_a(a),
            );
            used_x += tw.min(hw) + 7.0;
        }
    }
    if let Some(tag) = discord_tag(&snap.account_username) {
        let tag_w = r.text_width(tag, 7.8, 800) + 15.0;
        if used_x + tag_w <= left + content_w - 108.0 {
            discord_tag_badge(r, used_x, acc_y, tag, a, app.t, p.light);
        }
    }

    let sw = 100.0;
    let sx = left + content_w - sw;
    let shover = app.hover == Some(Hit::DiscordSignOut);
    r.fill_rrect(
        sx,
        acc_y - 13.0,
        sw,
        26.0,
        9.0,
        if shover {
            C_RED.with_a(0.14 * a)
        } else {
            p.ov(0.05).mul_a(a)
        },
    );
    r.stroke_rrect(
        sx + 0.5,
        acc_y - 12.5,
        sw - 1.0,
        25.0,
        8.5,
        1.0,
        if shover {
            C_RED.with_a(0.34 * a)
        } else {
            p.ov(0.06).mul_a(a)
        },
        false,
    );
    r.text_cy(
        "Отключить",
        sx,
        acc_y,
        sw,
        9.0,
        650,
        Align::Center,
        if shover {
            C_RED.mul_a(a)
        } else {
            p.muted.mul_a(a)
        },
    );
    if interactive {
        app.hits.push((Hit::DiscordSignOut, Rect4::new(sx, acc_y - 13.0, sw, 26.0)));
    }
}


#[allow(clippy::too_many_arguments)]
fn discord_setup(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    left: f32,
    top: f32,
    content_w: f32,
    ph: f32,
    a: f32,
    interactive: bool,
    snap: &crate::discord::Snapshot,
) {
    let card_y = top;
    let card_h = if matches!(
        snap.mode,
        crate::discord::Mode::Setup | crate::discord::Mode::Connected
    ) {
        148.0
    } else {
        118.0
    };
    r.fill_rrect(left, card_y, content_w, card_h, 18.0, p.ov(0.045).mul_a(a));
    r.stroke_rrect(left + 0.5, card_y + 0.5, content_w - 1.0, card_h - 1.0, 17.5, 1.0,
        p.ov(0.06).mul_a(a), false);

    if snap.mode == crate::discord::Mode::Setup {
        r.text_cy("КАК ПОДКЛЮЧИТЬ", left + 18.0, card_y + 18.0, content_w - 36.0, 8.2,
            700, Align::Left, p.dim.mul_a(a));
        let steps = [
            "Создай приложение на discord.com/developers",
            "В OAuth2 → Redirects первым добавь http://localhost",
            "Вставь Application ID и нажми «Подключить»",
        ];
        for (i, step) in steps.iter().enumerate() {
            let cy = card_y + 44.0 + i as f32 * 29.0;
            r.fill_circle(left + 24.0, cy, 9.0, accent_color().with_a(0.16 * a));
            r.text_cy(&(i + 1).to_string(), left + 15.0, cy, 18.0, 8.8, 700,
                Align::Center, accent_color().mul_a(a));
            r.text_cy(step, left + 40.0, cy, content_w - 58.0, 9.8, 500, Align::Left,
                p.text.mul_a(0.9 * a));
        }
    } else {
        let (heading, body) = match snap.mode {
            crate::discord::Mode::Connecting => ("ПОДКЛЮЧЕНИЕ", "Ждём ответа Discord…"),
            crate::discord::Mode::NeedAuth => (
                "НУЖЕН ВХОД",
                "Нажми «Подключить» — Discord покажет окно с подтверждением доступа.",
            ),
            crate::discord::Mode::Offline => (
                "DISCORD НЕ ЗАПУЩЕН",
                "Запусти Discord, подожди пару секунд и нажми «Подключить» ещё раз.",
            ),
            crate::discord::Mode::Connected => (
                "НАСТРОЙКИ ПОДКЛЮЧЕНИЯ",
                "Смени Application ID или переподключись — голосовой канал сохранится.",
            ),
            _ => (
                "ОШИБКА ПОДКЛЮЧЕНИЯ",
                if snap.detail.is_empty() {
                    "Проверь Application ID и Redirect URI в настройках приложения."
                } else {
                    snap.detail.as_str()
                },
            ),
        };
        r.text_cy(heading, left + 18.0, card_y + 20.0, content_w - 36.0, 8.2, 700,
            Align::Left, p.dim.mul_a(a));
        r.text_wrap(body, left + 18.0, card_y + 36.0, content_w - 36.0, 74.0,
            10.8, 500, Align::Left, p.text.mul_a(0.9 * a));
        if snap.mode == crate::discord::Mode::Connecting {
            r.text_cy(
                "Подтверди доступ в открывшемся окне Discord.",
                left + 18.0,
                card_y + 94.0,
                content_w - 36.0,
                9.4,
                500,
                Align::Left,
                p.dim.mul_a(a),
            );
        }
        if snap.mode == crate::discord::Mode::Connected {
            // Real connection facts instead of an empty plate.
            let rows = [
                ("АККАУНТ", snap.account.as_str()),
                ("КАНАЛ", snap.channel.as_str()),
                ("СЕРВЕР", snap.guild.as_str()),
            ];
            for (i, (label, value)) in rows.into_iter().enumerate() {
                let y = card_y + 88.0 + i as f32 * 21.0;
                r.text_cy(
                    label,
                    left + 18.0,
                    y,
                    64.0,
                    8.0,
                    700,
                    Align::Left,
                    p.dim.mul_a(a),
                );
                let value = if value.is_empty() { "—" } else { value };
                r.text_cy(
                    value,
                    left + 84.0,
                    y,
                    content_w - 102.0,
                    9.8,
                    600,
                    Align::Left,
                    p.text.mul_a(0.92 * a),
                );
            }
        }
    }

    // ---- application id + connect ---------------------------------------
    let id_y = card_y + card_h + 12.0;
    let field_w = (content_w - 130.0).max(140.0);
    let value = app.settings.discord_client_id.clone();
    ai_field_row(
        r,
        app,
        p,
        left,
        id_y,
        field_w,
        "APPLICATION ID",
        &value,
        "ID приложения",
        AiField::DiscordId,
        a,
        interactive,
        top,
        ph,
    );
    let btx = left + field_w + 8.0;
    let bty = id_y + 17.0;
    let btw = 122.0;
    let bth = 38.0;
    let bhover = app.hover == Some(Hit::DiscordConnect);
    r.fill_rrect(btx, bty, btw, bth, 13.0,
        Color::rgba(0x5865F2, if bhover { 0.95 } else { 0.82 } * a));
    r.text_cy("Подключить", btx, bty + bth / 2.0, btw, 10.2, 700, Align::Center,
        Color::WHITE.mul_a(a));
    if interactive {
        app.hits.push((Hit::DiscordConnect, Rect4::new(btx, bty, btw, bth)));
    }

    // ---- secondary actions ----------------------------------------------
    let aux_y = id_y + 68.0;
    let aux_h = 36.0;
    let aux_gap = 7.0;
    let aux_w = (content_w - aux_gap * 2.0) / 3.0;
    for (i, (hit, label)) in [
        (Hit::DiscordPortal, "Портал"),
        (Hit::DiscordOAuth, "OAuth2"),
        (Hit::DiscordCopyRedirect, "Скопировать"),
    ]
    .into_iter()
    .enumerate()
    {
        let ax = left + i as f32 * (aux_w + aux_gap);
        let hover = app.hover == Some(hit);
        r.fill_rrect(ax, aux_y, aux_w, aux_h, 12.0,
            p.ov(if hover { 0.09 } else { 0.05 }).mul_a(a));
        r.stroke_rrect(ax + 0.5, aux_y + 0.5, aux_w - 1.0, aux_h - 1.0, 11.5, 1.0,
            p.ov(0.06).mul_a(a), false);
        r.text_cy(label, ax, aux_y + aux_h / 2.0, aux_w, 9.8, 600, Align::Center,
            p.muted.mul_a(a));
        if interactive {
            app.hits.push((hit, Rect4::new(ax, aux_y, aux_w, aux_h)));
        }
    }

    let note_y = aux_y + aux_h + 14.0;
    if matches!(
        snap.mode,
        crate::discord::Mode::Setup
            | crate::discord::Mode::NeedAuth
            | crate::discord::Mode::Error
            | crate::discord::Mode::Connected
    ) {
        r.text_wrap(
            "Redirect URI: http://localhost — добавь в OAuth2 → Redirects.\nВключи Public Client, чтобы Discord не спрашивал вход каждый раз.",
            left,
            note_y,
            content_w,
            40.0,
            9.0,
            500,
            Align::Left,
            p.dim.mul_a(a),
        );
    }
}

/// "chrome.exe" -> "Chrome" for the mixer rows.
fn pretty_app_name(raw: &str) -> String {
    let base = raw.strip_suffix(".exe").unwrap_or(raw);
    let mut chars = base.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => raw.to_string(),
    }
}

fn percent_text(value: f32) -> String {
    format!("{}%", (value.clamp(0.0, 1.0) * 100.0).round() as i32)
}

fn music_view(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32, interactive: bool) {
    let p = palette(app);
    let accent = Color::from_hsv(app.eq_h, app.eq_s, app.eq_v);
    let has = app.snap.has;
    let title = if has { app.snap.title.clone() } else { "Ничего не играет".to_string() };
    let artist = if has && !app.snap.artist.is_empty() {
        app.snap.artist.clone()
    } else if has {
        "Неизвестный исполнитель".to_string()
    } else {
        "Запустите музыку".to_string()
    };

    // Large rounded cover on the left, like a native player card. It sits
    // almost directly under the tab bar so no dead space is left at the top.
    let cover = 100.0;
    let cx0 = px + 18.0;
    let cy0 = py + 54.0;
    r.ensure_cover(&app.snap.thumb_key, app.snap.thumb.as_deref());
    if has && r.cover_bitmap().is_some() {
        r.draw_cover(cx0, cy0, cover, 18.0, a);
    } else {
        r.fill_rrect(cx0, cy0, cover, cover, 18.0, p.ov(0.10).mul_a(a));
        r.stroke_rrect(
            cx0 + 0.5,
            cy0 + 0.5,
            cover - 1.0,
            cover - 1.0,
            17.5,
            1.0,
            p.ov(0.06).mul_a(a),
            false,
        );
        r.icon_music(cx0 + cover / 2.0, cy0 + cover / 2.0, 30.0, p.icon_dim.mul_a(a));
    }

    let text_x = px + 132.0;
    // Reserve the equalizer's corner so long titles never run under the bars.
    let eq_bw = 2.8f32;
    let eq_gap = 3.0f32;
    let eq_total = eq_bw * EQ_BARS as f32 + eq_gap * (EQ_BARS - 1) as f32;
    let text_w = (pw - 162.0 - eq_total).max(60.0);
    r.text(
        &title,
        text_x,
        py + 58.0,
        text_w,
        27.0,
        19.5,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    r.text(
        &artist,
        text_x,
        py + 90.0,
        text_w,
        21.0,
        13.8,
        600,
        Align::Left,
        p.muted.mul_a(a),
    );

    // Live equalizer in the top-right corner of the card.
    let eq_x = px + pw - 20.0 - eq_total;
    let eq_cy = py + 80.0;
    for i in 0..EQ_BARS {
        let h = (app.eq[i] * 2.4).clamp(8.0, 34.0);
        r.fill_rrect(
            eq_x + i as f32 * (eq_bw + eq_gap),
            eq_cy - h / 2.0,
            eq_bw,
            h,
            eq_bw / 2.0,
            accent.mul_a(a),
        );
    }

    // Progress bar with elapsed and total time.
    let len = app.snap.len;
    let pos = app.media_pos();
    let frac = if len > 0.0 { (pos / len).clamp(0.0, 1.0) } else { 0.0 };
    let left_t = if has { format_time(pos) } else { "0:00".to_string() };
    let right_t = if has && len > 0.0 { format_time(len) } else { String::new() };

    let bar_y = py + 186.0;
    let bar_x = px + 20.0;
    let bar_w = pw - 40.0;
    r.text(&left_t, bar_x, bar_y - 22.0, 52.0, 20.0, 12.4, 700, Align::Left, p.muted.mul_a(a));
    r.text(&right_t, px + pw - 72.0, bar_y - 22.0, 52.0, 20.0, 12.4, 700, Align::Right, p.muted.mul_a(a));
    r.fill_rrect(bar_x, bar_y, bar_w, 6.0, 3.0, p.ov(0.16).mul_a(a));
    if frac > 0.0 {
        let fill = (bar_w * frac as f32).max(7.0);
        r.fill_rrect(bar_x, bar_y, fill, 6.0, 3.0, p.text.mul_a(a));
        r.fill_circle(bar_x + fill, bar_y + 3.0, 5.4, p.text.mul_a(a));
    } else {
        r.fill_rrect(bar_x, bar_y, 7.0, 6.0, 3.0, p.ov(0.35).mul_a(a));
    }
    if interactive {
        app.hits.push((Hit::Seek, Rect4::new(bar_x - 8.0, bar_y - 12.0, bar_w + 16.0, 30.0)));
    }

    // Transport centred; the headphones button is replaced by the mixer.
    // Bigger, filled play button like a native music app.
    let cy = py + 240.0;
    let ctrl = |app: &mut App, hit: Hit, cx: f32, r: f32| {
        if interactive {
            app.hits.push((hit, Rect4::new(cx - r, cy - r, r * 2.0, r * 2.0)));
        }
    };
    let hovered = |app: &App, hit: Hit| app.hover == Some(hit);

    let c_prev = px + pw / 2.0 - 64.0;
    if hovered(app, Hit::Prev) {
        r.fill_circle(c_prev, cy, 23.0, p.ov(0.08).mul_a(a));
    }
    r.icon_prev(c_prev, cy, 27.0, p.text.mul_a(0.92 * a));
    ctrl(app, Hit::Prev, c_prev, 23.0);

    let c_play = px + pw / 2.0;
    let play_r = if hovered(app, Hit::PlayPause) { 29.0 } else { 28.0 };
    if hovered(app, Hit::PlayPause) {
        r.fill_circle(c_play, cy, 32.0, p.ov(0.07).mul_a(a));
    }
    r.fill_circle(c_play, cy, play_r, p.text.mul_a(a));
    if app.snap.playing {
        r.icon_pause(c_play, cy, 24.0, p.panel.mul_a(a));
    } else {
        r.icon_play(c_play, cy, 26.0, p.panel.mul_a(a));
    }
    ctrl(app, Hit::PlayPause, c_play, 30.0);

    let c_next = px + pw / 2.0 + 64.0;
    if hovered(app, Hit::Next) {
        r.fill_circle(c_next, cy, 23.0, p.ov(0.08).mul_a(a));
    }
    r.icon_next(c_next, cy, 27.0, p.text.mul_a(0.92 * a));
    ctrl(app, Hit::Next, c_next, 23.0);

    let c_mixer = px + pw - 36.0;
    if hovered(app, Hit::MixerToggle) {
        r.fill_circle(c_mixer, cy, 22.0, p.ov(0.09).mul_a(a));
    }
    r.icon_mixer(c_mixer, cy, 24.0, p.text.mul_a(0.9 * a));
    ctrl(app, Hit::MixerToggle, c_mixer, 22.0);

    // ---- shortcut dock ----------------------------------------------
    // User-pinned .lnk/.exe files under the transport. Icons come from the
    // shell so they match exactly what Explorer shows for that shortcut.
    if app.settings.dock_enabled {
        let dock_h = 46.0;
        let dock_y = py + ph - dock_h - 12.0;
        let dock_x = px + 18.0;
        let dock_w = pw - 36.0;
        r.fill_rrect(
            dock_x,
            dock_y,
            dock_w,
            dock_h,
            15.0,
            p.ov(if p.light { 0.030 } else { 0.060 }).mul_a(a),
        );
        let cue = if p.light { 0.05 * a } else { 0.10 * a };
        r.fill_rect(dock_x + 15.0, dock_y + 1.0, dock_w - 30.0, 1.0, Color::rgba(0xFFFFFF, cue));
        r.stroke_rrect(
            dock_x + 0.5,
            dock_y + 0.5,
            dock_w - 1.0,
            dock_h - 1.0,
            14.5,
            1.0,
            p.ov(if p.light { 0.10 } else { 0.15 }).mul_a(a),
            false,
        );

        // Icons shrink a little when many shortcuts are pinned so that up to
        // nine entries plus the "+" tile always fit on one row.
        let shown = app.settings.dock.len().min(9);
        let slots = shown + 1;
        let gap = 7.0;
        let avail = dock_w - 20.0;
        let tile = if shown == 0 {
            36.0
        } else {
            ((avail - gap * (slots - 1) as f32) / slots as f32).clamp(26.0, 36.0)
        };
        let tx0 = if shown == 0 {
            dock_x + 10.0
        } else {
            dock_x + (dock_w - (tile * slots as f32 + gap * (slots - 1) as f32)) / 2.0
        };
        let ty = dock_y + (dock_h - tile) / 2.0;
        for i in 0..shown {
            let path = app.settings.dock[i].clone();
            let x0 = tx0 + i as f32 * (tile + gap);
            let hover = app.hover == Some(Hit::DockOpen(i))
                || app.hover == Some(Hit::DockRemove(i));
            if hover {
                r.fill_rrect(x0, ty, tile, tile, 11.0, p.ov(0.10).mul_a(a));
            }
            let key = format!("dock:{path}");
            if !r.process_icon_known(&key) {
                let icon = crate::system::file_icon(&path);
                r.load_process_icon(&key, icon);
            }
            if r.has_process_icon(&key) {
                let inner = if hover { tile * 0.74 } else { tile * 0.67 };
                r.draw_process_icon(
                    &key,
                    x0 + tile / 2.0 - inner / 2.0,
                    ty + tile / 2.0 - inner / 2.0,
                    inner,
                    a,
                );
            } else {
                r.icon_file(x0 + tile / 2.0, ty + tile / 2.0, 18.0, p.icon_dim.mul_a(a));
            }
            if interactive {
                app.hits
                    .push((Hit::DockOpen(i), Rect4::new(x0, ty, tile, tile)));
            }
            if hover {
                // Remove badge in the corner; hovering the tile reveals it.
                let bx = x0 + tile - 4.0;
                let by = ty + 4.0;
                r.fill_circle(bx, by, 7.5, p.panel.mul_a(a));
                r.icon_x(bx, by, 7.0, p.text.mul_a(a), 1.5);
                if interactive {
                    app.hits.push((
                        Hit::DockRemove(i),
                        Rect4::new(bx - 9.0, by - 9.0, 18.0, 18.0),
                    ));
                }
            }
        }

        let add_x = tx0 + shown as f32 * (tile + gap);
        let add_hover = app.hover == Some(Hit::DockAdd);
        if add_hover {
            r.fill_rrect(add_x, ty, tile, tile, 11.0, p.ov(0.08).mul_a(a));
        }
        r.stroke_rrect(
            add_x + 0.5,
            ty + 0.5,
            tile - 1.0,
            tile - 1.0,
            10.5,
            1.0,
            p.ov(0.22).mul_a(a),
            true,
        );
        r.icon_plus(
            add_x + tile / 2.0,
            ty + tile / 2.0,
            14.0,
            p.muted.mul_a(a),
            1.8,
        );
        if interactive {
            app.hits
                .push((Hit::DockAdd, Rect4::new(add_x, ty, tile, tile)));
        }
        if app.settings.dock.is_empty() {
            r.text_cy(
                "Добавьте приложение",
                add_x + tile + 10.0,
                ty + tile / 2.0,
                (dock_x + dock_w - (add_x + tile + 10.0) - 10.0).max(40.0),
                10.2,
                500,
                Align::Left,
                p.muted.mul_a(a),
            );
        }
    }
}

/// Vertical volume mixer, drawn as a card attached to the right of the island:
/// a column per output (master headphones plus every app with audio), each
/// with its icon above a vertical fader. Hovering an icon grows it smoothly
/// and fades in the app name.
fn draw_mixer(
    r: &mut Renderer,
    app: &mut App,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    _rad: f32,
    a: f32,
) {
    let ext = app.mixer_extra();
    if ext < 22.0 {
        return;
    }
    let p = palette(app);
    let reveal = ((ext - 18.0) / 80.0).clamp(0.0, 1.0) * a.clamp(0.0, 1.0);
    if reveal <= 0.01 {
        return;
    }
    let edge = px + pw;
    let left = edge + 10.0;
    let right = edge + ext - 12.0;
    if right - left < 60.0 {
        return;
    }

    // Hairline between the player and the mixer deck.
    r.fill_rect(
        edge - 1.0,
        py + 14.0,
        1.0,
        ph - 28.0,
        p.ov(0.06).mul_a(reveal),
    );

    // Inner deck, so the controls read as one polished panel.
    let top = py + 50.0;
    let deck_h = ph - 62.0;
    r.fill_rrect(left, top, right - left, deck_h, 18.0, p.ov(0.035).mul_a(reveal));
    r.stroke_rrect(
        left + 0.5,
        top + 0.5,
        right - left - 1.0,
        deck_h - 1.0,
        17.5,
        1.0,
        p.ov(0.05).mul_a(reveal),
        false,
    );

    // Header in the island's top bar.
    r.icon_mixer(left + 14.0, py + 23.0, 15.0, p.text.mul_a(0.85 * reveal));
    r.text_cy(
        "МИКШЕР",
        left + 27.0,
        py + 23.0,
        90.0,
        9.6,
        700,
        Align::Left,
        p.dim.mul_a(reveal),
    );

    // Close the mixer (the player button does the same, this is the obvious
    // affordance once the card is open).
    let close_x = right - 2.0;
    if app.hover == Some(Hit::MixerToggle) {
        r.fill_circle(close_x, py + 23.0, 11.0, p.ov(0.11).mul_a(reveal));
    }
    r.icon_x(close_x, py + 23.0, 10.0, p.muted.mul_a(reveal), 1.8);
    let interactive = app.expanded && app.t > 0.7;
    if interactive {
        app.hits.push((
            Hit::MixerToggle,
            Rect4::new(close_x - 13.0, py + 10.0, 26.0, 26.0),
        ));
    }

    let accent = Color::from_hsv(app.eq_h, app.eq_s, app.eq_v);
    let mut cols: Vec<(MixerTarget, String, f32, Option<u32>)> = Vec::new();
    cols.push((
        MixerTarget::Master,
        "Наушники".to_string(),
        app.mixer_master.unwrap_or(0.0),
        None,
    ));
    for audio in app.mixer_apps.iter().take(4) {
        cols.push((
            MixerTarget::App(audio.pid),
            pretty_app_name(&audio.name),
            audio.volume,
            Some(audio.pid),
        ));
    }

    let count = cols.len();
    let usable = right - left;
    let col_w = (usable / count as f32).min(60.0);
    let group_w = col_w * count as f32;
    let group_x = left + (usable - group_w) / 2.0;

    let icon_cy = py + 90.0;
    let track_top = py + 114.0;
    let track_h = 106.0;
    let pct_cy = py + 238.0;

    let mut tip: Option<(String, f32, f32)> = None;
    for (i, (target, name, volume, pid)) in cols.iter().enumerate() {
        let cx = group_x + col_w * (i as f32 + 0.5);
        let glow = app.mixer_glow_of(*target).clamp(0.0, 1.0);
        let hovered = app.hover == Some(Hit::MixerHover(*target));

        // Icon (smoothly grows on hover) with a soft disc behind it.
        let icon_size = 26.0 + 6.0 * glow;
        if glow > 0.01 {
            r.fill_circle(
                cx,
                icon_cy,
                15.0 + 6.0 * glow,
                p.ov(0.07 * glow).mul_a(reveal),
            );
        }
        match pid {
            Some(pid) => {
                let key = pid.to_string();
                if !r.process_icon_known(&key) {
                    let icon = crate::system::process_icon(*pid);
                    r.load_process_icon(&key, icon);
                }
                if r.has_process_icon(&key) {
                    let inner = icon_size * 0.82;
                    r.fill_rrect(
                        cx - icon_size / 2.0 - 2.0,
                        icon_cy - icon_size / 2.0 - 2.0,
                        icon_size + 4.0,
                        icon_size + 4.0,
                        (icon_size + 4.0) * 0.30,
                        p.ov(0.10 + 0.04 * glow).mul_a(reveal),
                    );
                    r.draw_process_icon(
                        &key,
                        cx - inner / 2.0,
                        icon_cy - inner / 2.0,
                        inner,
                        reveal,
                    );
                } else {
                    // Fallback: the first letter in a soft rounded tile.
                    r.fill_rrect(
                        cx - icon_size / 2.0 - 2.0,
                        icon_cy - icon_size / 2.0 - 2.0,
                        icon_size + 4.0,
                        icon_size + 4.0,
                        (icon_size + 4.0) * 0.30,
                        p.ov(0.12 + 0.04 * glow).mul_a(reveal),
                    );
                    let initial: String = name.chars().take(1).collect();
                    r.text_cy(
                        &initial.to_uppercase(),
                        cx - icon_size / 2.0,
                        icon_cy,
                        icon_size,
                        11.5,
                        700,
                        Align::Center,
                        p.text.mul_a(reveal),
                    );
                }
            }
            None => {
                // Master output: headphones glyph instead of an app icon.
                r.icon_headphones(cx, icon_cy, icon_size - 2.0, p.text.mul_a(0.9 * reveal));
            }
        }

        if interactive {
            app.hits.push((
                Hit::MixerHover(*target),
                Rect4::new(cx - 17.0, icon_cy - 17.0, 34.0, 34.0),
            ));
        }

        // Vertical fader: the value grows from the bottom of the track.
        let value = volume.clamp(0.0, 1.0);
        let knob_y = track_top + track_h * (1.0 - value);
        r.fill_rrect(
            cx - 3.0,
            track_top,
            6.0,
            track_h,
            3.0,
            p.ov(0.13 + 0.03 * glow).mul_a(reveal),
        );
        if value > 0.002 {
            r.fill_rrect(
                cx - 3.0,
                knob_y,
                6.0,
                (track_top + track_h - knob_y).max(3.0),
                3.0,
                if *target == MixerTarget::Master {
                    accent.mul_a(reveal)
                } else {
                    p.text.mul_a(0.92 * reveal)
                },
            );
        }
        if glow > 0.01 {
            r.fill_circle(cx, knob_y, 11.0, p.ov(0.07 * glow).mul_a(reveal));
        }
        r.fill_circle(
            cx,
            knob_y,
            7.0,
            p.text.mul_a((0.88 + 0.12 * glow) * reveal),
        );
        r.fill_circle(cx, knob_y, 2.6, p.panel.mul_a(0.55 * reveal));

        r.text_cy(
            &percent_text(value),
            cx - col_w / 2.0,
            pct_cy,
            col_w,
            10.2,
            600,
            Align::Center,
            p.muted.mul_a(reveal),
        );

        if interactive {
            let rect = Rect4::new(cx - 12.0, track_top, 24.0, track_h);
            app.mixer_sliders.push((*target, rect));
            app.hits.push((Hit::MixerSlider(*target), rect));
        }
        if hovered || glow > 0.05 {
            tip = Some((name.clone(), cx, glow));
        }
    }

    // Hovered app name, drawn last so it floats over its neighbours.
    if let Some((name, cx, glow)) = tip {
        let min_x = left + 4.0;
        let max_x = right - 4.0;
        let avail = (max_x - min_x).max(1.0);
        let tw = (name.chars().count() as f32 * 5.9 + 18.0)
            .clamp(46.0, 150.0)
            .min(avail);
        let tx = if avail > tw {
            (cx - tw / 2.0).clamp(min_x, max_x - tw)
        } else {
            min_x
        };
        let ty = top + 2.0;
        r.fill_rrect(tx, ty, tw, 22.0, 11.0, p.ov(0.10 * glow).mul_a(reveal));
        r.stroke_rrect(
            tx + 0.5,
            ty + 0.5,
            tw - 1.0,
            21.0,
            10.5,
            1.0,
            p.ov(0.06 * glow).mul_a(reveal),
            false,
        );
        r.text_cy(
            &name,
            tx + 6.0,
            ty + 11.0,
            tw - 12.0,
            10.4,
            600,
            Align::Center,
            p.text.mul_a((0.55 + 0.45 * glow) * reveal),
        );
    }
}
fn chat_view(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32, interactive: bool) {
    let p = palette(app);
    let x = px + 16.0;
    let w = pw - 32.0;

    // ---- header ------------------------------------------------------
    r.text_cy(
        "АССИСТЕНТ",
        x,
        py + 58.0,
        w - 140.0,
        9.8,
        700,
        Align::Left,
        p.dim.mul_a(a),
    );
    let configured = !app.settings.ai_base.trim().is_empty()
        && (!app.settings.ai_key.trim().is_empty()
            || !app.settings.ai_base.contains("api.openai.com"));
    let model = if app.chat_pending {
        "думает…".to_string()
    } else if configured {
        format!("{} · {}", app.settings.ai_model, api_mode_label(app.settings.ai_mode))
    } else {
        "не подключено".to_string()
    };
    let title = if app.chat_title.trim().is_empty() || app.chat_title == "Новый диалог" {
        model.clone()
    } else {
        app.chat_title.clone()
    };
    let status_color = if configured || app.chat_pending {
        p.muted.mul_a(a)
    } else {
        accent_color().mul_a(a)
    };

    // Icon buttons in the corner: new chat, history, settings.
    let by = py + 63.0;
    let gear_cx = px + pw - 16.0 - 13.0;
    let hist_cx = gear_cx - 32.0;
    let plus_cx = hist_cx - 32.0;

    r.text_cy(
        &title,
        x,
        py + 74.0,
        (plus_cx - 14.0 - x).max(20.0),
        9.6,
        500,
        Align::Left,
        status_color,
    );

    if app.hover == Some(Hit::ChatConfig) {
        r.fill_circle(gear_cx, by, 14.0, p.ov(0.11).mul_a(a));
    }
    r.icon_gear(gear_cx, by, 15.0, p.text.mul_a(0.9 * a));
    if interactive {
        app.hits.push((
            Hit::ChatConfig,
            Rect4::new(gear_cx - 14.0, by - 14.0, 28.0, 28.0),
        ));
    }

    if app.hover == Some(Hit::ChatHistory) {
        r.fill_circle(hist_cx, by, 14.0, p.ov(0.11).mul_a(a));
    }
    r.icon_history(
        hist_cx,
        by,
        15.0,
        if app.chat_history_open {
            accent_color().mul_a(a)
        } else {
            p.text.mul_a(0.82 * a)
        },
    );
    if interactive {
        app.hits.push((
            Hit::ChatHistory,
            Rect4::new(hist_cx - 14.0, by - 14.0, 28.0, 28.0),
        ));
    }

    if app.hover == Some(Hit::ChatNew) {
        r.fill_circle(plus_cx, by, 14.0, p.ov(0.11).mul_a(a));
    }
    r.icon_plus(plus_cx, by, 15.0, p.text.mul_a(0.82 * a), 2.1);
    if interactive {
        app.hits.push((
            Hit::ChatNew,
            Rect4::new(plus_cx - 14.0, by - 14.0, 28.0, 28.0),
        ));
    }

    // ---- input row (fixed at the bottom) ------------------------------
    let send_r = 21.0;
    let send_cx = px + pw - 16.0 - send_r;
    let send_cy = py + ph - 42.0;
    let field_h = 44.0;
    let field_y = send_cy - field_h / 2.0;
    let field_w = send_cx - send_r - 10.0 - x;
    let focused = app.chat_focused;
    let hovered = app.hover == Some(Hit::ChatInput);
    r.fill_rrect(
        x,
        field_y,
        field_w,
        field_h,
        15.0,
        p.ov(if focused { 0.10 } else if hovered { 0.075 } else { 0.05 }).mul_a(a),
    );
    r.stroke_rrect(
        x + 0.5,
        field_y + 0.5,
        field_w - 1.0,
        field_h - 1.0,
        14.5,
        1.0,
        if focused {
            accent_color().with_a(0.55 * a)
        } else {
            p.ov(0.07).mul_a(a)
        },
        false,
    );
    if interactive {
        app.hits
            .push((Hit::ChatInput, Rect4::new(x, field_y, field_w, field_h)));
    }

    let text_x = x + 14.0;
    let text_w = field_w - 26.0;
    let size = 12.2;
    let line_y = field_y + field_h / 2.0 - size * 0.62;
    let full_w = r.text_width(&app.chat_input, size, 500);
    // Resolve a mouse caret request now that the field geometry is known.
    if let Some((crate::app::EditTarget::Chat, mx, _my, extend)) = app.pending_caret {
        let local = (mx - text_x + app.chat_scroll_x).clamp(0.0, full_w.max(0.0));
        let idx = r.text_index_at(&app.chat_input, 10_000.0, size * 2.0, size, 500, false, local, size * 0.62);
        app.chat_edit.place(idx, extend);
        app.chat_scroll_x = 0.0;
        app.pending_caret = None;
    }
    let len = app.chat_input.chars().count();
    let caret = app.chat_edit.caret.min(len);
    app.chat_edit.caret = caret;
    app.chat_edit.anchor = app.chat_edit.anchor.min(len);
    let caret_px = r.text_caret_x(&app.chat_input, size, 500, caret);
    if focused {
        if caret_px - app.chat_scroll_x > text_w - 3.0 {
            app.chat_scroll_x = caret_px - (text_w - 3.0);
        } else if caret_px < app.chat_scroll_x {
            app.chat_scroll_x = caret_px;
        }
    } else {
        app.chat_scroll_x = 0.0;
    }
    app.chat_scroll_x = app.chat_scroll_x.clamp(0.0, (full_w - text_w + 4.0).max(0.0));
    let scroll_x = app.chat_scroll_x;

    r.push_round_clip(x + 2.0, field_y + 2.0, field_w - 4.0, field_h - 4.0, 13.0, a);
    if app.chat_input.is_empty() {
        r.text_cy(
            "Попросите что-нибудь сделать…",
            text_x,
            field_y + field_h / 2.0,
            text_w,
            size,
            500,
            Align::Left,
            p.dim.mul_a(0.9 * a),
        );
    } else if !focused {
        r.text_cy(
            &app.chat_input,
            text_x,
            field_y + field_h / 2.0,
            text_w,
            size,
            500,
            Align::Left,
            p.text.mul_a(a),
        );
    } else {
        let (a0, b0) = app.chat_edit.range();
        for (rx, ry, rw, rh) in
            r.text_selection_rects(&app.chat_input, 10_000.0, size * 2.0, size, 500, false, a0, b0)
        {
            r.fill_rrect(
                text_x - scroll_x + rx,
                line_y + ry,
                rw.max(1.0),
                rh.max(size),
                2.0,
                accent_color().with_a(0.24 * a),
            );
        }
        r.text(
            &app.chat_input,
            text_x - scroll_x,
            line_y,
            full_w + 8.0,
            size * 1.5,
            size,
            500,
            Align::Left,
            p.text.mul_a(a),
        );
    }
    if focused && (app.bars * 1.9).rem_euclid(1.0) < 0.55 {
        let cx = text_x - scroll_x + caret_px;
        r.fill_rect(
            cx,
            field_y + 12.0,
            1.6,
            19.0,
            accent_color().mul_a(a),
        );
    }
    r.pop_round_clip();

    let can_send = !app.chat_input.trim().is_empty() && !app.chat_pending;
    let send_hover = app.hover == Some(Hit::ChatSend);
    let send_fill = if app.chat_pending {
        p.ov(0.06).mul_a(a)
    } else if can_send {
        accent_color().mul_a(if send_hover { a } else { 0.92 * a })
    } else {
        p.ov(0.07).mul_a(a)
    };
    r.fill_circle(send_cx, send_cy, send_r, send_fill);
    let arrow_col = if can_send {
        accent_ink().mul_a(a)
    } else {
        p.dim.mul_a(a)
    };
    r.icon_next(send_cx, send_cy, 17.0, arrow_col);
    if interactive {
        app.hits
            .push((Hit::ChatSend, Rect4::new(send_cx - send_r, send_cy - send_r, send_r * 2.0, send_r * 2.0)));
    }

    // ---- approval strip ----------------------------------------------
    let approve_h = if app.pending_approval.is_some() { 58.0 } else { 0.0 };
    let approve_y = field_y - 10.0 - approve_h;
    if let Some(req) = &app.pending_approval {
        r.fill_rrect(x, approve_y, w, approve_h, 13.0, accent_color().with_a(0.11 * a));
        r.stroke_rrect(
            x + 0.5,
            approve_y + 0.5,
            w - 1.0,
            approve_h - 1.0,
            12.5,
            1.0,
            accent_color().with_a(0.42 * a),
            false,
        );
        r.text_cy(
            "Нужно разрешение",
            x + 12.0,
            approve_y + 15.0,
            w - 190.0,
            10.8,
            700,
            Align::Left,
            p.text.mul_a(a),
        );
        r.text_cy(
            &req.summary,
            x + 12.0,
            approve_y + 34.0,
            w - 190.0,
            9.6,
            500,
            Align::Left,
            p.muted.mul_a(a),
        );
        let deny_w = 66.0;
        let allow_w = 84.0;
        let btn_y = approve_y + (approve_h - 24.0) / 2.0;
        let deny_x = x + w - 10.0 - deny_w;
        let allow_x = deny_x - 6.0 - allow_w;
        let allow_hover = app.hover == Some(Hit::ApprovalAllow);
        r.fill_rrect(
            allow_x,
            btn_y,
            allow_w,
            24.0,
            12.0,
            C_GREEN.mul_a(if allow_hover { a } else { 0.9 * a }),
        );
        r.text_cy(
            "Разрешить",
            allow_x,
            btn_y + 12.0,
            allow_w,
            9.8,
            700,
            Align::Center,
            Color::rgb(0x08210F).mul_a(a),
        );
        let deny_hover = app.hover == Some(Hit::ApprovalDeny);
        r.fill_rrect(
            deny_x,
            btn_y,
            deny_w,
            24.0,
            12.0,
            p.ov(if deny_hover { 0.14 } else { 0.09 }).mul_a(a),
        );
        r.text_cy(
            "Отклонить",
            deny_x,
            btn_y + 12.0,
            deny_w,
            9.8,
            600,
            Align::Center,
            p.text.mul_a(0.9 * a),
        );
        if interactive {
            app.hits.push((
                Hit::ApprovalAllow,
                Rect4::new(allow_x, btn_y, allow_w, 24.0),
            ));
            app.hits.push((
                Hit::ApprovalDeny,
                Rect4::new(deny_x, btn_y, deny_w, 24.0),
            ));
        }
    }

    // ---- messages / conversation list --------------------------------
    let list_y = py + 87.0;
    let list_bottom = if approve_h > 0.0 {
        approve_y - 10.0
    } else {
        field_y - 12.0
    };
    let list_h = (list_bottom - list_y).max(24.0);
    let clip_x = x - 2.0;
    let clip_w = w + 4.0;

    if app.chat_history_open && app.pending_approval.is_none() {
        chat_history_view(r, app, &p, x, list_y, w, list_h, a, interactive);
        return;
    }

    let max_bubble = (w * 0.78).min(286.0);
    let mut heights = Vec::with_capacity(app.chat.len());
    let mut widths = Vec::with_capacity(app.chat.len());
    let mut total = 0.0f32;
    for msg in &app.chat {
        let h = match msg.role {
            ChatRole::Tool => {
                widths.push(w);
                50.0
            }
            ChatRole::Assistant if msg.text.trim().is_empty() => {
                widths.push(max_bubble);
                0.0
            }
            _ => {
                // Fit the bubble to its text: short replies no longer sit in a
                // wide bubble with empty space on the right. Multi-line text
                // sizes to its longest line (clamped to the bubble maximum).
                let mut natural = 0.0f32;
                for line in msg.text.split('\n') {
                    natural = natural.max(r.text_width(line, 11.8, 500));
                }
                let bw = (natural + 26.0).clamp(58.0, max_bubble);
                let (th, _) = r.text_block_metrics(&msg.text, bw - 22.0, 11.8, 500);
                widths.push(bw);
                (th + 18.0).max(32.0)
            }
        };
        heights.push(h);
        if h > 0.0 {
            total += h + 8.0;
        }
    }
    if app.chat_pending {
        total += 34.0;
    }
    app.chat_max_scroll = (total - list_h + 8.0).max(0.0);
    if app.chat_scroll >= f32::MAX / 2.0 {
        app.chat_scroll = app.chat_max_scroll;
    }
    if app.chat_follow {
        app.chat_scroll = app.chat_max_scroll;
        app.chat_scroll_target = app.chat_max_scroll;
    }
    app.chat_scroll = app.chat_scroll.clamp(0.0, app.chat_max_scroll);
    app.chat_scroll_target = app.chat_scroll_target.clamp(0.0, app.chat_max_scroll);

    r.push_round_clip(clip_x, list_y, clip_w, list_h, 6.0, 1.0);
    if app.chat.is_empty() {
        let msg = if configured {
            "Напишите задачу — агент прочитает файлы, сделает правки и запустит проверку.\nРабочая папка задаётся в Настройки → ИИ."
        } else {
            "Сначала подключите нейросеть:\nНастройки → ИИ."
        };
        r.text_wrap(
            msg,
            x + 12.0,
            list_y + 20.0,
            w - 24.0,
            list_h - 20.0,
            12.0,
            500,
            Align::Center,
            p.dim.mul_a(a),
        );
    } else {
        let mut cy = list_y + 4.0 - app.chat_scroll;
        for (i, msg) in app.chat.iter().enumerate() {
            let bh = heights[i];
            if bh > 0.0 && cy + bh >= list_y - 4.0 && cy <= list_y + list_h + 4.0 {
                if msg.role == ChatRole::Tool {
                    let col = if msg.tool_ok {
                        C_GREEN
                    } else {
                        Color::rgb(0xFF6B6B)
                    };
                    r.fill_rrect(x, cy, w, bh, 11.0, col.with_a(0.065 * a));
                    r.fill_rrect(x, cy + 7.0, 2.0, bh - 14.0, 1.0, col.with_a(0.7 * a));
                    r.text_cy(
                        &msg.tool_name,
                        x + 11.0,
                        cy + 13.0,
                        w - 22.0,
                        9.8,
                        600,
                        Align::Left,
                        col.mul_a(a),
                    );
                    let preview: String = msg
                        .text
                        .lines()
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(220)
                        .collect();
                    r.text_wrap(
                        &preview,
                        x + 11.0,
                        cy + 24.0,
                        w - 22.0,
                        bh - 26.0,
                        9.6,
                        500,
                        Align::Left,
                        p.muted.mul_a(a),
                    );
                } else {
                    let user = msg.role == ChatRole::User;
                    let bw = widths[i];
                    let bx = if user { x + w - bw } else { x };
                    let bg = if user {
                        accent_color().mul_a(0.16 * a)
                    } else {
                        p.ov(0.065).mul_a(a)
                    };
                    r.fill_rrect(bx, cy, bw, bh, 13.0, bg);

                    let tx = bx + 11.0;
                    let ty = cy + 9.0;
                    let tw = bw - 22.0;
                    let th = bh - 16.0;

                    // Turn a pending click/drag into a character selection.
                    if let Some((mi, mx, my, extend)) = app.chat_sel_pending {
                        if mi == i {
                            let idx = r.text_index_at(
                                &msg.text,
                                tw,
                                th,
                                11.8,
                                500,
                                true,
                                mx - tx,
                                my - ty,
                            );
                            if extend {
                                if let Some(sel) = &mut app.chat_sel {
                                    if sel.msg == i {
                                        sel.caret = idx;
                                    }
                                }
                            } else {
                                app.chat_sel = Some(ChatSel {
                                    msg: i,
                                    anchor: idx,
                                    caret: idx,
                                });
                            }
                            app.chat_sel_pending = None;
                        }
                    }

                    // Highlight the selected range before painting the text.
                    if let Some(sel) = app.chat_sel {
                        if sel.msg == i {
                            let (a0, b0) = sel.range();
                            for (rx, ry, rw, rh) in r.text_selection_rects(
                                &msg.text,
                                tw,
                                th,
                                11.8,
                                500,
                                true,
                                a0,
                                b0,
                            ) {
                                r.fill_rrect(
                                    tx + rx,
                                    ty + ry,
                                    rw.max(1.0),
                                    rh.max(9.0),
                                    2.0,
                                    accent_color().with_a(0.28 * a),
                                );
                            }
                        }
                    }

                    r.text_wrap(
                        &msg.text,
                        tx,
                        ty,
                        tw,
                        th,
                        11.8,
                        500,
                        Align::Left,
                        if user {
                            p.text.mul_a(a)
                        } else {
                            p.text.mul_a(0.94 * a)
                        },
                    );

                    // Whole bubble is a text-selection target; the copy button
                    // is pushed afterwards so it wins the hit test.
                    if interactive && cy + 2.0 >= list_y && cy + bh <= list_bottom {
                        app.hits.push((
                            Hit::ChatText(i),
                            Rect4::new(bx, cy, bw, bh),
                        ));
                    }

                    // Per-reply copy button. It only appears on hover so the
                    // bubble stays clean, and turns into a green check after
                    // the text has been copied.
                    if !user {
                        let copied = app
                            .chat_copied
                            .map(|(j, _)| j == i)
                            .unwrap_or(false);
                        let copy_hover = app.hover == Some(Hit::ChatCopy(i));
                        if copied || copy_hover {
                            let ccx = bx + bw + 16.0;
                            let ccy = cy + 14.0;
                            r.fill_circle(
                                ccx,
                                ccy,
                                10.0,
                                if copied {
                                    C_GREEN.with_a(0.20 * a)
                                } else {
                                    p.ov(0.12).mul_a(a)
                                },
                            );
                            if copied {
                                r.icon_check(ccx, ccy, 11.0, C_GREEN.mul_a(a), 1.7);
                            } else {
                                r.icon_copy(ccx, ccy, 11.0, p.text.mul_a(0.8 * a), 1.6);
                            }
                        }
                        if interactive && cy + 2.0 >= list_y && cy + 28.0 <= list_bottom {
                            app.hits.push((
                                Hit::ChatCopy(i),
                                Rect4::new(bx + bw + 2.0, cy + 2.0, 28.0, 26.0),
                            ));
                        }
                    }
                }
            }
            if bh > 0.0 {
                cy += bh + 8.0;
            }
        }
        if app.chat_pending {
            let bh = 34.0;
            let bg = p.ov(0.05).mul_a(a);
            r.fill_rrect(x, cy, 92.0, bh, 13.0, bg);
            let dots = ((app.bars * 3.0).sin() * 0.5 + 0.5) as f32;
            for i in 0..3 {
                let on = (app.bars * 4.0 + i as f32 * 0.9).sin() > -0.2;
                r.fill_circle(
                    x + 18.0 + i as f32 * 10.0,
                    cy + bh / 2.0,
                    if on { 2.6 } else { 1.8 },
                    p.muted.mul_a((0.45 + dots * 0.45) * a),
                );
            }
        }
    }
    r.pop_round_clip();
    chat_scrollbar(
        r,
        app,
        &p,
        px + pw - 7.0,
        list_y + 2.0,
        list_h - 4.0,
        a,
        interactive,
        false,
    );

    // Small confirmation pill after a reply was copied.
    if app.chat_copied.is_some() {
        let pw2 = 96.0;
        let bx = x + w - pw2;
        let by = list_bottom - 24.0;
        r.fill_rrect(bx, by, pw2, 20.0, 10.0, C_GREEN.with_a(0.16 * a));
        r.icon_check(bx + 14.0, by + 10.0, 10.0, C_GREEN.mul_a(a), 1.6);
        r.text_cy(
            "Скопировано",
            bx + 23.0,
            by + 10.0,
            pw2 - 27.0,
            9.2,
            600,
            Align::Left,
            C_GREEN.mul_a(a),
        );
    }

    // Bottom grip: drag it to make only the chat page taller or shorter.
    let grip_hover = app.hover == Some(Hit::ChatResize);
    let grip_y = py + ph - 8.0;
    let grip_col = if grip_hover {
        accent_color().mul_a(a)
    } else {
        p.ov(0.30).mul_a(a)
    };
    for i in -1..=1 {
        r.fill_circle(
            px + pw / 2.0 + i as f32 * 7.0,
            grip_y,
            if grip_hover { 2.1 } else { 1.6 },
            grip_col,
        );
    }
    if interactive {
        app.hits.push((
            Hit::ChatResize,
            Rect4::new(px + pw / 2.0 - 40.0, py + ph - 16.0, 80.0, 16.0),
        ));
    }
}

/// Draw and register the draggable scrollbar of either chat list.
/// Draggable-scrollbar thumb height: proportional to the visible fraction,
/// but never smaller than 26 px — and never larger than the track itself.
fn scrollbar_thumb_height(h: f32, max: f32) -> f32 {
    if !h.is_finite() || !max.is_finite() || h <= 0.0 {
        return h.max(0.0);
    }
    let min = h.min(26.0);
    (h * (h / (h + max.max(0.0)))).clamp(min, h)
}

fn chat_scrollbar(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    h: f32,
    a: f32,
    interactive: bool,
    history: bool,
) {
    let (scroll, max) = if history {
        (app.chat_hist_scroll, app.chat_hist_max_scroll)
    } else {
        (app.chat_scroll, app.chat_max_scroll)
    };
    if max <= 0.5 {
        if history {
            app.chat_hist_rect = Rect4::new(0.0, 0.0, 0.0, 0.0);
            app.chat_hist_thumb = 0.0;
        } else {
            app.chat_scroll_rect = Rect4::new(0.0, 0.0, 0.0, 0.0);
            app.chat_scroll_thumb = 0.0;
        }
        return;
    }
    let track = p.ov(0.08).mul_a(a);
    // `h` can briefly shrink below the usual 26 px thumb while the chat panel
    // is animating open; clamping to (26, h) would panic there.
    let thumb_h = scrollbar_thumb_height(h, max);
    let t = (scroll / max).clamp(0.0, 1.0);
    let ty = y + (h - thumb_h) * t;
    r.fill_rrect(x, y, 3.0, h, 1.5, track);
    let hot = if history {
        app.hover == Some(Hit::ChatHistoryScroll)
    } else {
        app.hover == Some(Hit::ChatScroll)
    };
    r.fill_rrect(
        x,
        ty,
        3.0,
        thumb_h,
        1.5,
        p.ov(if hot { 0.48 } else { 0.30 }).mul_a(a),
    );
    if history {
        app.chat_hist_rect = Rect4::new(x, y, 3.0, h);
        app.chat_hist_thumb = thumb_h;
    } else {
        app.chat_scroll_rect = Rect4::new(x, y, 3.0, h);
        app.chat_scroll_thumb = thumb_h;
    }
    if interactive {
        app.hits.push((
            if history {
                Hit::ChatHistoryScroll
            } else {
                Hit::ChatScroll
            },
            Rect4::new(x - 5.0, y, 14.0, h),
        ));
    }
}

/// Saved conversations, drawn over the message area.
fn chat_history_view(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    a: f32,
    interactive: bool,
) {
    r.fill_rrect(x - 2.0, y, w + 4.0, h, 12.0, p.ov(0.035).mul_a(a));
    r.text_cy(
        "ДИАЛОГИ",
        x + 8.0,
        y + 17.0,
        w - 46.0,
        9.4,
        700,
        Align::Left,
        p.dim.mul_a(a),
    );
    let close_cx = x + w - 15.0;
    if app.hover == Some(Hit::ChatHistoryClose) {
        r.fill_circle(close_cx, y + 17.0, 12.0, p.ov(0.11).mul_a(a));
    }
    r.icon_x(close_cx, y + 17.0, 11.0, p.muted.mul_a(a), 1.8);
    if interactive {
        app.hits.push((
            Hit::ChatHistoryClose,
            Rect4::new(close_cx - 13.0, y + 4.0, 26.0, 26.0),
        ));
    }

    let rows_y = y + 34.0;
    let row_h = 46.0;
    let view_h = (h - 38.0).max(20.0);
    app.chat_hist_max_scroll =
        (app.chats.len() as f32 * row_h - view_h + 6.0).max(0.0);
    app.chat_hist_scroll = app.chat_hist_scroll.clamp(0.0, app.chat_hist_max_scroll);
    app.chat_hist_scroll_target = app
        .chat_hist_scroll_target
        .clamp(0.0, app.chat_hist_max_scroll);
    let scroll = app.chat_hist_scroll;

    r.push_round_clip(x, rows_y, w, view_h, 6.0, 1.0);
    if app.chats.is_empty() {
        r.text_wrap(
            "Пока нет сохранённых диалогов.\nНапишите первое сообщение — оно сохранится автоматически.",
            x + 10.0,
            rows_y + 14.0,
            w - 20.0,
            view_h - 14.0,
            11.0,
            500,
            Align::Center,
            p.dim.mul_a(a),
        );
    }
    for (i, chat) in app.chats.iter().enumerate() {
        let cy = rows_y + i as f32 * row_h - scroll;
        if cy + row_h < rows_y - 2.0 || cy > rows_y + view_h + 2.0 {
            continue;
        }
        let row_hover = app.hover == Some(Hit::ChatPick(i));
        if row_hover {
            r.fill_rrect(x + 4.0, cy + 2.0, w - 8.0, row_h - 4.0, 9.0, p.ov(0.08).mul_a(a));
        }
        let current = chat.id == app.chat_id && !app.chat.is_empty();
        r.text_cy(
            &chat.title,
            x + 12.0,
            cy + 16.0,
            w - 58.0,
            11.2,
            600,
            Align::Left,
            if current {
                accent_color().mul_a(a)
            } else {
                p.text.mul_a(a)
            },
        );
        let sub = format!(
            "{} · {} сообщ.",
            crate::system::chat_age(chat.updated),
            chat.messages.len()
        );
        r.text_cy(
            &sub,
            x + 12.0,
            cy + 32.0,
            w - 58.0,
            9.2,
            500,
            Align::Left,
            p.muted.mul_a(a),
        );
        let del_cx = x + w - 18.0;
        let del_hover = app.hover == Some(Hit::ChatDelete(i));
        if del_hover {
            r.fill_circle(del_cx, cy + row_h / 2.0, 11.0, p.ov(0.12).mul_a(a));
        }
        r.icon_x(del_cx, cy + row_h / 2.0, 9.0, p.dim.mul_a(a), 1.6);
        if interactive {
            app.hits.push((
                Hit::ChatPick(i),
                Rect4::new(x + 4.0, cy + 2.0, w - 40.0, row_h - 4.0),
            ));
            app.hits.push((
                Hit::ChatDelete(i),
                Rect4::new(del_cx - 12.0, cy + row_h / 2.0 - 12.0, 24.0, 24.0),
            ));
        }
    }
    r.pop_round_clip();
    chat_scrollbar(
        r,
        app,
        p,
        x + w - 5.0,
        rows_y + 2.0,
        view_h - 4.0,
        a,
        interactive,
        true,
    );
}


fn api_mode_label(mode: crate::system::AiMode) -> &'static str {
    match mode {
        crate::system::AiMode::ChatCompletions => "Chat Completions",
        crate::system::AiMode::Responses => "Responses",
    }
}

#[allow(clippy::too_many_arguments)]
fn ai_field_row(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    value: &str,
    placeholder: &str,
    field: AiField,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    r.text_cy(
        label,
        x,
        y + 7.0,
        w,
        9.4,
        700,
        Align::Left,
        p.dim.mul_a(a),
    );
    let fy = y + 17.0;
    let fh = 36.0;
    let focused = app.ai_focus == Some(field);
    let hover = app.hover == Some(Hit::AiField(field));
    r.fill_rrect(
        x,
        fy,
        w,
        fh,
        12.0,
        p.ov(if focused { 0.10 } else if hover { 0.075 } else { 0.05 }).mul_a(a),
    );
    r.stroke_rrect(
        x + 0.5,
        fy + 0.5,
        w - 1.0,
        fh - 1.0,
        11.5,
        1.0,
        if focused {
            accent_color().with_a(0.55 * a)
        } else {
            p.ov(0.07).mul_a(a)
        },
        false,
    );

    let masked = if field == AiField::Key && !focused && !value.is_empty() {
        "•".repeat(value.chars().count().min(28))
    } else {
        value.to_string()
    };
    let shown = if masked.is_empty() { placeholder } else { masked.as_str() };
    let col = if value.is_empty() {
        p.dim.mul_a(0.9 * a)
    } else {
        p.text.mul_a(a)
    };
    let size = 10.8;
    let text_x = x + 10.0;
    let text_w = (w - 20.0).max(10.0);
    let line_y = fy + fh / 2.0 - size * 0.62;
    let full_w = r.text_width(&masked, size, 500);
    // Resolve a mouse caret request now that the field geometry is known.
    if let Some((crate::app::EditTarget::Ai, mx, _my, extend)) = app.pending_caret {
        if app.ai_focus == Some(field) {
            // Dragging past an edge keeps scrolling so text hidden to the left
            // or right can be selected too.
            if extend {
                let max_x = (full_w - text_w + 4.0).max(0.0);
                if mx < text_x {
                    app.ai_scroll_x = (app.ai_scroll_x - (text_x - mx).min(36.0)).max(0.0);
                } else if mx > text_x + text_w {
                    app.ai_scroll_x = (app.ai_scroll_x + (mx - text_x - text_w).min(36.0))
                        .min(max_x);
                }
            }
            let local = (mx - text_x + app.ai_scroll_x).clamp(0.0, full_w.max(0.0));
            let idx = r.text_index_at(&masked, 10_000.0, size * 2.0, size, 500, false, local, size * 0.62);
            app.ai_edit.place(idx, extend);
            app.pending_caret = None;
        }
    }
    let len = masked.chars().count();
    let caret = app.ai_edit.caret.min(len);
    // Every AI row shares one selection state. Only the focused row may clamp
    // it, otherwise an earlier shorter field (address, key, model) collapses a
    // Ctrl+A selection made in a later one before it is drawn.
    let caret_px = if focused {
        app.ai_edit.caret = caret;
        app.ai_edit.anchor = app.ai_edit.anchor.min(len);
        r.text_caret_x(&masked, size, 500, caret)
    } else {
        0.0
    };
    if focused {
        if caret_px - app.ai_scroll_x > text_w - 3.0 {
            app.ai_scroll_x = caret_px - (text_w - 3.0);
        } else if caret_px < app.ai_scroll_x {
            app.ai_scroll_x = caret_px;
        }
    } else {
        app.ai_scroll_x = 0.0;
    }
    app.ai_scroll_x = app.ai_scroll_x.clamp(0.0, (full_w - text_w + 4.0).max(0.0));
    let scroll_x = app.ai_scroll_x;

    r.push_round_clip(x + 2.0, fy + 2.0, w - 4.0, fh - 4.0, 10.0, a);
    if masked.is_empty() {
        r.text_cy(
            shown,
            text_x - scroll_x,
            fy + fh / 2.0,
            text_w + 20.0,
            size,
            500,
            Align::Left,
            col,
        );
    } else if !focused {
        // Unfocused fields show a trimmed preview; focusing reveals the whole
        // value with caret-follow horizontal scrolling.
        r.text_cy(
            &masked,
            text_x,
            fy + fh / 2.0,
            text_w,
            size,
            500,
            Align::Left,
            col,
        );
    } else {
        let (a0, b0) = app.ai_edit.range();
        for (rx, ry, rw, rh) in
            r.text_selection_rects(&masked, 10_000.0, size * 2.0, size, 500, false, a0, b0)
        {
            r.fill_rrect(
                text_x - scroll_x + rx,
                line_y + ry,
                rw.max(1.0),
                rh.max(size),
                2.0,
                accent_color().with_a(0.24 * a),
            );
        }
        r.text(
            &masked,
            text_x - scroll_x,
            line_y,
            full_w + 8.0,
            size * 1.5,
            size,
            500,
            Align::Left,
            col,
        );
    }
    if focused && (app.bars * 1.9).rem_euclid(1.0) < 0.55 {
        r.fill_rect(
            text_x - scroll_x + caret_px,
            fy + 9.0,
            1.5,
            18.0,
            accent_color().mul_a(a),
        );
    }
    r.pop_round_clip();
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        Hit::AiField(field),
        Rect4::new(x, fy, w, fh),
    );
}

/// Wrapped, vertically scrollable field for the long values (system prompt and
/// workspace path). Drawing the whole value across multiple lines makes
/// Ctrl+A and mouse selection cover the text instead of hiding it behind a
/// one-line horizontal scroll. Returns the height it consumed.
#[allow(clippy::too_many_arguments)]
fn ai_multiline_row(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    value: &str,
    placeholder: &str,
    field: AiField,
    max_h: f32,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) -> f32 {
    r.text_cy(
        label,
        x,
        y + 7.0,
        w,
        9.4,
        700,
        Align::Left,
        p.dim.mul_a(a),
    );
    let fy = y + 17.0;
    let focused = app.ai_focus == Some(field);
    let hover = app.hover == Some(Hit::AiField(field));
    let size = 10.8;
    let weight = 500;
    let pad_x = 10.0;
    let pad_y = 6.0;
    let text_x = x + pad_x;
    let text_w = (w - pad_x * 2.0).max(20.0);
    let shown = if value.is_empty() { placeholder } else { value };
    let col = if value.is_empty() {
        p.dim.mul_a(0.9 * a)
    } else {
        p.text.mul_a(a)
    };
    let (measured_h, _) = r.text_block_metrics(shown, text_w, size, weight);
    let fh = (measured_h + pad_y * 2.0).clamp(36.0, max_h.max(36.0));
    let inner_h = (fh - pad_y * 2.0).max(1.0);
    let max_scroll = (measured_h - inner_h).max(0.0);

    if focused {
        if let Some((crate::app::EditTarget::Ai, mx, my, extend)) = app.pending_caret {
            // Keep scrolling while the pointer is held past an edge so the
            // selection can reach text outside the visible block.
            if extend {
                if my < fy + pad_y {
                    app.ai_scroll_y =
                        (app.ai_scroll_y - ((fy + pad_y - my) * 0.7).min(30.0)).max(0.0);
                } else if my > fy + fh - pad_y {
                    app.ai_scroll_y =
                        (app.ai_scroll_y + ((my - (fy + fh - pad_y)) * 0.7).min(30.0))
                            .min(max_scroll);
                }
            }
            app.ai_scroll_y = app.ai_scroll_y.clamp(0.0, max_scroll);
            let local_x = (mx - text_x).clamp(0.0, text_w - 1.0);
            let local_y = (my - (fy + pad_y) + app.ai_scroll_y).clamp(0.0, measured_h.max(0.0));
            let idx =
                r.text_index_at(shown, text_w, 20_000.0, size, weight, true, local_x, local_y);
            app.ai_edit.place(idx, extend);
            app.pending_caret = None;
        }
    }
    let len = value.chars().count();
    // Shared selection: only the focused row may clamp it (see ai_field_row).
    let (caret_x, caret_y) = if focused {
        let caret = app.ai_edit.caret.min(len);
        app.ai_edit.caret = caret;
        app.ai_edit.anchor = app.ai_edit.anchor.min(len);
        let (cx, cy) = r.text_caret_pos(shown, text_w, 20_000.0, size, weight, true, caret);
        if cy + size * 1.5 > app.ai_scroll_y + inner_h {
            app.ai_scroll_y = cy + size * 1.5 - inner_h;
        } else if cy < app.ai_scroll_y {
            app.ai_scroll_y = cy;
        }
        app.ai_scroll_y = app.ai_scroll_y.clamp(0.0, max_scroll);
        (cx, cy)
    } else {
        (0.0, 0.0)
    };
    let scroll_y = if focused { app.ai_scroll_y } else { 0.0 };

    r.fill_rrect(
        x,
        fy,
        w,
        fh,
        12.0,
        p.ov(if focused {
            0.10
        } else if hover {
            0.075
        } else {
            0.05
        })
        .mul_a(a),
    );
    r.stroke_rrect(
        x + 0.5,
        fy + 0.5,
        w - 1.0,
        fh - 1.0,
        11.5,
        1.0,
        if focused {
            accent_color().with_a(0.55 * a)
        } else {
            p.ov(0.07).mul_a(a)
        },
        false,
    );
    r.push_round_clip(x + 2.0, fy + 2.0, w - 4.0, fh - 4.0, 10.0, a);
    if value.is_empty() {
        r.text_wrap(
            placeholder,
            text_x,
            fy + pad_y,
            text_w,
            fh,
            size,
            weight,
            Align::Left,
            p.dim.mul_a(0.9 * a),
        );
    } else {
        if focused {
            let (a0, b0) = app.ai_edit.range();
            if a0 < b0 {
                for (rx, ry, rw, rh) in
                    r.text_selection_rects(shown, text_w, 20_000.0, size, weight, true, a0, b0)
                {
                    r.fill_rrect(
                        text_x + rx,
                        fy + pad_y + ry - scroll_y,
                        rw.max(1.0),
                        rh.max(size),
                        2.0,
                        accent_color().with_a(0.24 * a),
                    );
                }
            }
        }
        r.text_wrap(
            shown,
            text_x,
            fy + pad_y - scroll_y,
            text_w,
            20_000.0,
            size,
            weight,
            Align::Left,
            col,
        );
    }
    if focused && (app.bars * 1.9).rem_euclid(1.0) < 0.55 {
        r.fill_rect(
            text_x + caret_x,
            fy + pad_y + caret_y - scroll_y + 1.0,
            1.6,
            size * 1.5,
            accent_color().mul_a(a),
        );
    }
    r.pop_round_clip();
    app.ai_scroll_max = max_scroll;
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        Hit::AiField(field),
        Rect4::new(x, fy, w, fh),
    );
    if focused && max_scroll > 0.5 {
        // Drawn last so this thin thumb wins over the field's own hit box.
        scrollbar_drag(
            r,
            app,
            p,
            crate::app::ScrollArea::Ai,
            x + w - 6.0,
            fy + pad_y,
            inner_h,
            scroll_y,
            max_scroll,
            a,
            interactive,
        );
    }
    17.0 + fh + 10.0
}

fn timer_view(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32, interactive: bool) {
    let _ = ph;
    let p = palette(app);
    if let Some(end) = app.timer_end {
        let remain = end.saturating_duration_since(std::time::Instant::now()).as_secs_f64();
        let total = app.timer_total.max(1.0);
        let frac = (1.0 - remain / total).clamp(0.0, 1.0) as f32;
        let center = px + pw / 2.0;

        // soft card around the countdown
        let cx = px + 18.0;
        let cy = py + 54.0;
        let cw = pw - 36.0;
        let ch = 166.0;
        r.fill_rrect(cx, cy, cw, ch, 18.0, p.ov(0.045).mul_a(a));
        r.stroke_rrect(cx + 0.5, cy + 0.5, cw - 1.0, ch - 1.0, 17.5, 1.0, p.ov(0.04).mul_a(a), false);

        r.text_cy("ТАЙМЕР", center - 100.0, py + 72.0, 200.0, 10.5, 700, Align::Center, p.dim.mul_a(a));

        let task = app.timer_task.clone();
        let clock = app.timer_clock;
        let time_cy = if let Some(task) = &task {
            r.text_cy(task, px + 30.0, py + 95.0, pw - 60.0, 14.5, 600, Align::Center, p.text.mul_a(a));
            if let Some((h, m)) = clock {
                r.text_cy(
                    &format!("до {}", app.clock_hm(h, m)),
                    center - 100.0,
                    py + 117.0,
                    200.0,
                    10.5,
                    500,
                    Align::Center,
                    p.muted.mul_a(a),
                );
            }
            py + 150.0
        } else {
            py + 134.0
        };

        let time = format_time(remain.ceil());
        r.text_cy(&time, center - 150.0, time_cy, 300.0, 42.0, 700, Align::Center, p.text.mul_a(a));

        let bx = center - 70.0;
        r.fill_rrect(bx, py + 184.0, 140.0, 3.0, 1.5, p.ov(0.13).mul_a(a));
        r.fill_rrect(bx, py + 184.0, (140.0 * frac).max(3.0), 3.0, 1.5, accent_color().mul_a(a));

        let bw = 104.0;
        let bh = 32.0;
        let bx2 = center - bw / 2.0;
        let by = py + 234.0;
        let hover = app.hover == Some(Hit::TimerCancel);
        r.fill_rrect(bx2, by, bw, bh, bh / 2.0, p.ov(if hover { 0.13 } else { 0.08 }).mul_a(a));
        r.text_cy("Отменить", bx2, by + bh / 2.0, bw, 12.0, 600, Align::Center, p.text.mul_a(a));
        if interactive {
            app.hits.push((Hit::TimerCancel, Rect4::new(bx2, by, bw, bh)));
        }
        return;
    }

    // ---- quick presets -------------------------------------------------
    r.text_cy("БЫСТРЫЙ ЗАПУСК", px + 18.0, py + 56.0, 220.0, 10.5, 700, Align::Left, p.dim.mul_a(a));
    let presets = [1u32, 3, 5, 10, 15, 30];
    let margin = 18.0;
    let gap = 10.0;
    let colw = (pw - margin * 2.0 - gap * 2.0) / 3.0;
    let rowh = 42.0;
    let y0 = py + 70.0;
    for (i, m) in presets.iter().enumerate() {
        let col = i % 3;
        let row = i / 3;
        let x = px + margin + col as f32 * (colw + gap);
        let y = y0 + row as f32 * (rowh + 10.0);
        let hit = Hit::TimerAdd(*m * 60);
        let hover = app.hover == Some(hit);
        r.fill_rrect(x, y, colw, rowh, 13.0, p.ov(if hover { 0.10 } else { 0.06 }).mul_a(a));
        r.stroke_rrect(x + 0.5, y + 0.5, colw - 1.0, rowh - 1.0, 12.5, 1.0, p.ov(0.05).mul_a(a), false);
        r.text_cy(
            &format!("{} min", m),
            x,
            y + rowh / 2.0,
            colw,
            12.8,
            600,
            Align::Center,
            p.text.mul_a(a),
        );
        if interactive {
            app.hits.push((hit, Rect4::new(x, y, colw, rowh)));
        }
    }

    divider(r, &p, px + 18.0, py + 178.0, pw - 36.0, a);

    // ---- custom clock time + task -------------------------------------
    r.text_cy("СВОЁ ВРЕМЯ И ЗАДАЧА", px + 18.0, py + 192.0, pw - 36.0, 10.5, 700, Align::Left, p.dim.mul_a(a));

    let fx = px + 18.0;
    let fw = pw - 36.0;
    let fy = py + 204.0;
    let fh = 44.0;
    let focused = app.timer_input_focused;
    let hovered = app.hover == Some(Hit::TimerInput);
    let fill = if focused {
        0.10
    } else if hovered {
        0.075
    } else {
        0.05
    };
    r.fill_rrect(fx, fy, fw, fh, 13.0, p.ov(fill).mul_a(a));
    let border = if focused {
        accent_color().with_a(0.55 * a)
    } else {
        p.ov(0.06).mul_a(a)
    };
    r.stroke_rrect(fx + 0.5, fy + 0.5, fw - 1.0, fh - 1.0, 12.5, 1.0, border, false);
    r.icon_timer(
        fx + 18.0,
        fy + fh / 2.0,
        13.0,
        if focused {
            accent_color().mul_a(a)
        } else {
            p.icon_dim.mul_a(a)
        },
    );

    // text area (kept clear of the little start button)
    let sbw = 58.0;
    let sbh = 30.0;
    let sbx = fx + fw - sbw - 6.0;
    let sby = fy + (fh - sbh) / 2.0;
    let tx = fx + 36.0;
    let tw = (sbx - 8.0 - tx).max(10.0);

    r.push_round_clip(fx + 2.0, fy + 2.0, fw - 4.0, fh - 4.0, 11.0, a);
    let blink = ((app.bars * 1.7) % 2.0) < 1.15;
    let size = 12.4;
    let line_y = fy + fh / 2.0 - size * 0.62;
    let text_w = r.text_width(&app.timer_input, size, 500);
    if let Some((crate::app::EditTarget::Timer, mx, _my, extend)) = app.pending_caret {
        let local = (mx - tx + app.timer_scroll_x).clamp(0.0, text_w.max(0.0));
        let idx = r.text_index_at(&app.timer_input, 10_000.0, size * 2.0, size, 500, false, local, size * 0.62);
        app.timer_edit.place(idx, extend);
        app.timer_scroll_x = 0.0;
        app.pending_caret = None;
    }
    let len = app.timer_input.chars().count();
    let caret = app.timer_edit.caret.min(len);
    app.timer_edit.caret = caret;
    app.timer_edit.anchor = app.timer_edit.anchor.min(len);
    let caret_px = r.text_caret_x(&app.timer_input, size, 500, caret);
    if focused {
        if caret_px - app.timer_scroll_x > tw - 3.0 {
            app.timer_scroll_x = caret_px - (tw - 3.0);
        } else if caret_px < app.timer_scroll_x {
            app.timer_scroll_x = caret_px;
        }
    } else {
        app.timer_scroll_x = 0.0;
    }
    app.timer_scroll_x = app.timer_scroll_x.clamp(0.0, (text_w - tw + 4.0).max(0.0));
    let scroll_x = app.timer_scroll_x;

    if app.timer_input.is_empty() {
        r.text_cy(
            "23:00 Постирать вещи",
            tx,
            fy + fh / 2.0,
            tw + 10.0,
            size,
            500,
            Align::Left,
            p.dim.mul_a(0.72 * a),
        );
        if focused && blink {
            r.fill_rect(
                tx,
                fy + fh / 2.0 - 10.0,
                1.7,
                20.0,
                accent_color().mul_a(0.9 * a),
            );
        }
    } else if !focused {
        // Unfocused fields show a trimmed preview; focusing reveals the whole
        // value with caret-follow horizontal scrolling.
        r.text_cy(
            &app.timer_input,
            tx,
            fy + fh / 2.0,
            tw,
            size,
            500,
            Align::Left,
            p.text.mul_a(a),
        );
    } else {
        let (a0, b0) = app.timer_edit.range();
        for (rx, ry, rw, rh) in
            r.text_selection_rects(&app.timer_input, 10_000.0, size * 2.0, size, 500, false, a0, b0)
        {
            r.fill_rrect(
                tx - scroll_x + rx,
                line_y + ry,
                rw.max(1.0),
                rh.max(size),
                2.0,
                accent_color().with_a(0.24 * a),
            );
        }
        r.text(
            &app.timer_input,
            tx - scroll_x,
            line_y,
            text_w + 8.0,
            size * 1.5,
            size,
            500,
            Align::Left,
            p.text.mul_a(a),
        );
        if focused && blink {
            let caret_x = tx - scroll_x + caret_px;
            r.fill_rect(
                caret_x,
                fy + fh / 2.0 - 10.0,
                1.7,
                20.0,
                accent_color().mul_a(0.9 * a),
            );
        }
    }
    r.pop_round_clip();

    let start_hover = app.hover == Some(Hit::TimerStart);
    let has_text = !app.timer_input.trim().is_empty();
    let sbg = if has_text {
        accent_color().with_a(if start_hover { 0.26 } else { 0.17 } * a)
    } else {
        p.ov(0.05).mul_a(a)
    };
    r.fill_rrect(sbx, sby, sbw, sbh, 10.0, sbg);
    r.text_cy(
        "Старт",
        sbx,
        sby + sbh / 2.0,
        sbw,
        11.0,
        700,
        Align::Center,
        if has_text {
            accent_color().mul_a(a)
        } else {
            p.dim.mul_a(0.7 * a)
        },
    );
    if interactive {
        app.hits.push((Hit::TimerInput, Rect4::new(fx, fy, fw, fh)));
        app.hits.push((Hit::TimerStart, Rect4::new(sbx, sby, sbw, sbh)));
    }

    let hint = if app.timer_input_error {
        "Не понял время. Напишите: 23:00 Постирать вещи"
    } else {
        "Например: 23:00 Постирать вещи · Enter"
    };
    r.text_cy(
        hint,
        fx,
        py + 262.0,
        fw,
        10.4,
        500,
        Align::Left,
        if app.timer_input_error {
            accent_color().mul_a(0.92 * a)
        } else {
            p.dim.mul_a(0.9 * a)
        },
    );
}

fn clip_preview(text: &str) -> String {
    let mut one = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = !one.is_empty();
        } else {
            if pending_space {
                one.push(' ');
                pending_space = false;
            }
            one.push(ch);
        }
    }
    if one.chars().count() > 78 {
        let mut s: String = one.chars().take(77).collect();
        s.push('…');
        s
    } else {
        one
    }
}

fn ago(at: SystemTime) -> String {
    let secs = at.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..=9 => "только что".to_string(),
        10..=59 => format!("{} сек назад", secs),
        60..=3599 => format!("{} мин назад", secs / 60),
        3600..=86_399 => format!("{} ч назад", secs / 3600),
        _ => format!("{} дн назад", secs / 86_400),
    }
}

fn clip_view(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32, interactive: bool) {
    let p = palette(app);
    let x = px + 16.0;
    let w = pw - 32.0;

    if app.clip_history.is_empty() {
        r.icon_clip(px + pw / 2.0, py + ph / 2.0 - 22.0, 30.0, p.ov(0.32).mul_a(a), 1.7);
        r.text_cy(
            "Здесь появится то, что вы скопируете",
            px + 20.0,
            py + ph / 2.0 + 14.0,
            pw - 40.0,
            12.4,
            500,
            Align::Center,
            p.muted.mul_a(a),
        );
        return;
    }

    // header: history size and a clear button
    r.text_cy(
        &format!("ИСТОРИЯ · {}", app.clip_history.len()),
        x,
        py + 60.0,
        w - 90.0,
        10.5,
        700,
        Align::Left,
        p.dim.mul_a(a),
    );
    let cb_w = 74.0;
    let cb_h = 22.0;
    let cb_x = px + pw - 16.0 - cb_w;
    let cb_y = py + 49.0;
    r.text_cy(
        "клик — копировать",
        x + 80.0,
        py + 60.0,
        cb_x - 10.0 - (x + 80.0),
        9.6,
        500,
        Align::Right,
        p.dim.mul_a(0.85 * a),
    );
    let cb_hover = app.hover == Some(Hit::ClearClip);
    r.fill_rrect(
        cb_x,
        cb_y,
        cb_w,
        cb_h,
        cb_h / 2.0,
        p.ov(if cb_hover { 0.12 } else { 0.06 }).mul_a(a),
    );
    r.text_cy("Очистить", cb_x, cb_y + cb_h / 2.0, cb_w, 10.6, 600, Align::Center, p.muted.mul_a(a));
    if interactive {
        app.hits.push((Hit::ClearClip, Rect4::new(cb_x, cb_y, cb_w, cb_h)));
    }

    let list_y = py + 78.0;
    let list_h = (py + ph - 12.0 - list_y).max(40.0);
    r.push_round_clip(px + 4.0, list_y, pw - 8.0, list_h, 10.0, 1.0);

    let row_h = 52.0;
    let row_gap = 8.0;
    let list_end = list_y + list_h;
    let mut y = list_y + 2.0 - app.clip_scroll;
    for i in 0..app.clip_history.len() {
        // Only paint what the viewport can actually show; the history may be long.
        if y + row_h < list_y || y > list_end {
            y += row_h + row_gap;
            continue;
        }
        let (text, at) = app.clip_history[i].clone();
        let image = App::clip_image_path(&text).map(str::to_string);
        if let Some(path) = image.as_deref() {
            r.ensure_file_thumb(path);
        }
        let hover = app.hover == Some(Hit::CopyHist(i));
        r.fill_rrect(x, y, w, row_h, 12.0, p.ov(if hover { 0.10 } else { 0.05 }).mul_a(a));
        if i == 0 {
            r.fill_rrect(x, y + 12.0, 3.0, row_h - 24.0, 1.5, accent_color().mul_a(0.85 * a));
        }
        if let Some(path) = image.as_deref() {
            r.fill_rrect(x + 10.0, y + 8.0, 36.0, 36.0, 8.0, p.ov(0.06).mul_a(a));
            r.draw_file_thumb(path, x + 10.0, y + 8.0, 36.0, 36.0, 8.0, a);
            if !r.file_thumb_known(path) {
                r.icon_file(x + 28.0, y + 26.0, 16.0, p.icon_dim.mul_a(a));
            }
            r.text(
                "Скриншот",
                x + 56.0,
                y + 8.0,
                w - 68.0,
                20.0,
                12.2,
                600,
                Align::Left,
                p.text.mul_a(a),
            );
            r.text(
                &format!("{} · изображение", ago(at)),
                x + 56.0,
                y + row_h - 20.0,
                w - 68.0,
                14.0,
                10.3,
                500,
                Align::Left,
                p.dim.mul_a(a),
            );
        } else {
            r.text(
                &clip_preview(&text),
                x + 12.0,
                y + 8.0,
                w - 24.0,
                20.0,
                12.2,
                500,
                Align::Left,
                p.text.mul_a(a),
            );
            let meta = format!("{} · {} симв.", ago(at), text.chars().count());
            r.text(
                &meta,
                x + 12.0,
                y + row_h - 20.0,
                w - 24.0,
                14.0,
                10.3,
                500,
                Align::Left,
                p.dim.mul_a(a),
            );
        }
        if interactive {
            visible_hit(app, true, list_y, list_h, Hit::CopyHist(i), Rect4::new(x, y, w, row_h));
        }
        y += row_h + row_gap;
    }
    r.pop_round_clip();

    let content_h = (app.clip_history.len() as f32 * (row_h + row_gap) - row_gap).max(0.0) + 2.0;
    app.clip_max_scroll = (content_h - list_h).max(0.0);
    app.clip_scroll = app.clip_scroll.clamp(0.0, app.clip_max_scroll);
    app.clip_scroll_target = app.clip_scroll_target.clamp(0.0, app.clip_max_scroll);
    let (scroll, max) = (app.clip_scroll, app.clip_max_scroll);
    scrollbar_drag(
        r,
        app,
        &p,
        crate::app::ScrollArea::Clip,
        px + pw - 7.0,
        list_y,
        list_h,
        scroll,
        max,
        a,
        interactive,
    );
}

fn note_pill_label(text: &str) -> String {
    let Some(line) = text.lines().map(str::trim).find(|l| !l.is_empty()) else {
        return "Новая заметка".to_string();
    };
    let mut out: String = line.chars().take(30).collect();
    if line.chars().count() > 30 {
        out.push('…');
    }
    out
}

fn notes_view(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32, interactive: bool) {
    let p = palette(app);
    let x = px + 16.0;
    let w = pw - 32.0;

    // ---- note pills + new note -------------------------------------
    let pills_y = py + 55.0;
    let pill_h = 26.0;
    let gap = 6.0;
    let plus_w = 28.0;
    let strip_w = (w - plus_w - gap).max(80.0);
    let pill_w = 104.0f32;
    let n = app.notes.len();
    let labels: Vec<String> = app.notes.iter().map(|note| note_pill_label(&note.text)).collect();
    let total_w = (n as f32 * (pill_w + gap) - gap).max(0.0);
    app.note_pills_max = (total_w - strip_w).max(0.0);
    // Keep the selected pill in view, then clamp after the user scrolls.
    let sel_start = app.note_sel as f32 * (pill_w + gap);
    let sel_end = sel_start + pill_w;
    if sel_start < app.note_pills_offset {
        app.note_pills_offset = sel_start;
    } else if sel_end > app.note_pills_offset + strip_w {
        app.note_pills_offset = sel_end - strip_w;
    }
    app.note_pills_offset = app.note_pills_offset.clamp(0.0, app.note_pills_max);
    app.note_pills_rect = Rect4::new(x, pills_y, strip_w, pill_h);

    r.push_round_clip(x - 2.0, pills_y - 2.0, strip_w + 4.0, pill_h + 4.0, pill_h / 2.0, a);
    for (idx, label) in labels.iter().enumerate() {
        let cx = x + idx as f32 * (pill_w + gap) - app.note_pills_offset;
        if cx + pill_w < x - 4.0 || cx > x + strip_w + 4.0 {
            continue;
        }
        let active = idx == app.note_sel;
        let hover = app.hover == Some(Hit::NotePick(idx));
        let fill = if active {
            accent_color().mul_a(0.20 * a)
        } else if hover {
            p.ov(0.09).mul_a(a)
        } else {
            p.ov(0.05).mul_a(a)
        };
        r.fill_rrect(cx, pills_y, pill_w, pill_h, pill_h / 2.0, fill);
        if active {
            r.fill_circle(cx + 13.0, pills_y + pill_h / 2.0, 2.5, accent_color().mul_a(a));
        }
        r.text_cy(
            label,
            cx + if active { 20.0 } else { 11.0 },
            pills_y + pill_h / 2.0,
            pill_w - if active { 26.0 } else { 18.0 },
            10.8,
            600,
            Align::Left,
            if active { p.text.mul_a(a) } else { p.muted.mul_a(a) },
        );
        if interactive {
            app.hits
                .push((Hit::NotePick(idx), Rect4::new(cx, pills_y, pill_w, pill_h)));
        }
    }
    r.pop_round_clip();

    let plus_x = x + strip_w + gap;
    let plus_hover = app.hover == Some(Hit::NoteNew);
    r.fill_circle(
        plus_x + plus_w / 2.0,
        pills_y + pill_h / 2.0,
        plus_w / 2.0,
        p.ov(if plus_hover { 0.12 } else { 0.06 }).mul_a(a),
    );
    r.icon_plus(
        plus_x + plus_w / 2.0,
        pills_y + pill_h / 2.0,
        13.0,
        p.muted.mul_a(a),
        1.7,
    );
    if interactive {
        app.hits.push((
            Hit::NoteNew,
            Rect4::new(plus_x, pills_y, plus_w, pill_h),
        ));
    }

    // ---- editor ------------------------------------------------------
    let card_y = py + 91.0;
    let card_h = (ph - 144.0).max(46.0);
    let card_hover = app.hover == Some(Hit::NoteEditor);
    let border = if app.note_focused {
        accent_color().mul_a(0.55 * a)
    } else if card_hover {
        p.ov(0.16).mul_a(a)
    } else {
        p.ov(0.08).mul_a(a)
    };
    r.fill_rrect(x, card_y, w, card_h, 14.0, p.ov(0.045).mul_a(a));
    r.stroke_rrect(
        x + 0.5,
        card_y + 0.5,
        w - 1.0,
        card_h - 1.0,
        13.5,
        1.0,
        border,
        false,
    );
    if interactive {
        app.hits
            .push((Hit::NoteEditor, Rect4::new(x, card_y, w, card_h)));
    }

    let pad = 14.0;
    let tx = x + pad;
    let ty = card_y + pad;
    let text_w = (w - pad * 2.0 - 4.0).max(20.0);
    let view_h = (card_h - pad * 2.0).max(12.0);
    let text = app
        .notes
        .get(app.note_sel)
        .map(|n| n.text.clone())
        .unwrap_or_default();
    let (text_h, _) = r.text_block_metrics(&text, text_w, 12.6, 500);
    app.note_max_scroll = (text_h - view_h + 6.0).max(0.0);
    // Resolve a mouse caret request with the same wrapped layout.
    if let Some((crate::app::EditTarget::Note, mx, my, extend)) = app.pending_caret {
        // Clamp instead of rejecting so dragging past the edge of the card
        // still extends the selection to the nearest character.
        let local_x = (mx - tx).clamp(0.0, text_w - 1.0);
        let local_y = (my - ty + app.note_scroll).clamp(0.0, text_h.max(0.0));
        let idx = r.text_index_at(&text, text_w, 20000.0, 12.6, 500, true, local_x, local_y);
        app.note_edit.place(idx, extend);
        app.note_follow = true;
        app.pending_caret = None;
    }
    let len = text.chars().count();
    let caret = app.note_edit.caret.min(len);
    app.note_edit.caret = caret;
    app.note_edit.anchor = app.note_edit.anchor.min(len);
    let (caret_x, caret_y) =
        r.text_caret_pos(&text, text_w, 20000.0, 12.6, 500, true, caret);
    if app.note_focused && app.note_follow {
        // Keep a little air below the caret, like a native editor.
        let target = (caret_y + 22.0 - view_h).clamp(0.0, app.note_max_scroll);
        if caret_y - app.note_scroll > view_h - 18.0 || caret_y < app.note_scroll {
            app.note_scroll = target;
        }
    }
    app.note_scroll = app.note_scroll.clamp(0.0, app.note_max_scroll);

    r.push_round_clip(tx - 2.0, ty - 2.0, text_w + 4.0, view_h + 4.0, 8.0, 1.0);
    if text.is_empty() {
        r.text_wrap(
            "Пишите здесь. Всё сохранится автоматически.",
            tx,
            ty,
            text_w,
            40.0,
            12.3,
            500,
            Align::Left,
            p.dim.mul_a(0.85 * a),
        );
    } else {
        let (a0, b0) = app.note_edit.range();
        for (rx, ry, rw, rh) in
            r.text_selection_rects(&text, text_w, 20000.0, 12.6, 500, true, a0, b0)
        {
            r.fill_rrect(
                tx + rx,
                ty - app.note_scroll + ry,
                rw.max(1.0),
                rh.max(12.6),
                2.0,
                accent_color().with_a(0.24 * a),
            );
        }
        r.text_wrap(
            &text,
            tx,
            ty - app.note_scroll,
            text_w,
            20000.0,
            12.6,
            500,
            Align::Left,
            p.text.mul_a(a),
        );
    }
    if app.note_focused && (app.bars * 1.8).rem_euclid(1.0) < 0.55 {
        let cy = ty + caret_y - app.note_scroll;
        r.fill_rect(tx + caret_x, cy + 1.0, 1.6, 16.5, accent_color().mul_a(a));
    }
    r.pop_round_clip();
    let (scroll, max) = (app.note_scroll, app.note_max_scroll);
    scrollbar_drag(
        r,
        app,
        &p,
        crate::app::ScrollArea::Notes,
        x + w - 6.0,
        ty,
        view_h,
        scroll,
        max,
        a,
        interactive,
    );

    // ---- bottom toolbar ---------------------------------------------
    let by = py + ph - 43.0;
    let bh = 28.0;
    let fy = by + bh / 2.0;

    let trash_cx = px + pw - 30.0;
    let remind_w = 104.0;
    // "Напомнить" sits right next to the trash now that the dead
    // formatting and copy buttons are gone.
    let remind_x = trash_cx - 14.0 - 8.0 - remind_w;
    let remind_hover = app.hover == Some(Hit::NoteRemind);
    r.fill_rrect(
        remind_x,
        by,
        remind_w,
        bh,
        bh / 2.0,
        p.ov(if remind_hover { 0.11 } else { 0.055 }).mul_a(a),
    );
    r.icon_timer(remind_x + 16.0, fy, 15.0, accent_color().mul_a(a));
    r.text_cy(
        "Напомнить",
        remind_x + 27.0,
        fy,
        remind_w - 34.0,
        10.7,
        600,
        Align::Left,
        p.text.mul_a(a),
    );
    if interactive {
        app.hits.push((
            Hit::NoteRemind,
            Rect4::new(remind_x, by, remind_w, bh),
        ));
    }

    let hover = app.hover == Some(Hit::NoteDelete);
    if hover {
        r.fill_circle(trash_cx, fy, 14.0, p.ov(0.11).mul_a(a));
    }
    r.icon_trash(trash_cx, fy, 15.0, Color::rgb(0xFF6B6B).mul_a(0.9 * a));
    if interactive {
        app.hits.push((
            Hit::NoteDelete,
            Rect4::new(trash_cx - 14.0, fy - 14.0, 28.0, 28.0),
        ));
    }
}

fn file_ext(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_uppercase())
        .unwrap_or_default()
        .chars()
        .take(4)
        .collect()
}

fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "PNG" | "JPG" | "JPEG" | "GIF" | "BMP" | "WEBP" | "HEIC" | "AVIF" | "TIFF" | "TIF" | "ICO"
    )
}

fn file_tile_color(ext: &str) -> Color {
    match ext {
        "PDF" => Color::rgb(0xE5484D),
        "TXT" | "LOG" | "MD" | "INI" | "CFG" => Color::rgb(0x8E8E93),
        "DOC" | "DOCX" | "RTF" => Color::rgb(0x2B579A),
        "XLS" | "XLSX" | "CSV" => Color::rgb(0x217346),
        "PPT" | "PPTX" => Color::rgb(0xD24726),
        "ZIP" | "RAR" | "7Z" | "TAR" | "GZ" => Color::rgb(0x9B7A43),
        "WAV" | "MP3" | "FLAC" | "OGG" | "M4A" | "AAC" => Color::rgb(0xFF9F0A),
        "MP4" | "MOV" | "MKV" | "WEBM" | "AVI" => Color::rgb(0x7B61FF),
        "EXE" | "MSI" => Color::rgb(0x5B5B62),
        _ => Color::rgb(0x4A4A52),
    }
}

fn files_view(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32, interactive: bool) {
    let p = palette(app);
    let margin = 16.0;
    let gap = 10.0;
    let w = pw - margin * 2.0;
    let cw = (w - gap * 2.0) / 3.0;
    let card_y = py + 52.0;
    let card_h = 150.0;

    if app.files.is_empty() {
        let box_y = py + 54.0;
        let box_h = (ph - 70.0).max(120.0);
        r.stroke_rrect(
            px + margin,
            box_y,
            w,
            box_h,
            18.0,
            1.3,
            p.ov(0.16).mul_a(a),
            true,
        );
        r.icon_folder_plus(px + pw / 2.0, box_y + box_h / 2.0 - 28.0, 27.0, p.ov(0.32).mul_a(a));
        r.text_cy(
            "Перетяните файлы сюда",
            px + margin + 16.0,
            box_y + box_h / 2.0 + 12.0,
            w - 32.0,
            12.8,
            500,
            Align::Center,
            p.muted.mul_a(a),
        );
        r.text_cy(
            "Карточки появятся здесь",
            px + margin + 16.0,
            box_y + box_h / 2.0 + 32.0,
            w - 32.0,
            10.4,
            500,
            Align::Center,
            p.dim.mul_a(a),
        );
        return;
    }

    let pages = app.file_page_count().max(1);
    app.file_page = app.file_page.min(pages - 1);
    let order: Vec<usize> = app.files.iter().enumerate().rev().map(|(i, _)| i).collect();
    let start = app.file_page * FILES_PER_PAGE;

    for slot in 0..FILES_PER_PAGE {
        let Some(&idx) = order.get(start + slot) else {
            break;
        };
        let path = app.files[idx].clone();
        let meta = crate::system::file_meta(&path);
        let name = meta.name.clone();
        let ext = file_ext(&name);
        let x = px + margin + slot as f32 * (cw + gap);
        let card_rect = Rect4::new(x, card_y, cw, card_h);
        let hover = app.hover == Some(Hit::FileRow(idx));
        r.fill_rrect(
            x,
            card_y,
            cw,
            card_h,
            16.0,
            p.ov(if hover { 0.09 } else { 0.045 }).mul_a(a),
        );

        let tile = 82.0;
        let tx = x + (cw - tile) / 2.0;
        let ty = card_y + 12.0;
        if is_image_ext(&ext) {
            r.fill_rrect(tx, ty, tile, tile, 14.0, Color::rgb(0xF3F3F5).mul_a(a));
            r.ensure_file_thumb(&path);
            if r.file_thumb_known(&path) {
                r.draw_file_thumb(&path, tx + 5.0, ty + 5.0, tile - 10.0, tile - 10.0, 10.0, a);
            } else {
                r.text_cy(
                    &ext,
                    tx,
                    ty + tile / 2.0,
                    tile,
                    19.0,
                    800,
                    Align::Center,
                    Color::rgba(0x000000, 0.32).mul_a(a),
                );
            }
        } else {
            let color = file_tile_color(&ext);
            r.fill_rrect(tx, ty, tile, tile, 14.0, color.mul_a(a));
            // Folded top-right corner, like a paper sheet.
            if let Ok(g) = r.path(|b| {
                let fold = 20.0;
                b.m(tx + tile - fold, ty);
                b.l(tx + tile, ty);
                b.l(tx + tile, ty + fold);
                b.close();
            }) {
                r.fill_path(&g, Color::rgba(0x000000, 0.16 * a));
            }
            r.text_cy(
                if ext.is_empty() { "FILE" } else { &ext },
                tx,
                ty + tile / 2.0 + 1.0,
                tile,
                18.0,
                800,
                Align::Center,
                Color::rgb(0xFFFFFF).mul_a(a),
            );
        }

        r.text(
            &name,
            x + 8.0,
            card_y + 100.0,
            cw - 16.0,
            17.0,
            11.0,
            600,
            Align::Center,
            p.text.mul_a(a),
        );
        let detail = if meta.size > 0 {
            format!("{} · {}", crate::system::format_bytes(meta.size), meta.date)
        } else {
            meta.date.clone()
        };
        if !detail.is_empty() {
            r.text(
                &detail,
                x + 8.0,
                card_y + 118.0,
                cw - 16.0,
                14.0,
                9.6,
                500,
                Align::Center,
                p.dim.mul_a(a),
            );
        }

        // Remove button in the corner; the file on disk is not touched.
        let del = Rect4::new(x + cw - 26.0, card_y + 6.0, 22.0, 22.0);
        let del_hover = app.hover == Some(Hit::FileDelete(idx));
        r.fill_circle(
            del.cx(),
            del.cy(),
            10.0,
            p.ov(if del_hover { 0.16 } else { 0.05 }).mul_a(a),
        );
        r.icon_x(del.cx(), del.cy(), 9.5, p.icon_dim.mul_a(a), 1.5);

        if interactive {
            app.hits.push((Hit::FileRow(idx), card_rect));
            app.hits.push((Hit::FileDelete(idx), del));
        }
    }

    // ---- bottom toolbar ------------------------------------------------
    let by = py + ph - 84.0;
    let bh = 34.0;
    let clear_w = 108.0;
    let drag_w = w - clear_w - 8.0;
    let drag_hover = app.hover == Some(Hit::FileDragAll);
    r.fill_rrect(
        px + margin,
        by,
        drag_w,
        bh,
        17.0,
        p.ov(if drag_hover { 0.12 } else { 0.07 }).mul_a(a),
    );
    let gx = px + margin + 17.0;
    for row in 0..3 {
        for col in 0..2 {
            r.fill_circle(
                gx + col as f32 * 4.6,
                by + bh / 2.0 - 4.6 + row as f32 * 4.6,
                1.15,
                p.icon_dim.mul_a(0.9 * a),
            );
        }
    }
    let drag_label = format!("Перетащить все {}", app.files.len());
    r.text_cy(
        &drag_label,
        gx + 12.0,
        by + bh / 2.0,
        drag_w - 18.0 - (gx - px - margin) - 8.0,
        11.2,
        600,
        Align::Center,
        p.text.mul_a(a),
    );

    let clear_x = px + margin + drag_w + 8.0;
    let clear_hover = app.hover == Some(Hit::ClearClip);
    let clear_rect = Rect4::new(clear_x, by, clear_w, bh);
    r.fill_rrect(
        clear_x,
        by,
        clear_w,
        bh,
        17.0,
        p.ov(if clear_hover { 0.12 } else { 0.05 }).mul_a(a),
    );
    r.icon_trash(clear_x + clear_w - 19.0, by + bh / 2.0, 12.5, p.icon_dim.mul_a(a));
    r.text_cy(
        "Очистить",
        clear_x + 10.0,
        by + bh / 2.0,
        clear_w - 32.0,
        10.8,
        600,
        Align::Center,
        p.muted.mul_a(a),
    );
    if interactive {
        app.hits.push((Hit::FileDragAll, Rect4::new(px + margin, by, drag_w, bh)));
        app.hits.push((Hit::FileClear, clear_rect));
    }

    // ---- pager ---------------------------------------------------------
    if pages > 1 {
        let pag_cy = py + ph - 25.0;
        let pag_cx = px + pw / 2.0;
        let prev = Rect4::new(pag_cx - 70.0, pag_cy - 13.0, 26.0, 26.0);
        let next = Rect4::new(pag_cx + 44.0, pag_cy - 13.0, 26.0, 26.0);
        let prev_hover = app.hover == Some(Hit::FilePrev);
        let next_hover = app.hover == Some(Hit::FileNext);
        if app.file_page > 0 {
            r.icon_prev(prev.cx(), prev.cy(), 12.0, p.text.mul_a(if prev_hover { a } else { 0.7 * a }));
        } else {
            r.icon_prev(prev.cx(), prev.cy(), 12.0, p.dim.mul_a(0.4 * a));
        }
        if app.file_page + 1 < pages {
            r.icon_next(next.cx(), next.cy(), 12.0, p.text.mul_a(if next_hover { a } else { 0.7 * a }));
        } else {
            r.icon_next(next.cx(), next.cy(), 12.0, p.dim.mul_a(0.4 * a));
        }
        let dots_w = (pages as f32 - 1.0) * 10.0;
        for i in 0..pages {
            let dx = pag_cx - dots_w / 2.0 + i as f32 * 10.0;
            let active = i == app.file_page;
            r.fill_circle(
                dx,
                pag_cy,
                if active { 3.0 } else { 2.2 },
                if active {
                    accent_color().mul_a(a)
                } else {
                    p.ov(0.22).mul_a(a)
                },
            );
        }
        if interactive {
            if app.file_page > 0 {
                app.hits.push((Hit::FilePrev, prev));
            }
            if app.file_page + 1 < pages {
                app.hits.push((Hit::FileNext, next));
            }
        }
    }
}

fn weather_view(
    r: &mut Renderer,
    app: &mut App,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    a: f32,
    interactive: bool,
) {
    let p = palette(app);
    let margin = 14.0;
    let left = px + margin;
    let top = py + 52.0;
    let content_w = pw - margin * 2.0;

    // The page only appears once the island has almost reached its final
    // height, so the cards never peek through the pill while it grows.
    if ph < 320.0 {
        return;
    }

    let content_h = 304.0;
    let hero_w = 118.0;
    let gap = 8.0;
    let right_x = left + hero_w + gap;
    let right_w = content_w - hero_w - gap;

    // ---- city + refresh, both live on the blue card ---------------------
    let Some(w) = app.weather.clone() else {
        weather_empty_state(r, app, &p, left, top, content_w, content_h, a, interactive);
        return;
    };

    weather_hero(
        r,
        app,
        &p,
        &w,
        left,
        top,
        hero_w,
        content_h,
        a,
        interactive,
    );

    // ---- hourly / weekly strip -----------------------------------------
    let hourly_y = top;
    let hourly_h = 88.0;
    weather_card(r, &p, right_x, hourly_y, right_w, hourly_h, a);
    r.text_cy(
        "ПРОГНОЗ",
        right_x + 10.0,
        hourly_y + 14.0,
        80.0,
        7.2,
        700,
        Align::Left,
        p.dim.mul_a(a),
    );

    let seg_w = 92.0;
    let seg_x = right_x + right_w - seg_w - 8.0;
    let seg_y = hourly_y + 7.0;
    r.fill_rrect(seg_x, seg_y, seg_w, 22.0, 11.0, p.ov(0.06).mul_a(a));
    for (i, (label, week)) in [("Часы", false), ("Неделя", true)].into_iter().enumerate() {
        let sx = seg_x + 2.0 + i as f32 * (seg_w - 4.0) / 2.0;
        let sw = (seg_w - 4.0) / 2.0;
        if app.weather_week == week {
            r.fill_rrect(
                sx,
                seg_y + 2.0,
                sw,
                18.0,
                9.0,
                p.ov(0.16).mul_a(a),
            );
        }
        r.text_cy(
            label,
            sx,
            seg_y + 11.0,
            sw,
            7.6,
            600,
            Align::Center,
            if app.weather_week == week {
                p.text.mul_a(a)
            } else {
                p.muted.mul_a(a)
            },
        );
        if interactive {
            app.hits.push((
                Hit::WeatherWeek(week),
                Rect4::new(sx, seg_y, sw, 22.0),
            ));
        }
    }

    let slots_y = hourly_y + 32.0;
    let slots_h = hourly_h - 38.0;
    if !app.weather_week && !w.hourly.is_empty() {
        let n = w.hourly.len().min(8).max(1) as f32;
        let col_w = (right_w - 12.0) / n;
        for (i, hour) in w.hourly.iter().take(8).enumerate() {
            let cx = right_x + 6.0 + col_w * (i as f32 + 0.5);
            if i == 0 {
                r.fill_rrect(
                    cx - col_w / 2.0 + 1.0,
                    slots_y,
                    col_w - 2.0,
                    slots_h,
                    9.0,
                    p.ov(0.065).mul_a(a),
                );
            }
            r.text_cy(
                &hour.label,
                cx - col_w / 2.0,
                slots_y + 8.0,
                col_w,
                6.4,
                600,
                Align::Center,
                if i == 0 {
                    p.text.mul_a(a)
                } else {
                    p.muted.mul_a(a)
                },
            );
            draw_weather_icon(
                r,
                weather::icon_for(hour.code, true),
                cx,
                slots_y + 23.0,
                17.0,
                p.text.mul_a(0.94 * a),
            );
            weather_temp_cy(
                r,
                &temp_text(hour.temp),
                cx - col_w / 2.0,
                slots_y + 36.0,
                col_w,
                8.6,
                700,
                Align::Center,
                p.text.mul_a(a),
            );
            let precip_col = if hour.precip >= 50.0 {
                C_RAIN.mul_a(a)
            } else {
                p.dim.mul_a(a)
            };
            r.text_cy(
                &format!("{:.0}%", hour.precip),
                cx - col_w / 2.0,
                slots_y + 47.0,
                col_w,
                6.6,
                600,
                Align::Center,
                precip_col,
            );
        }
    } else if !w.daily.is_empty() {
        let n = w.daily.len().min(7).max(1) as f32;
        let col_w = (right_w - 12.0) / n;
        for (i, day) in w.daily.iter().take(7).enumerate() {
            let cx = right_x + 6.0 + col_w * (i as f32 + 0.5);
            if i == 0 {
                r.fill_rrect(
                    cx - col_w / 2.0 + 1.0,
                    slots_y,
                    col_w - 2.0,
                    slots_h,
                    9.0,
                    p.ov(0.065).mul_a(a),
                );
            }
            r.text_cy(
                &day.label,
                cx - col_w / 2.0,
                slots_y + 8.0,
                col_w,
                6.4,
                600,
                Align::Center,
                if i == 0 {
                    p.text.mul_a(a)
                } else {
                    p.muted.mul_a(a)
                },
            );
            draw_weather_icon(
                r,
                weather::icon_for(day.code, true),
                cx,
                slots_y + 23.0,
                17.0,
                p.text.mul_a(0.94 * a),
            );
            weather_temp_cy(
                r,
                &temp_text(day.high),
                cx - col_w / 2.0,
                slots_y + 35.0,
                col_w,
                8.4,
                700,
                Align::Center,
                p.text.mul_a(a),
            );
            weather_temp_cy(
                r,
                &temp_text(day.low),
                cx - col_w / 2.0,
                slots_y + 46.0,
                col_w,
                7.4,
                500,
                Align::Center,
                p.dim.mul_a(a),
            );
        }
    }

    // ---- six detail cards, two columns ---------------------------------
    let grid_y = hourly_y + hourly_h + gap;
    let col_gap = 8.0;
    let card_w = (right_w - col_gap) / 2.0;
    let card_h = 64.0;
    let row_gap = 8.0;
    let trend_word = match w.pressure_trend {
        1 => "растёт",
        -1 => "падает",
        _ => "ровно",
    };

    for i in 0..6 {
        let cx = right_x + (i % 2) as f32 * (card_w + col_gap);
        let cy = grid_y + (i / 2) as f32 * (card_h + row_gap);
        weather_card(r, &p, cx, cy, card_w, card_h, a);
        let ix = cx + 9.0;
        let iw = card_w - 18.0;

        match i {
            // wind
            0 => {
                weather_label(r, &p, "ВЕТЕР", ix, cy + 10.0, iw, a);
                r.text_cy(
                    &format!("{} м/с", ru_num(w.wind_speed, 1)),
                    ix,
                    cy + 26.0,
                    iw - 28.0,
                    14.5,
                    750,
                    Align::Left,
                    p.text.mul_a(a),
                );
                r.text_cy(
                    &format!(
                        "{} · порывы {}",
                        weather::wind_label(w.wind_dir),
                        ru_num(w.wind_gust, 1)
                    ),
                    ix,
                    cy + 48.0,
                    iw - 28.0,
                    7.2,
                    500,
                    Align::Left,
                    p.muted.mul_a(a),
                );
                draw_compass(
                    r,
                    cx + card_w - 20.0,
                    cy + 34.0,
                    12.0,
                    w.wind_dir,
                    p.ov(0.16).mul_a(a),
                    C_LAV.mul_a(a),
                );
            }
            // humidity
            1 => {
                weather_label(r, &p, "ВЛАЖНОСТЬ", ix, cy + 10.0, iw, a);
                r.text_cy(
                    &format!("{:.0}%", w.humidity),
                    ix,
                    cy + 25.0,
                    iw,
                    18.0,
                    750,
                    Align::Left,
                    p.text.mul_a(a),
                );
                r.fill_rrect(ix, cy + 40.0, iw, 4.0, 2.0, p.ov(0.10).mul_a(a));
                r.fill_rrect(
                    ix,
                    cy + 40.0,
                    (iw * (w.humidity / 100.0).clamp(0.0, 1.0)).max(2.0),
                    4.0,
                    2.0,
                    C_GREEN.mul_a(a),
                );
                weather_temp_cy(
                    r,
                    &format!("точка росы {}", temp_text(w.dew)),
                    ix,
                    cy + 53.0,
                    iw,
                    7.2,
                    500,
                    Align::Left,
                    p.muted.mul_a(a),
                );
            }
            // pressure
            2 => {
                weather_label(r, &p, "ДАВЛЕНИЕ", ix, cy + 10.0, iw, a);
                r.text_cy(
                    &format!("{:.0}", w.pressure),
                    ix,
                    cy + 25.0,
                    iw - 34.0,
                    18.0,
                    750,
                    Align::Left,
                    p.text.mul_a(a),
                );
                draw_pressure_gauge(
                    r,
                    cx + card_w - 22.0,
                    cy + 34.0,
                    13.0,
                    ((w.pressure - 720.0) / 80.0).clamp(0.0, 1.0),
                    p.ov(0.14).mul_a(a),
                    C_RAIN.mul_a(a),
                );
                r.text_cy(
                    &format!("мм рт. ст. · {trend_word}"),
                    ix,
                    cy + 53.0,
                    iw,
                    7.0,
                    500,
                    Align::Left,
                    p.muted.mul_a(a),
                );
            }
            // sun
            3 => {
                weather_label(r, &p, "СОЛНЦЕ", ix, cy + 10.0, iw, a);
                draw_sun_arc(
                    r,
                    cx + card_w / 2.0,
                    cy + 42.0,
                    26.0,
                    w.sun_pos,
                    p.dim.mul_a(0.7 * a),
                    C_YELLOW.mul_a(a),
                    p.ov(0.08).mul_a(a),
                );
                r.text_cy(
                    &format!("↑ {}", w.sunrise),
                    ix,
                    cy + 52.0,
                    iw,
                    7.0,
                    600,
                    Align::Left,
                    p.muted.mul_a(a),
                );
                r.text_cy(
                    &format!("↓ {}", w.sunset),
                    ix,
                    cy + 52.0,
                    iw,
                    7.0,
                    600,
                    Align::Right,
                    p.muted.mul_a(a),
                );
            }
            // precipitation
            4 => {
                weather_label(r, &p, "ОСАДКИ", ix, cy + 10.0, iw, a);
                r.text_cy(
                    &format!("{} мм за сутки", ru_num(w.daily.first().map(|d| d.precip).unwrap_or(0.0), 1)),
                    ix,
                    cy + 22.0,
                    iw,
                    9.2,
                    700,
                    Align::Left,
                    p.text.mul_a(a),
                );
                let n = w.daily.len().min(7).max(1) as f32;
                let dcol = iw / n;
                let baseline = cy + 57.0;
                let max_precip = w.daily.iter().take(7).fold(1.0f32, |m, d| m.max(d.precip));
                for (j, day) in w.daily.iter().take(7).enumerate() {
                    let bx = ix + dcol * (j as f32 + 0.5);
                    let bh = (day.precip / max_precip * 15.0)
                        .max(if day.precip > 0.0 { 2.5 } else { 1.0 });
                    r.fill_rrect(
                        bx - 3.2,
                        baseline - bh,
                        6.4,
                        bh,
                        2.0,
                        if day.precip > 0.0 {
                            C_RAIN.mul_a(0.92 * a)
                        } else {
                            p.ov(0.12).mul_a(a)
                        },
                    );
                }
            }
            // UV
            _ => {
                weather_label(r, &p, "УФ-ИНДЕКС", ix, cy + 10.0, iw, a);
                r.text_cy(
                    &format!("{} · {}", ru_num(w.uv, 1), weather::uv_label(w.uv)),
                    ix,
                    cy + 24.0,
                    iw,
                    11.0,
                    700,
                    Align::Left,
                    p.text.mul_a(a),
                );
                let bx = ix;
                let bw = iw;
                let by = cy + 42.0;
                r.fill_rrect(bx, by, bw, 4.0, 2.0, p.ov(0.10).mul_a(a));
                let stops = [
                    (0.0, C_GREEN),
                    (0.25, C_YELLOW),
                    (0.55, accent_color()),
                    (0.8, C_RED),
                ];
                for k in 0..=12 {
                    let t = k as f32 / 12.0;
                    let col = uv_gradient(t, &stops);
                    r.fill_circle(bx + bw * t, by + 2.0, 2.0, col.mul_a(a));
                }
                let t = (w.uv / 12.0).clamp(0.0, 1.0);
                r.fill_circle(bx + bw * t, by + 2.0, 3.6, Color::WHITE.mul_a(a));
                r.text_cy(
                    &format!("завтра до {}", ru_num(w.tomorrow_uv(), 1)),
                    ix,
                    cy + 55.0,
                    iw,
                    6.8,
                    500,
                    Align::Left,
                    p.dim.mul_a(a),
                );
            }
        }
    }
}

/// Short centred error/loading card used before the first forecast arrives.
fn weather_empty_state(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    a: f32,
    interactive: bool,
) {
    hero_panel(r, x, y, w, h, a);
    let city = app.settings.weather_city.clone();
    weather_city_line(r, app, p, x, y, w, &city, a, interactive);

    let bcx = x + w - 17.0;
    weather_refresh_button(r, app, p, bcx, y + 17.0, a, interactive);

    let cy = y + h / 2.0 - 26.0;
    draw_weather_icon(
        r,
        WeatherIcon::Snow,
        x + w / 2.0,
        cy - 4.0,
        46.0,
        Color::WHITE.mul_a(0.55 * a),
    );
    let (title, sub, col) = if app.weather_loading {
        (
            "Загружаем прогноз…".to_string(),
            "Open-Meteo · определение города".to_string(),
            p.muted.mul_a(a),
        )
    } else if let Some(err) = &app.weather_error {
        (
            "Не удалось загрузить погоду".to_string(),
            err.clone(),
            accent_color().mul_a(0.95 * a),
        )
    } else {
        (
            "Введите город".to_string(),
            "Например: Москва, Санкт-Петербург, Казань".to_string(),
            p.dim.mul_a(a),
        )
    };
    r.text_cy(
        &title,
        x + 10.0,
        cy + 38.0,
        w - 20.0,
        12.0,
        650,
        Align::Center,
        col,
    );
    r.text_cy(
        &sub,
        x + 16.0,
        cy + 55.0,
        w - 32.0,
        8.8,
        500,
        Align::Center,
        p.dim.mul_a(a),
    );
    r.text_cy(
        "Данные Open-Meteo",
        x + 10.0,
        y + h - 12.0,
        w - 20.0,
        6.6,
        500,
        Align::Center,
        Color::WHITE.mul_a(0.38 * a),
    );
}

/// Blue current-weather card with the city name, big temperature and the
/// one-line outlook.
fn weather_hero(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    w: &weather::Weather,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    a: f32,
    interactive: bool,
) {
    hero_panel(r, x, y, width, height, a);
    let city = app.settings.weather_city.clone();
    weather_city_line(r, app, p, x, y, width, &city, a, interactive);
    weather_refresh_button(r, app, p, x + width - 17.0, y + 17.0, a, interactive);

    let cx = x + width / 2.0;
    draw_weather_icon(
        r,
        weather::icon_for(w.code, w.is_day),
        cx,
        y + 58.0,
        42.0,
        Color::WHITE.mul_a(a),
    );
    weather_temp(
        r,
        &temp_text(w.temp),
        x + 8.0,
        y + 72.0,
        width - 16.0,
        44.0,
        36.0,
        750,
        Align::Center,
        Color::WHITE.mul_a(a),
    );
    r.text_cy(
        weather::describe(w.code),
        x + 8.0,
        y + 122.0,
        width - 16.0,
        10.6,
        650,
        Align::Center,
        Color::WHITE.mul_a(a),
    );
    weather_temp_cy(
        r,
        &format!("Ощущается как {}", temp_text(w.feels)),
        x + 8.0,
        y + 136.0,
        width - 16.0,
        8.4,
        500,
        Align::Center,
        Color::WHITE.mul_a(0.72 * a),
    );
    weather_temp_cy(
        r,
        &format!("Сегодня {} / {}", temp_text(w.high), temp_text(w.low)),
        x + 6.0,
        y + 150.0,
        width - 12.0,
        8.0,
        500,
        Align::Center,
        Color::WHITE.mul_a(0.55 * a),
    );

    // Outlook note, slightly darker than the card itself.
    let nx = x + 8.0;
    let ny = y + 172.0;
    let nw = width - 16.0;
    let nh = 64.0;
    r.fill_rrect(nx, ny, nw, nh, 10.0, Color::rgba(0x0B1220, 0.30 * a));
    r.text_wrap(
        &w.outlook(),
        nx + 8.0,
        ny + 8.0,
        nw - 16.0,
        nh - 12.0,
        7.4,
        500,
        Align::Left,
        Color::WHITE.mul_a(0.86 * a),
    );

    // Freshness + attribution pinned to the bottom of the card.
    let age = if w.updated.elapsed().as_secs() < 60 {
        "только что".to_string()
    } else if w.updated.elapsed().as_secs() < 3600 {
        format!("{} мин назад", w.updated.elapsed().as_secs() / 60)
    } else {
        format!("{} ч назад", w.updated.elapsed().as_secs() / 3600)
    };
    let stale = app.weather_error.is_some();
    let dot = if stale {
        accent_color().mul_a(a)
    } else {
        C_GREEN.mul_a(a)
    };
    r.fill_circle(x + 14.0, y + height - 33.0, 2.2, dot);
    r.text_cy(
        if stale { "нет сети" } else { "Данные Open-Meteo" },
        x + 20.0,
        y + height - 33.0,
        width - 26.0,
        6.6,
        500,
        Align::Left,
        Color::WHITE.mul_a(0.56 * a),
    );
    r.text_cy(
        &format!("обновлено {age}"),
        x + 10.0,
        y + height - 19.0,
        width - 20.0,
        6.2,
        500,
        Align::Center,
        Color::WHITE.mul_a(0.38 * a),
    );
}

/// Rounded blue surface shared by the hero and the empty state.
fn hero_panel(r: &mut Renderer, x: f32, y: f32, w: f32, h: f32, a: f32) {
    r.fill_rrect(x, y, w, h, 20.0, Color::rgba(0x2F6BDE, 0.96 * a));
    // Soft top highlight and a darker bottom make the flat fill feel like a
    // glass card without needing a real gradient brush. They are clipped to
    // the card: the big corner sheen used to spill onto the island body and
    // read as a static grey disc that ignored the liquid silhouette.
    r.push_round_clip(x, y, w, h, 20.0, 1.0);
    r.fill_rrect(x, y, w, h * 0.46, 20.0, Color::WHITE.with_a(0.055 * a));
    r.fill_rrect(x, y + h * 0.52, w, h * 0.48, 20.0, Color::BLACK.with_a(0.07 * a));
    r.fill_circle(x + 12.0, y + 6.0, h * 0.36, Color::WHITE.with_a(0.035 * a));
    r.pop_round_clip();
    r.stroke_rrect(
        x + 0.5,
        y + 0.5,
        w - 1.0,
        h - 1.0,
        19.5,
        1.0,
        Color::WHITE.with_a(0.10 * a),
        false,
    );
}

/// Pin + editable city name. The whole row is the `WeatherInput` hit target.
fn weather_city_line(
    r: &mut Renderer,
    app: &mut App,
    _p: &Pal,
    x: f32,
    y: f32,
    hero_w: f32,
    city: &str,
    a: f32,
    interactive: bool,
) {
    let field_w = hero_w - 38.0;
    let field_h = 24.0;
    let field_x = x + 4.0;
    let field_y = y + 5.0;
    let focused = app.weather_focused;
    if focused {
        r.fill_rrect(
            field_x,
            field_y,
            field_w,
            field_h,
            8.0,
            Color::WHITE.with_a(0.10 * a),
        );
        r.stroke_rrect(
            field_x + 0.5,
            field_y + 0.5,
            field_w - 1.0,
            field_h - 1.0,
            7.5,
            1.0,
            Color::WHITE.with_a(0.22 * a),
            false,
        );
    } else if app.hover == Some(Hit::WeatherInput) {
        r.fill_rrect(
            field_x,
            field_y,
            field_w,
            field_h,
            8.0,
            Color::WHITE.with_a(0.055 * a),
        );
    }

    let pin = Color::WHITE.with_a(0.80 * a);
    r.fill_circle(x + 14.0, y + 14.0, 2.6, pin);
    r.line(x + 14.0, y + 16.0, x + 14.0, y + 21.0, 1.4, pin);

    let size = 9.6;
    let text_x = x + 23.0;
    let text_w = (field_w - 24.0).max(10.0);
    let line_y = y + field_h / 2.0 + 5.0 - size * 0.62;
    let full_w = r.text_width(city, size, 650);
    if let Some((crate::app::EditTarget::Weather, mx, _my, extend)) = app.pending_caret {
        if focused {
            let local = (mx - text_x + app.weather_scroll_x).clamp(0.0, full_w.max(0.0));
            let idx = r.text_index_at(
                city,
                10_000.0,
                size * 2.0,
                size,
                650,
                false,
                local,
                size * 0.62,
            );
            app.weather_edit.place(idx, extend);
            app.weather_scroll_x = 0.0;
            app.pending_caret = None;
        }
    }
    let len = city.chars().count();
    let caret = app.weather_edit.caret.min(len);
    app.weather_edit.caret = caret;
    app.weather_edit.anchor = app.weather_edit.anchor.min(len);
    let caret_px = r.text_caret_x(city, size, 650, caret);
    if focused {
        if caret_px - app.weather_scroll_x > text_w - 2.0 {
            app.weather_scroll_x = caret_px - (text_w - 2.0);
        } else if caret_px < app.weather_scroll_x {
            app.weather_scroll_x = caret_px;
        }
    } else {
        app.weather_scroll_x = 0.0;
    }
    app.weather_scroll_x = app
        .weather_scroll_x
        .clamp(0.0, (full_w - text_w + 4.0).max(0.0));
    let scroll_x = app.weather_scroll_x;

    r.push_round_clip(field_x + 2.0, field_y + 2.0, field_w - 4.0, field_h - 4.0, 6.0, a);
    let col = if city.is_empty() {
        Color::WHITE.with_a(0.55 * a)
    } else {
        Color::WHITE.mul_a(a)
    };
    if city.is_empty() {
        r.text_cy(
            "Город",
            text_x,
            field_y + field_h / 2.0,
            text_w,
            size,
            600,
            Align::Left,
            col,
        );
    } else if !focused {
        r.text_cy(
            city,
            text_x,
            field_y + field_h / 2.0,
            text_w,
            size,
            650,
            Align::Left,
            col,
        );
    } else {
        let (a0, b0) = app.weather_edit.range();
        for (rx, ry, rw, rh) in
            r.text_selection_rects(city, 10_000.0, size * 2.0, size, 650, false, a0, b0)
        {
            r.fill_rrect(
                text_x - scroll_x + rx,
                line_y + ry,
                rw.max(1.0),
                rh.max(size),
                2.0,
                Color::WHITE.with_a(0.24 * a),
            );
        }
        r.text(
            city,
            text_x - scroll_x,
            line_y,
            full_w + 8.0,
            size * 1.5,
            size,
            650,
            Align::Left,
            col,
        );
    }
    if focused && (app.bars * 1.9).rem_euclid(1.0) < 0.55 {
        r.fill_rect(
            text_x - scroll_x + caret_px,
            field_y + 7.0,
            1.4,
            10.0,
            Color::WHITE.mul_a(a),
        );
    }
    r.pop_round_clip();

    if interactive {
        app.hits.push((
            Hit::WeatherInput,
            Rect4::new(field_x, field_y, field_w, field_h),
        ));
    }
}

fn weather_refresh_button(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    cx: f32,
    cy: f32,
    a: f32,
    interactive: bool,
) {
    let hover = app.hover == Some(Hit::WeatherRefresh);
    if hover {
        r.fill_circle(cx, cy, 12.0, Color::WHITE.with_a(0.10 * a));
    }
    if app.weather_loading {
        let steps = 16;
        let start = app.bars * 3.2;
        let sweep = std::f32::consts::TAU * 0.72;
        if let Some(g) = r
            .path(|path| {
                for k in 0..=steps {
                    let ang = start + sweep * k as f32 / steps as f32;
                    let x = cx + ang.cos() * 5.6;
                    let y = cy + ang.sin() * 5.6;
                    if k == 0 {
                        path.m(x, y);
                    } else {
                        path.l(x, y);
                    }
                }
            })
            .ok()
        {
            r.stroke_path(&g, 1.6, Color::WHITE.with_a(0.85 * a));
        }
    } else {
        r.icon_refresh(cx, cy, 15.0, Color::WHITE.mul_a(0.82 * a));
    }
    if interactive {
        app.hits.push((
            Hit::WeatherRefresh,
            Rect4::new(cx - 12.0, cy - 12.0, 24.0, 24.0),
        ));
    }
    let _ = p;
}

/// Flat dark card used by the hourly strip and the six metrics blocks.
fn weather_card(r: &mut Renderer, p: &Pal, x: f32, y: f32, w: f32, h: f32, a: f32) {
    r.fill_rrect(x, y, w, h, 14.0, p.ov(0.048).mul_a(a));
    r.stroke_rrect(
        x + 0.5,
        y + 0.5,
        w - 1.0,
        h - 1.0,
        13.5,
        1.0,
        p.ov(0.045).mul_a(a),
        false,
    );
}

fn weather_label(
    r: &mut Renderer,
    p: &Pal,
    text: &str,
    x: f32,
    y: f32,
    w: f32,
    a: f32,
) {
    r.text_cy(
        text,
        x,
        y,
        w,
        6.8,
        700,
        Align::Left,
        p.dim.mul_a(a),
    );
}

fn temp_text(value: f32) -> String {
    format!("{}°", value.round() as i32).replace('-', "−")
}

/// Draw a temperature string where the `°` is a proper small superscript in a
/// lighter weight. Segoe UI's full-size degree sign is nearly as tall as a
/// lowercase `o`, which made big readings look like "1o" / "10"; shrinking and
/// raising it keeps the number unmistakably a temperature.
fn weather_temp(
    r: &mut Renderer,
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
    if !s.contains('°') {
        r.text(s, x, y, w, h, size, weight, align, c);
        return;
    }
    let deg_size = size
        * if size >= 28.0 {
            0.62
        } else if size >= 12.0 {
            0.68
        } else {
            0.80
        };
    let deg_weight = if size >= 28.0 {
        550
    } else {
        weight.min(650)
    };
    let gap = size * 0.015;
    // The big hero layout is given a shallow box, so its smaller degree run
    // needs a small nudge down to sit on the cap line like a real superscript.
    let deg_dy = if size >= 28.0 { size * 0.03 } else { 0.0 };
    let parts: Vec<&str> = s.split('°').collect();
    let mut widths: Vec<f32> = Vec::with_capacity(parts.len() * 2);
    let mut total = 0.0;
    for (i, part) in parts.iter().enumerate() {
        let pw = if part.is_empty() {
            0.0
        } else {
            r.text_width(part, size, weight)
        };
        widths.push(pw);
        total += pw;
        if i + 1 < parts.len() {
            let dw = r.text_width("°", deg_size, deg_weight);
            widths.push(dw);
            total += gap + dw;
        }
    }
    let start = match align {
        Align::Left => x,
        Align::Center => x + (w - total) / 2.0,
        Align::Right => x + w - total,
    };
    let mut cx = start;
    let mut wi = 0;
    for (i, part) in parts.iter().enumerate() {
        let pw = widths[wi];
        wi += 1;
        if !part.is_empty() {
            r.text(
                part,
                cx,
                y,
                (start + total - cx).max(1.0),
                h,
                size,
                weight,
                Align::Left,
                c,
            );
        }
        cx += pw;
        if i + 1 < parts.len() {
            let dw = widths[wi];
            wi += 1;
            cx += gap;
            r.text(
                "°",
                cx,
                y + deg_dy,
                (start + total - cx).max(1.0),
                h,
                deg_size,
                deg_weight,
                Align::Left,
                c,
            );
            cx += dw;
        }
    }
}

fn weather_temp_cy(
    r: &mut Renderer,
    s: &str,
    x: f32,
    cy: f32,
    w: f32,
    size: f32,
    weight: i32,
    align: Align,
    c: Color,
) {
    weather_temp(
        r,
        s,
        x,
        cy - size * 0.62,
        w,
        size * 1.5,
        size,
        weight,
        align,
        c,
    );
}

fn uv_gradient(t: f32, stops: &[(f32, Color)]) -> Color {
    for w in stops.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let k = ((t - t0) / (t1 - t0).max(0.001)).clamp(0.0, 1.0);
            return Color {
                r: c0.r + (c1.r - c0.r) * k,
                g: c0.g + (c1.g - c0.g) * k,
                b: c0.b + (c1.b - c0.b) * k,
                a: 1.0,
            };
        }
    }
    stops.last().map(|s| s.1).unwrap_or(C_GREEN)
}

fn draw_pressure_gauge(
    r: &mut Renderer,
    cx: f32,
    cy: f32,
    radius: f32,
    frac: f32,
    ring: Color,
    accent: Color,
) {
    let start = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    let arc = |r: &mut Renderer, from: f32, to: f32, c: Color| {
        let steps = 18;
        if let Some(g) = r
            .path(|p| {
                for k in 0..=steps {
                    let t = k as f32 / steps as f32;
                    let ang = from + (to - from) * t;
                    let x = cx + ang.cos() * radius;
                    let y = cy + ang.sin() * radius;
                    if k == 0 {
                        p.m(x, y);
                    } else {
                        p.l(x, y);
                    }
                }
            })
            .ok()
        {
            r.stroke_path(&g, 1.6, c);
        }
    };
    arc(r, start, start + sweep, ring);
    arc(r, start, start + sweep * frac.clamp(0.0, 1.0), accent);
    let ang = start + sweep * frac.clamp(0.0, 1.0);
    r.fill_circle(
        cx + ang.cos() * radius,
        cy + ang.sin() * radius,
        2.6,
        accent,
    );
    r.fill_circle(cx, cy, 1.6, accent);
    let tick = std::f32::consts::PI * 0.75;
    r.line(
        cx + tick.cos() * (radius - 2.0),
        cy + tick.sin() * (radius - 2.0),
        cx + tick.cos() * radius,
        cy + tick.sin() * radius,
        1.0,
        ring,
    );
}

fn ru_num(value: f32, digits: usize) -> String {
    format!("{:.*}", digits, value).replace('.', ",")
}

fn draw_weather_icon(
    r: &mut Renderer,
    kind: WeatherIcon,
    cx: f32,
    cy: f32,
    size: f32,
    c: Color,
) {
    let u = size / 24.0;
    match kind {
        WeatherIcon::Sun => {
            draw_sun_disc(r, cx, cy, 4.2 * u, 6.0 * u, 8.6 * u, c);
        }
        WeatherIcon::Moon => {
            let g = r
                .path(|p| {
                    p.m(cx + 3.6 * u, cy - 8.2 * u);
                    p.c(cx - 4.2 * u, cy - 7.2 * u, cx - 8.2 * u, cy - 1.4 * u, cx - 6.6 * u, cy + 4.8 * u);
                    p.c(cx - 5.0 * u, cy + 10.4 * u, cx + 2.0 * u, cy + 12.0 * u, cx + 7.0 * u, cy + 7.6 * u);
                    p.c(cx + 0.6 * u, cy + 8.2 * u, cx - 2.2 * u, cy + 2.0 * u, cx - 0.5 * u, cy - 3.2 * u);
                    p.c(cx + 0.4 * u, cy - 5.4 * u, cx + 2.0 * u, cy - 7.0 * u, cx + 3.6 * u, cy - 8.2 * u);
                    p.close();
                })
                .ok();
            if let Some(g) = g {
                r.fill_path(&g, c);
            }
        }
        WeatherIcon::PartlyDay | WeatherIcon::PartlyNight => {
            if kind == WeatherIcon::PartlyDay {
                draw_sun_disc(
                    r,
                    cx - 3.6 * u,
                    cy - 4.4 * u,
                    3.1 * u,
                    4.4 * u,
                    6.4 * u,
                    c,
                );
            } else {
                r.fill_circle(cx - 3.6 * u, cy - 4.0 * u, 3.8 * u, c);
            }
            weather_cloud(r, cx + 1.2 * u, cy + 2.0 * u, size * 0.78, c);
        }
        WeatherIcon::Cloud => weather_cloud(r, cx, cy + 1.0 * u, size, c),
        WeatherIcon::Fog => {
            weather_cloud(r, cx, cy - 1.6 * u, size * 0.96, c);
            r.line(cx - 8.0 * u, cy + 7.4 * u, cx + 8.0 * u, cy + 7.4 * u, 1.5 * u, c);
            r.line(cx - 5.4 * u, cy + 10.4 * u, cx + 5.4 * u, cy + 10.4 * u, 1.5 * u, c);
        }
        WeatherIcon::Drizzle => {
            weather_cloud(r, cx, cy - 2.0 * u, size * 0.96, c);
            for i in 0..3 {
                r.fill_circle(cx + (-4.6 + i as f32 * 4.6) * u, cy + 8.4 * u, 0.95 * u, c);
            }
        }
        WeatherIcon::Rain => {
            weather_cloud(r, cx, cy - 2.2 * u, size * 0.96, c);
            for i in 0..3 {
                let x = cx + (-4.8 + i as f32 * 4.8) * u;
                r.line(x, cy + 6.6 * u, x - 1.2 * u, cy + 10.6 * u, 1.7 * u, c);
            }
        }
        WeatherIcon::Snow => {
            weather_cloud(r, cx, cy - 2.2 * u, size * 0.96, c);
            for i in 0..3 {
                let x = cx + (-4.8 + i as f32 * 4.8) * u;
                let y = cy + 8.6 * u;
                r.line(x - 1.6 * u, y, x + 1.6 * u, y, 1.2 * u, c);
                r.line(x, y - 1.6 * u, x, y + 1.6 * u, 1.2 * u, c);
                r.line(x - 1.1 * u, y - 1.1 * u, x + 1.1 * u, y + 1.1 * u, 1.1 * u, c);
                r.line(x - 1.1 * u, y + 1.1 * u, x + 1.1 * u, y - 1.1 * u, 1.1 * u, c);
            }
        }
        WeatherIcon::Thunder => {
            weather_cloud(r, cx, cy - 2.6 * u, size * 0.96, c);
            let g = r
                .path(|p| {
                    p.m(cx + 1.8 * u, cy + 4.2 * u);
                    p.l(cx - 2.4 * u, cy + 10.6 * u);
                    p.l(cx - 0.2 * u, cy + 10.6 * u);
                    p.l(cx - 1.6 * u, cy + 15.8 * u);
                    p.l(cx + 3.6 * u, cy + 8.2 * u);
                    p.l(cx + 1.0 * u, cy + 8.2 * u);
                    p.close();
                })
                .ok();
            if let Some(g) = g {
                r.fill_path(&g, c);
            }
        }
    }
}

fn weather_cloud(r: &mut Renderer, cx: f32, cy: f32, size: f32, c: Color) {
    let u = size / 24.0;
    r.fill_ellipse(cx - 3.6 * u, cy + 2.2 * u, 3.5 * u, 3.3 * u, c);
    r.fill_ellipse(cx + 0.4 * u, cy + 0.4 * u, 4.5 * u, 4.3 * u, c);
    r.fill_ellipse(cx + 4.4 * u, cy + 2.2 * u, 3.2 * u, 3.1 * u, c);
    r.fill_rrect(cx - 7.0 * u, cy + 1.2 * u, 13.8 * u, 5.2 * u, 2.6 * u, c);
}

fn draw_sun_disc(
    r: &mut Renderer,
    cx: f32,
    cy: f32,
    radius: f32,
    ray_in: f32,
    ray_out: f32,
    c: Color,
) {
    r.fill_circle(cx, cy, radius, c);
    for k in 0..8 {
        let ang = k as f32 * std::f32::consts::TAU / 8.0;
        r.line(
            cx + ang.cos() * ray_in,
            cy + ang.sin() * ray_in,
            cx + ang.cos() * ray_out,
            cy + ang.sin() * ray_out,
            1.4,
            c,
        );
    }
}

fn draw_sun_arc(
    r: &mut Renderer,
    cx: f32,
    base_y: f32,
    radius: f32,
    pos: f32,
    c: Color,
    sun: Color,
    horizon: Color,
) {
    let steps = 22;
    let g = r
        .path(|p| {
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let ang = std::f32::consts::PI * (1.0 - t);
                let x = cx + ang.cos() * radius;
                let y = base_y - ang.sin() * radius;
                if i == 0 {
                    p.m(x, y);
                } else {
                    p.l(x, y);
                }
            }
        })
        .ok();
    if let Some(g) = g {
        r.stroke_path(&g, 1.2, c);
    }
    r.line(cx - radius - 3.0, base_y, cx + radius + 3.0, base_y, 1.0, horizon);
    let ang = std::f32::consts::PI * (1.0 - pos.clamp(0.0, 1.0));
    let sx = cx + ang.cos() * radius;
    let sy = base_y - ang.sin() * radius;
    r.fill_circle(sx, sy, 6.0, sun.with_a(sun.a * 0.16));
    r.fill_circle(sx, sy, 3.1, sun);
}

fn draw_compass(
    r: &mut Renderer,
    cx: f32,
    cy: f32,
    radius: f32,
    dir: f32,
    ring: Color,
    accent: Color,
) {
    let g = r.path(|p| p.circle(cx, cy, radius)).ok();
    if let Some(g) = g {
        r.stroke_path(&g, 1.0, ring);
    }
    for k in 0..4 {
        let ang = k as f32 * std::f32::consts::FRAC_PI_2;
        let x1 = cx + ang.cos() * (radius - 2.2);
        let y1 = cy + ang.sin() * (radius - 2.2);
        let x2 = cx + ang.cos() * (radius - 0.4);
        let y2 = cy + ang.sin() * (radius - 0.4);
        r.line(x1, y1, x2, y2, 0.9, ring);
    }
    let ang = dir.to_radians();
    let tipx = cx + ang.sin() * radius * 0.66;
    let tipy = cy - ang.cos() * radius * 0.66;
    r.line(cx, cy, tipx, tipy, 1.8, accent);
    let left = ang + std::f32::consts::PI * 0.82;
    let right = ang - std::f32::consts::PI * 0.82;
    r.line(tipx, tipy, tipx + left.sin() * 3.4, tipy - left.cos() * 3.4, 1.5, accent);
    r.line(tipx, tipy, tipx + right.sin() * 3.4, tipy - right.cos() * 3.4, 1.5, accent);
    r.fill_circle(cx, cy, 1.4, accent);
}

fn metrics_view(
    r: &mut Renderer,
    app: &mut App,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    a: f32,
    interactive: bool,
) {
    let p = palette(app);
    let m = app.sampler.current;
    let margin = 16.0;
    let left = px + margin;
    let content_w = pw - margin * 2.0;

    // Wait until the island is nearly open so the cards never stick out.
    if ph < 240.0 {
        return;
    }

    let top = py + 52.0;
    let gap = 8.0;
    let card_w = (content_w - gap) / 2.0;
    let card_h = 84.0;

    let draw_card = |r: &mut Renderer, x: f32, y: f32| {
        weather_card(r, &p, x, y, card_w, card_h, a);
    };

    let stats = [
        (m.cpu, "ПРОЦЕССОР", "загрузка", C_LAV),
        (m.ram, "ПАМЯТЬ", "использовано", C_GREEN),
        (m.gpu, "ВИДЕОКАРТА", "загрузка", C_RAIN),
    ];

    for (i, (value, name, sub, accent)) in stats.into_iter().enumerate() {
        let x = left + (i % 2) as f32 * (card_w + gap);
        let y = top + (i / 2) as f32 * (card_h + gap);
        draw_card(r, x, y);
        r.text_cy(
            name,
            x + 12.0,
            y + 13.0,
            card_w - 24.0,
            7.0,
            700,
            Align::Left,
            p.dim.mul_a(a),
        );
        r.text_cy(
            &format!("{:.0}%", value),
            x + 12.0,
            y + 36.0,
            card_w - 56.0,
            23.0,
            750,
            Align::Left,
            p.text.mul_a(a),
        );
        r.text_cy(
            sub,
            x + 12.0,
            y + 61.0,
            card_w - 56.0,
            8.4,
            500,
            Align::Left,
            p.muted.mul_a(a),
        );
        metric_ring(
            r,
            x + card_w - 30.0,
            y + card_h / 2.0 + 2.0,
            16.0,
            (value / 100.0).clamp(0.0, 1.0),
            p.ov(0.10).mul_a(a),
            accent.mul_a(a),
        );
    }

    // Network: download is the headline, upload a secondary line.
    let nx = left + card_w + gap;
    let ny = top + card_h + gap;
    draw_card(r, nx, ny);
    r.text_cy(
        "СЕТЬ",
        nx + 12.0,
        ny + 13.0,
        card_w - 24.0,
        7.0,
        700,
        Align::Left,
        p.dim.mul_a(a),
    );
    r.text_cy(
        "↓",
        nx + 12.0,
        ny + 34.0,
        12.0,
        13.0,
        700,
        Align::Left,
        C_GREEN.mul_a(a),
    );
    r.text_cy(
        &crate::system::format_rate(m.down),
        nx + 25.0,
        ny + 34.0,
        card_w - 37.0,
        15.0,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    r.text_cy(
        "↑",
        nx + 12.0,
        ny + 56.0,
        12.0,
        10.5,
        700,
        Align::Left,
        C_RAIN.mul_a(a),
    );
    r.text_cy(
        &crate::system::format_rate(m.up),
        nx + 25.0,
        ny + 56.0,
        card_w - 37.0,
        10.0,
        600,
        Align::Left,
        p.muted.mul_a(a),
    );

    // ---- brightness: full-width card with one row per monitor -------------
    app.brightness_sliders.clear();
    let rows = app.monitors.len().max(1);
    let bright_y = top + card_h * 2.0 + gap + 12.0;
    let bright_h = 30.0 + rows as f32 * 38.0 + 6.0;
    r.fill_rrect(left, bright_y, content_w, bright_h, 16.0, p.ov(0.048).mul_a(a));
    r.stroke_rrect(
        left + 0.5,
        bright_y + 0.5,
        content_w - 1.0,
        bright_h - 1.0,
        15.5,
        1.0,
        p.ov(0.045).mul_a(a),
        false,
    );

    r.icon_sun(
        left + 16.0,
        bright_y + 17.0,
        14.0,
        p.icon_dim.mul_a(0.9 * a),
    );
    r.text_cy(
        "ЯРКОСТЬ",
        left + 29.0,
        bright_y + 17.0,
        120.0,
        8.0,
        700,
        Align::Left,
        p.muted.mul_a(0.92 * a),
    );
    if !app.monitors.is_empty() {
        r.text_cy(
            &format!("мониторов: {}", app.monitors.len()),
            left + content_w - 160.0,
            bright_y + 17.0,
            148.0,
            7.8,
            500,
            Align::Right,
            p.dim.mul_a(a),
        );
    }

    if app.monitors.is_empty() {
        r.text_cy(
            "Нет мониторов",
            left + 16.0,
            bright_y + 48.0,
            content_w - 32.0,
            9.6,
            500,
            Align::Left,
            p.dim.mul_a(a),
        );
        return;
    }

    let track_x = left + 16.0;
    let track_w = content_w - 32.0;
    for (i, mon) in app.monitors.iter().enumerate() {
        let ry = bright_y + 32.0 + i as f32 * 38.0;
        if ry + 30.0 > bright_y + bright_h {
            break;
        }
        let name_w = (track_w - 72.0).max(20.0);
        r.text_cy(
            &mon.name,
            track_x,
            ry + 3.0,
            name_w,
            9.8,
            600,
            Align::Left,
            (if mon.supported { p.muted } else { p.dim }).mul_a(a),
        );
        let value = if mon.supported {
            format!("{:.0}%", mon.level * 100.0)
        } else {
            "—".to_string()
        };
        r.text_cy(
            &value,
            track_x + track_w - 64.0,
            ry + 3.0,
            64.0,
            9.8,
            650,
            Align::Right,
            (if mon.supported { p.muted } else { p.dim }).mul_a(a),
        );

        let level = if mon.supported {
            mon.level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let by = ry + 16.0;
        r.fill_rrect(track_x, by, track_w, 4.5, 2.2, p.ov(0.11).mul_a(a));
        if level > 0.0 {
            let fill = track_w * level;
            let mut fx = track_x;
            while fx < track_x + fill {
                let seg = (track_x + fill - fx).min(5.2);
                r.fill_rrect(fx, by, seg.max(1.0), 4.5, 1.6, C_YELLOW.mul_a(a));
                fx += 7.0;
            }
        }

        if mon.supported && interactive {
            let hit = Rect4::new(track_x, ry, track_w, 28.0);
            app.hits.push((Hit::Brightness(i), hit));
            app.brightness_sliders
                .push((i, Rect4::new(track_x, by, track_w, 4.5)));
        }
    }
}

/// Full ring with a coloured value arc; used by the three load cards.
fn metric_ring(
    r: &mut Renderer,
    cx: f32,
    cy: f32,
    radius: f32,
    frac: f32,
    ring: Color,
    accent: Color,
) {
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = std::f32::consts::TAU;
    let arc = |r: &mut Renderer, to: f32, c: Color| {
        let steps = 26;
        if let Some(g) = r
            .path(|p| {
                for k in 0..=steps {
                    let t = k as f32 / steps as f32;
                    let ang = start + (to - start) * t;
                    let x = cx + ang.cos() * radius;
                    let y = cy + ang.sin() * radius;
                    if k == 0 {
                        p.m(x, y);
                    } else {
                        p.l(x, y);
                    }
                }
            })
            .ok()
        {
            r.stroke_path(&g, 3.0, c);
        }
    };
    arc(r, start + sweep, ring);
    let end = start + sweep * frac.clamp(0.0, 1.0);
    if frac > 0.004 {
        arc(r, end, accent);
        r.fill_circle(
            cx + end.cos() * radius,
            cy + end.sin() * radius,
            2.4,
            accent,
        );
    }
}


/// Accent presets: orange, white, red, pink, purple, indigo, blue, cyan,
/// green and yellow. Any other hue can be picked on the strip below them.
const ACCENT_COLORS: [u32; 10] = [
    0xFF9F0A,
    0xF5F5F7,
    0xFF453A,
    0xFF6FB5,
    0xBF5AF2,
    0x5E5CE6,
    0x0A84FF,
    0x64D2FF,
    0x30D158,
    0xFFD60A,
];

const ISLAND_COLORS: [Option<u32>; 12] = [
    None,
    Some(0x2C2C2E),
    Some(0x1F2A44),
    Some(0x3B2352),
    Some(0x1E3A2F),
    Some(0x4A1F1F),
    Some(0x2C3B3B),
    Some(0xEFE6D8),
    Some(0xD9CFEA),
    Some(0xF7D9E6),
    Some(0xD6E7F2),
    Some(0xE4EBC4),
];

fn settings_view(r: &mut Renderer, app: &mut App, px: f32, py: f32, pw: f32, ph: f32, a: f32, interactive: bool) {
    let p = palette(app);
    let view_x = px + 2.0;
    let nav_y = py + 50.0;
    let nav_h = 27.0;
    let view_y = nav_y + nav_h + 8.0;
    let view_w = pw - 4.0;
    let view_h = (py + ph - 8.0 - view_y).max(20.0);

    // During the collapse animation the panel is briefly shorter than the
    // settings viewport. Skip drawing instead of feeding a negative clip size.
    if view_w <= 2.0 || ph < 110.0 {
        return;
    }

    if app.picker.is_some() {
        picker_view(r, app, px, py, pw, ph, a, interactive);
        return;
    }

    // ---- category nav (stays fixed while the page scrolls) -----------
    segmented(
        r,
        app,
        &p,
        px + 16.0,
        nav_y,
        pw - 32.0,
        nav_h,
        &[
            (
                "Основное",
                app.settings_section == SettingsSection::General,
                Hit::SetSettingsSection(SettingsSection::General),
            ),
            (
                "Оформление",
                app.settings_section == SettingsSection::Appearance,
                Hit::SetSettingsSection(SettingsSection::Appearance),
            ),
            (
                "ИИ",
                app.settings_section == SettingsSection::Ai,
                Hit::SetSettingsSection(SettingsSection::Ai),
            ),
            (
                "Обновления",
                app.settings_section == SettingsSection::Updates,
                Hit::SetSettingsSection(SettingsSection::Updates),
            ),
        ],
        a,
        interactive,
        nav_y - 2.0,
        view_y + view_h - (nav_y - 2.0),
    );

    let x = px + 16.0;
    let w = pw - 32.0;
    let mut y = view_y + 6.0 - app.settings_scroll;
    let content_top = y;

    r.push_round_clip(view_x, view_y, view_w, view_h, 0.0, 1.0);

    if app.settings_section == SettingsSection::General {
    // ---- clock and capsule content ----------------------------------
    settings_header(r, &p, "ЧАСЫ", x, y, w, a);
    y += 19.0;
    toggle_row_desc(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Часы в свёрнутом острове",
        "Даже когда играет музыка",
        app.settings.clock_in_island,
        Hit::ToggleClock,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 46.0;
    toggle_row_desc(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Секунды в часах",
        "21:05:09 вместо 21:05",
        app.settings.clock_seconds,
        Hit::ToggleClockSeconds,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 46.0;

    r.text_cy(
        "Формат времени",
        x,
        y + 10.0,
        w - 178.0,
        11.8,
        600,
        Align::Left,
        p.text.mul_a(a),
    );
    r.text_cy(
        "Часы на острове и в уведомлениях",
        x,
        y + 25.0,
        w - 178.0,
        9.2,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    segmented(
        r,
        app,
        &p,
        x + w - 164.0,
        y + 2.0,
        164.0,
        22.0,
        &[
            ("Авто", app.settings.time_format == TimeFormat::Auto, Hit::SetTimeFormat(TimeFormat::Auto)),
            ("24 часа", app.settings.time_format == TimeFormat::TwentyFour, Hit::SetTimeFormat(TimeFormat::TwentyFour)),
            ("12 часов", app.settings.time_format == TimeFormat::Twelve, Hit::SetTimeFormat(TimeFormat::Twelve)),
        ],
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 46.0;
    toggle_row_desc(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Заряд батареи в свёрнутом острове",
        "На компьютере с аккумулятором",
        app.settings.battery_in_island,
        Hit::ToggleBattery,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 50.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    settings_header(r, &p, "ОТКРЫТИЕ И ЗАКРЫТИЕ", x, y, w, a);
    y += 19.0;
    delay_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Задержка открытия",
        "Сколько держать курсор на острове, чтобы он раскрылся",
        app.settings.open_delay_ms,
        1000,
        Hit::OpenDelay,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 56.0;
    delay_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Задержка закрытия",
        "Сколько ждать после того, как курсор ушёл",
        app.settings.close_delay_ms,
        2000,
        Hit::CloseDelay,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 56.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- selected applications -------------------------------------
    let app_count = app.settings.excluded_apps.len();
    let hide_label = if app_count > 0 {
        format!("Прятать · {}", app_count)
    } else {
        "Прятать".to_string()
    };
    r.text_cy(
        "Остров в выбранных программах",
        x,
        y + 10.0,
        w - 150.0,
        11.8,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    segmented(
        r,
        app,
        &p,
        x + w - 142.0,
        y,
        142.0,
        22.0,
        &[
            (hide_label.as_str(), app.settings.hide_for_apps, Hit::SetAppsHide(true)),
            ("Оставлять", !app.settings.hide_for_apps, Hit::SetAppsHide(false)),
        ],
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 27.0;

    r.text_wrap(
        "Пока впереди одна из этих программ, остров уходит за край экрана, как при автоскрытии, и возвращается, когда она закрыта. Имя процесса, например firefox.exe или OpenCode.exe.",
        x,
        y,
        w,
        46.0,
        10.0,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    y += 50.0;

    let apps = app.settings.excluded_apps.clone();
    let list_h = (apps.len() as f32 * 21.0 + 12.0).clamp(46.0, 360.0);
    r.fill_rrect(x, y, w, list_h, 12.0, p.ov(0.05).mul_a(a));
    r.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, list_h - 1.0, 11.5, 1.0, p.ov(0.07).mul_a(a), false);
    if apps.is_empty() {
        r.text_cy(
            "Список пуст — добавьте браузеры или выберите из открытых",
            x + 8.0,
            y + list_h / 2.0,
            w - 16.0,
            10.2,
            500,
            Align::Center,
            p.dim.mul_a(a),
        );
    } else {
        for (i, name) in apps.iter().enumerate() {
            let ry = y + 6.0 + i as f32 * 21.0;
            if ry + 19.0 > y + list_h {
                break;
            }
            let hit = Hit::RemoveApp(i);
            if app.hover == Some(hit) {
                r.fill_rrect(x + 5.0, ry - 2.0, w - 10.0, 20.0, 6.0, p.ov(0.07).mul_a(a));
            }
            r.text_cy(name, x + 12.0, ry + 9.5, w - 44.0, 11.0, 500, Align::Left, p.text.mul_a(a));
            r.icon_x(x + w - 18.0, ry + 8.5, 10.0, p.dim.mul_a(a), 1.5);
            visible_hit(
                app,
                interactive,
                view_y,
                view_h,
                hit,
                Rect4::new(x + 4.0, ry - 2.0, w - 8.0, 20.0),
            );
        }
    }
    y += list_h + 8.0;

    small_button(
        r,
        app,
        &p,
        x,
        y,
        128.0,
        26.0,
        "Выбрать из открытых",
        Hit::OpenAppPicker,
        a,
        interactive,
        view_y,
        view_h,
    );
    small_button(
        r,
        app,
        &p,
        x + 136.0,
        y,
        82.0,
        26.0,
        "Браузеры",
        Hit::AddBrowsers,
        a,
        interactive,
        view_y,
        view_h,
    );
    r.text_wrap(
        "«Браузеры» добавит все браузеры этого компьютера.",
        x + 226.0,
        y + 1.0,
        w - 226.0,
        40.0,
        9.2,
        500,
        Align::Left,
        p.dim.mul_a(a),
    );
    y += 44.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- system -----------------------------------------------------
    settings_header(r, &p, "СИСТЕМА", x, y, w, a);
    y += 19.0;
    toggle_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Запускать с Windows",
        app.settings.autostart,
        Hit::ToggleAutostart,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 33.0;
    toggle_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Скрывать в играх",
        app.settings.hide_in_games,
        Hit::ToggleHideGames,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 35.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- quit -------------------------------------------------------
    let hover = app.hover == Some(Hit::Quit);
    r.fill_rrect(x, y, w, 34.0, 17.0, p.ov(if hover { 0.10 } else { 0.06 }).mul_a(a));
    r.text_cy(
        "Выход",
        x,
        y + 17.0,
        w,
        12.0,
        600,
        Align::Center,
        Color::rgb(0xFF6B6B).mul_a(if hover { a } else { a * 0.9 }),
    );
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        Hit::Quit,
        Rect4::new(x, y, w, 34.0),
    );
    y += 44.0;
    } else if app.settings_section == SettingsSection::Appearance {
    // ---- interface scale --------------------------------------------
    settings_header(r, &p, "МАСШТАБ ИНТЕРФЕЙСА", x, y, w, a);
    y += 19.0;
    scale_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Размер острова",
        "Текст, иконки и отступы. Применяется сразу",
        app.settings.ui_scale,
        80,
        200,
        Hit::UiScale,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 56.0;
    scale_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Ширина острова",
        "Насколько широко раскрывается остров",
        app.settings.width,
        100,
        160,
        Hit::IslandWidth,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 56.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- new year decoration ---------------------------------------
    settings_header(r, &p, "НОВОГОДНЕЕ ОФОРМЛЕНИЕ", x, y, w, a);
    y += 19.0;
    toggle_row_desc(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Снег в острове",
        "Медленные снежинки поверх страниц",
        app.settings.new_year_snow,
        Hit::ToggleNewYearSnow,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 46.0;
    toggle_row_desc(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Гирлянда по краю",
        "Цветные лампочки вокруг острова",
        app.settings.new_year_garland,
        Hit::ToggleNewYearGarland,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 50.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- skin -------------------------------------------------------
    r.text_cy(
        "Скин острова",
        x,
        y + 10.0,
        w,
        12.4,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    y += 21.0;
    segmented(
        r,
        app,
        &p,
        x,
        y,
        w,
        22.0,
        &[
            (
                "Обычный",
                app.settings.skin == IslandSkin::Static,
                Hit::SetSkin(IslandSkin::Static),
            ),
            (
                "Жидкое",
                app.settings.skin == IslandSkin::Liquid,
                Hit::SetSkin(IslandSkin::Liquid),
            ),
            (
                "Стекло",
                app.settings.skin == IslandSkin::Glass,
                Hit::SetSkin(IslandSkin::Glass),
            ),
        ],
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 30.0;
    let skin_hint = match app.settings.skin {
        IslandSkin::Static => "Плотный фон выбранного цвета: спокойный и предсказуемый.",
        IslandSkin::Liquid => {
            "Жидкий остров ведёт себя как желе: дрожит от музыки и тянется за курсором."
        }
        IslandSkin::Glass => {
            "Стекло преломляет стол за островом. На скриншотах острова не будет."
        }
    };
    r.text_wrap(
        skin_hint,
        x,
        y,
        w,
        26.0,
        9.6,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    y += 30.0;

    // ---- nickname + welcome preview ---------------------------------
    let nickname = app.settings.nickname.clone();
    ai_field_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "ИМЯ В ПРИВЕТСТВИИ",
        &nickname,
        "User",
        AiField::Nickname,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 58.0;
    let preview_w = 170.0;
    let preview_hover = app.hover == Some(Hit::ToggleWelcome);
    r.fill_rrect(
        x,
        y,
        preview_w,
        24.0,
        12.0,
        p.ov(if preview_hover { 0.12 } else { 0.07 }).mul_a(a),
    );
    r.text_cy(
        "Показать приветствие",
        x,
        y + 12.0,
        preview_w,
        9.4,
        600,
        Align::Center,
        p.text.mul_a(0.92 * a),
    );
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        Hit::ToggleWelcome,
        Rect4::new(x, y, preview_w, 24.0),
    );
    y += 34.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- shape ------------------------------------------------------
    r.text_cy(
        "Форма острова",
        x,
        y + 10.0,
        w - 112.0,
        12.4,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    segmented(
        r,
        app,
        &p,
        x + w - 108.0,
        y,
        108.0,
        22.0,
        &[
            ("Вырез", app.settings.shape == IslandShape::Notch, Hit::SetShape(IslandShape::Notch)),
            ("Капсула", app.settings.shape == IslandShape::Capsule, Hit::SetShape(IslandShape::Capsule)),
        ],
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 29.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- theme ------------------------------------------------------
    r.text_cy(
        "Тема острова",
        x,
        y + 10.0,
        w - 238.0,
        11.8,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    segmented(
        r,
        app,
        &p,
        x + w - 230.0,
        y,
        230.0,
        22.0,
        &[
            ("Тёмная", app.settings.theme == IslandTheme::Dark, Hit::SetTheme(IslandTheme::Dark)),
            ("Светлая", app.settings.theme == IslandTheme::Light, Hit::SetTheme(IslandTheme::Light)),
            ("Как в Windows", app.settings.theme == IslandTheme::Auto, Hit::SetTheme(IslandTheme::Auto)),
        ],
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 29.0;
    r.text_wrap(
        "Цвета самого острова. Тему Windows переключает центр управления.",
        x,
        y,
        w,
        26.0,
        9.6,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    y += 27.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- colour -----------------------------------------------------
    r.text_cy(
        "Цвет острова",
        x,
        y + 10.0,
        w,
        12.4,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    y += 24.0;
    r.text_wrap(
        "Свой цвет вместо цвета темы. Текст на острове сам станет светлым или тёмным.",
        x,
        y,
        w,
        30.0,
        10.0,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    y += 34.0;

    let sw = 24.0;
    let gap = (w - sw * ISLAND_COLORS.len() as f32) / (ISLAND_COLORS.len() as f32 - 1.0);
    let cy = y + 13.0;
    for (i, choice) in ISLAND_COLORS.iter().enumerate() {
        let cx = x + sw / 2.0 + i as f32 * (sw + gap);
        let selected = app.settings.island_color == *choice;
        let inner = if selected { 11.5 } else { 11.0 };
        if selected {
            r.fill_circle(cx, cy, 13.5, p.text.mul_a(a));
        } else {
            r.fill_circle(cx, cy, 12.5, p.ov(0.14).mul_a(a));
        }
        match choice {
            None => {
                r.push_round_clip(cx - inner, cy - inner, inner * 2.0, inner * 2.0, inner, 1.0);
                r.fill_rect(cx - inner, cy - inner, inner * 2.0, inner * 2.0, Color::WHITE.mul_a(a));
                r.fill_rect(cx, cy - inner, inner, inner * 2.0, Color::rgb(0x202024).mul_a(a));
                r.pop_round_clip();
            }
            Some(hex) => {
                r.fill_circle(cx, cy, inner, Color::rgb(*hex).mul_a(a));
                if selected {
                    let fg = if luminance(*hex) > 0.6 { Color::BLACK } else { Color::WHITE };
                    r.icon_check(cx, cy, 10.0, fg.mul_a(a), 1.8);
                }
            }
        }
        visible_hit(
            app,
            interactive,
            view_y,
            view_h,
            Hit::SetColor(*choice),
            Rect4::new(cx - 14.0, cy - 14.0, 28.0, 28.0),
        );
    }
    y += 32.0;
    r.text_cy(
        "Нажмите на выбранный цвет ещё раз, чтобы вернуть цвет темы",
        x,
        y + 7.0,
        w,
        9.6,
        500,
        Align::Left,
        p.dim.mul_a(a),
    );
    y += 19.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- accent -----------------------------------------------------
    r.text_cy(
        "Акцентный цвет",
        x,
        y + 10.0,
        w,
        12.4,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    y += 24.0;
    r.text_wrap(
        "Цвет выделений, отмеченных строк, кнопок и подсветки вкладок.",
        x,
        y,
        w,
        28.0,
        10.0,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    y += 32.0;

    let sw = 22.0;
    let gap = (w - sw * ACCENT_COLORS.len() as f32) / (ACCENT_COLORS.len() as f32 - 1.0);
    let cy = y + 12.0;
    for (i, hex) in ACCENT_COLORS.iter().enumerate() {
        let cx = x + sw / 2.0 + i as f32 * (sw + gap);
        let selected = app.settings.accent_color == *hex;
        if selected {
            r.fill_circle(cx, cy, 13.0, p.text.mul_a(a));
        } else {
            r.fill_circle(cx, cy, 12.0, p.ov(0.14).mul_a(a));
        }
        r.fill_circle(cx, cy, 10.0, Color::rgb(*hex).mul_a(a));
        if selected {
            let fg = if luminance(*hex) > 0.6 {
                Color::BLACK
            } else {
                Color::WHITE
            };
            r.icon_check(cx, cy, 9.0, fg.mul_a(a), 1.7);
        }
        visible_hit(
            app,
            interactive,
            view_y,
            view_h,
            Hit::SetAccent(*hex),
            Rect4::new(cx - 13.0, cy - 13.0, 26.0, 26.0),
        );
    }
    y += 30.0;

    // Free hue strip for any custom accent.
    let hue_y = y + 2.0;
    let hue_h = 8.0;
    let steps = 90;
    r.push_round_clip(x, hue_y, w, hue_h, hue_h / 2.0, 1.0);
    for i in 0..steps {
        let h = i as f32 / steps as f32 * 360.0;
        let c = Color::from_hsv(h, 0.85, 1.0).mul_a(a);
        r.fill_rect(
            x + w * i as f32 / steps as f32,
            hue_y,
            w / steps as f32 + 0.6,
            hue_h,
            c,
        );
    }
    r.pop_round_clip();
    let (cur_h, cur_s, _) = Color::rgb(app.settings.accent_color).to_hsv();
    if cur_s > 0.08 {
        let mark_x = x + w * (cur_h / 360.0).clamp(0.0, 1.0);
        r.fill_circle(mark_x, hue_y + hue_h / 2.0, 6.5, Color::WHITE.mul_a(a));
        r.fill_circle(
            mark_x,
            hue_y + hue_h / 2.0,
            4.2,
            Color::rgb(app.settings.accent_color).mul_a(a),
        );
    }
    visible_hit(
        app,
        interactive,
        view_y,
        view_h,
        Hit::AccentHue,
        Rect4::new(x, hue_y - 8.0, w, hue_h + 16.0),
    );
    r.text_cy(
        "Свой оттенок",
        x,
        y + 18.0,
        120.0,
        8.8,
        500,
        Align::Left,
        p.dim.mul_a(a),
    );
    y += 26.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- opacity ----------------------------------------------------
    slider_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Прозрачность острова",
        "Насколько фон пропускает рабочий стол; текст остаётся читаемым",
        app.settings.opacity,
        40,
        100,
        Hit::IslandOpacity,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 56.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- equalizer --------------------------------------------------
    settings_header(r, &p, "ЭКВАЛАЙЗЕР", x, y, w, a);
    y += 19.0;
    slider_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Сила реакции",
        "Насколько высоко полоски прыгают от звука",
        app.settings.eq_gain,
        20,
        200,
        Hit::EqGain,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 56.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- shortcut dock ----------------------------------------------
    settings_header(r, &p, "БЫСТРЫЙ ДОСТУП", x, y, w, a);
    y += 19.0;
    toggle_row_desc(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Приложения под плеером",
        "Полоса с ярлыками внизу страницы музыки",
        app.settings.dock_enabled,
        Hit::ToggleDock,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 46.0;
    if app.settings.dock_enabled {
        r.text_wrap(
            "Добавьте ярлыки .lnk или .exe — иконка берётся из самого ярлыка. Наведите на иконку под плеером, чтобы убрать её.",
            x,
            y,
            w,
            30.0,
            9.8,
            500,
            Align::Left,
            p.muted.mul_a(a),
        );
        y += 34.0;
        let dock = app.settings.dock.clone();
        if !dock.is_empty() {
            let list_h = (dock.len() as f32 * 21.0 + 12.0).clamp(32.0, 220.0);
            r.fill_rrect(x, y, w, list_h, 12.0, p.ov(0.05).mul_a(a));
            r.stroke_rrect(
                x + 0.5,
                y + 0.5,
                w - 1.0,
                list_h - 1.0,
                11.5,
                1.0,
                p.ov(0.07).mul_a(a),
                false,
            );
            for (i, path) in dock.iter().enumerate() {
                let ry = y + 6.0 + i as f32 * 21.0;
                if ry + 19.0 > y + list_h {
                    break;
                }
                let hit = Hit::DockRemove(i);
                if app.hover == Some(hit) {
                    r.fill_rrect(x + 5.0, ry - 2.0, w - 10.0, 20.0, 6.0, p.ov(0.07).mul_a(a));
                }
                let name = crate::system::shortcut_label(path);
                r.text_cy(
                    &name,
                    x + 12.0,
                    ry + 9.5,
                    w - 44.0,
                    11.0,
                    500,
                    Align::Left,
                    p.text.mul_a(a),
                );
                r.icon_x(x + w - 18.0, ry + 8.5, 10.0, p.dim.mul_a(a), 1.5);
                visible_hit(
                    app,
                    interactive,
                    view_y,
                    view_h,
                    hit,
                    Rect4::new(x + 4.0, ry - 2.0, w - 8.0, 20.0),
                );
            }
            y += list_h + 8.0;
        }
        small_button(
            r,
            app,
            &p,
            x,
            y,
            148.0,
            26.0,
            "Добавить ярлык",
            Hit::DockAdd,
            a,
            interactive,
            view_y,
            view_h,
        );
        y += 34.0;
    }
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- privacy indicators -----------------------------------------
    settings_header(r, &p, "ИНДИКАТОРЫ", x, y, w, a);
    y += 19.0;
    toggle_row_desc(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Точки микрофона и камеры",
        "Не показывать в свёрнутом острове",
        app.settings.hide_idle_dots,
        Hit::ToggleIdleDots,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 46.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- island tabs ------------------------------------------------
    settings_header(r, &p, "ВКЛАДКИ ОСТРОВА", x, y, w, a);
    y += 19.0;
    r.text_wrap(
        "Выключенные вкладки исчезают из верхней панели. Настройки остаются всегда, чтобы их можно было вернуть.",
        x,
        y,
        w,
        28.0,
        9.8,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    y += 32.0;
    tab_toggle_grid(r, app, &p, x, y, w, a, interactive, view_y, view_h);
    // Nine tabs in three rows, with an 8 px gutter between them.
    y += 3.0 * 30.0 + 2.0 * 8.0 + 2.0;
    } else if app.settings_section == SettingsSection::Ai {
    // ---- AI ---------------------------------------------------------
    settings_header(r, &p, "НЕЙРОСЕТЬ", x, y, w, a);
    y += 19.0;
    r.text_wrap(
        "Любой OpenAI-совместимый сервер. Ключ хранится в settings.ini обычным текстом.",
        x,
        y,
        w,
        30.0,
        9.8,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    y += 34.0;

    let base = app.settings.ai_base.clone();
    let key = app.settings.ai_key.clone();
    let model = app.settings.ai_model.clone();
    let system_prompt = app.settings.ai_system.clone();
    let ai_mode = app.settings.ai_mode;

    ai_field_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Адрес API",
        &base,
        "https://api.openai.com/v1",
        AiField::Base,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 60.0;
    ai_field_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Ключ",
        &key,
        "sk-…",
        AiField::Key,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 60.0;
    ai_field_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Модель",
        &model,
        "gpt-4o-mini",
        AiField::Model,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 60.0;

    let workspace = app.settings.ai_workspace.clone();
    y += ai_multiline_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Рабочая папка",
        &workspace,
        "по умолчанию — папка запуска",
        AiField::Workspace,
        120.0,
        a,
        interactive,
        view_y,
        view_h,
    );

    r.text_cy(
        "Режим API",
        x,
        y + 9.0,
        w - 158.0,
        11.4,
        600,
        Align::Left,
        p.text.mul_a(a),
    );
    segmented(
        r,
        app,
        &p,
        x + w - 152.0,
        y,
        152.0,
        22.0,
        &[
            (
                "Chat",
                ai_mode == crate::system::AiMode::ChatCompletions,
                Hit::SetAiMode(crate::system::AiMode::ChatCompletions),
            ),
            (
                "Responses",
                ai_mode == crate::system::AiMode::Responses,
                Hit::SetAiMode(crate::system::AiMode::Responses),
            ),
        ],
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 27.0;
    r.text_wrap(
        "Chat — /chat/completions, Responses — /responses. Если сервер умеет только один, выберите его.",
        x,
        y,
        w,
        28.0,
        9.4,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    y += 30.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    y += ai_multiline_row(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Системный промпт",
        &system_prompt,
        "Как ассистенту отвечать",
        AiField::System,
        210.0,
        a,
        interactive,
        view_y,
        view_h,
    );
    let workspace_path = app.agent_workspace();
    let workspace_ok = workspace_path.is_dir();
    let workspace_hint = if workspace_ok {
        format!(
            "Агент работает в: {}\nПроверить связь можно в чате.",
            workspace_path.display()
        )
    } else {
        format!(
            "Папка не найдена: {}\nУкажите существующую папку проекта.",
            workspace_path.display()
        )
    };
    r.text_wrap(
        &workspace_hint,
        x,
        y,
        w,
        30.0,
        9.4,
        500,
        Align::Left,
        if workspace_ok {
            p.dim.mul_a(a)
        } else {
            accent_color().mul_a(a)
        },
    );
    y += 32.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;
    settings_header(r, &p, "АГЕНТ", x, y, w, a);
    y += 19.0;
    toggle_row_desc(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Режим агента",
        "Читать и править файлы, запускать проверки",
        app.settings.ai_agent,
        Hit::ToggleAiAgent,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 46.0;
    toggle_row_desc(
        r,
        app,
        &p,
        x,
        y,
        w,
        "Подтверждать опасное",
        "Команды и удаление файлов — только с согласия",
        app.settings.ai_confirm,
        Hit::ToggleAiConfirm,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 46.0;
    r.text_wrap(
        "Инструменты агента: list_dir, read_file, write_file, edit_file, search_files, find_files, delete_path, run_command. Все пути ограничены рабочей папкой.",
        x,
        y,
        w,
        34.0,
        9.4,
        500,
        Align::Left,
        p.dim.mul_a(a),
    );
    y += 34.0;
    } else if app.settings_section == SettingsSection::Updates {
        y = update_view(r, app, &p, x, y, w, a, interactive, view_y, view_h);
    }

    r.pop_round_clip();

    let content_h = (y - content_top) + 10.0;
    app.settings_max_scroll = (content_h - view_h).max(0.0);
    if app.settings_scroll > app.settings_max_scroll {
        app.settings_scroll = app.settings_max_scroll;
    }
    app.settings_scroll_target = app
        .settings_scroll_target
        .clamp(0.0, app.settings_max_scroll);
    let (scroll, max) = (app.settings_scroll, app.settings_max_scroll);
    scrollbar_drag(
        r,
        app,
        &p,
        crate::app::ScrollArea::Settings,
        px + pw - 7.0,
        view_y + 4.0,
        view_h - 8.0,
        scroll,
        max,
        a,
        interactive,
    );
}

/// Accent-tinted pill button used by the update card.
fn accent_button(
    r: &mut Renderer,
    app: &mut App,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    hit: Hit,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) {
    let hover = app.hover == Some(hit);
    r.fill_rrect(
        x,
        y,
        w,
        h,
        h / 2.0,
        accent_color().with_a(if hover { 0.30 } else { 0.20 } * a),
    );
    r.stroke_rrect(
        x + 0.5,
        y + 0.5,
        w - 1.0,
        h - 1.0,
        h / 2.0,
        1.0,
        accent_color().with_a(0.45 * a),
        false,
    );
    r.text_cy(
        label,
        x,
        y + h / 2.0,
        w,
        10.6,
        700,
        Align::Center,
        accent_color().mul_a(a),
    );
    visible_hit(app, interactive, view_y, view_h, hit, Rect4::new(x, y, w, h));
}

/// Settings → Обновления: installed version, check state and one big button.
fn update_view(
    r: &mut Renderer,
    app: &mut App,
    p: &Pal,
    x: f32,
    y0: f32,
    w: f32,
    a: f32,
    interactive: bool,
    view_y: f32,
    view_h: f32,
) -> f32 {
    use crate::update::{State, VERSION};

    let mut y = y0;
    let card_h = 88.0;

    // ---- version card ---------------------------------------------------
    r.fill_rrect(x, y, w, card_h, 13.0, p.ov(0.055).mul_a(a));
    r.stroke_rrect(
        x + 0.5,
        y + 0.5,
        w - 1.0,
        card_h - 1.0,
        13.0,
        1.0,
        p.ov(0.06).mul_a(a),
        false,
    );
    r.fill_circle(x + 23.0, y + 26.0, 11.0, accent_color().with_a(0.14 * a));
    r.icon_refresh(x + 23.0, y + 26.0, 13.0, accent_color().mul_a(a));
    r.text_cy(
        "MellowBar",
        x + 42.0,
        y + 23.0,
        w - 160.0,
        13.4,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    r.text_cy(
        &format!("Версия {VERSION}"),
        x + 42.0,
        y + 38.0,
        w - 160.0,
        9.4,
        500,
        Align::Left,
        p.dim.mul_a(0.95 * a),
    );

    let (status, status_col) = match &app.update_state {
        State::Idle => ("Последняя версия установлена".to_string(), p.muted.mul_a(a)),
        State::Checking => ("Проверяем GitHub…".to_string(), p.muted.mul_a(a)),
        State::Available(release) => (
            format!("Вышло обновление {}", release.version),
            accent_color().mul_a(a),
        ),
        State::Installing => (
            "Скачиваем обновление…".to_string(),
            accent_color().mul_a(a),
        ),
        State::Failed(message) => (message.clone(), Color::rgb(0xFF6B6B).mul_a(a)),
    };
    let status = fit_text(r, &status, 10.0, 600, w - 146.0);
    r.text_cy(
        &status,
        x + 14.0,
        y + 60.0,
        w - 146.0,
        10.0,
        600,
        Align::Left,
        status_col,
    );

    let bw = 104.0;
    let bh = 28.0;
    let bx = x + w - 14.0 - bw;
    let by = y + 18.0;
    match &app.update_state {
        State::Available(_) => accent_button(
            r,
            app,
            bx,
            by,
            bw,
            bh,
            "Обновить",
            Hit::UpdateNow,
            a,
            interactive,
            view_y,
            view_h,
        ),
        State::Checking | State::Installing => {
            r.fill_rrect(bx, by, bw, bh, bh / 2.0, p.ov(0.06).mul_a(a));
            r.text_cy(
                "Подождите",
                bx,
                by + bh / 2.0,
                bw,
                10.4,
                600,
                Align::Center,
                p.dim.mul_a(0.9 * a),
            );
        }
        _ => small_button(
            r,
            app,
            p,
            bx,
            by,
            bw,
            bh,
            "Проверить",
            Hit::UpdateCheck,
            a,
            interactive,
            view_y,
            view_h,
        ),
    }
    y += card_h + 14.0;

    // ---- explanation ----------------------------------------------------
    settings_header(r, &p, "КАК ЭТО РАБОТАЕТ", x, y, w, a);
    y += 19.0;
    r.text_wrap(
        "Остров проверяет релизы на GitHub при запуске и каждые 6 часов. Кнопка «Обновить» скачивает новый mellowbar.exe, подменяет текущий файл и сразу перезапускает программу. Настройки и данные в %APPDATA%\\MellowBar не трогаются.",
        x,
        y,
        w,
        62.0,
        9.6,
        500,
        Align::Left,
        p.muted.mul_a(a),
    );
    y += 64.0;
    divider(r, &p, x, y, w, a);
    y += 12.0;

    // ---- where the builds come from -------------------------------------
    settings_header(r, &p, "ИСТОЧНИК", x, y, w, a);
    y += 19.0;
    let repo = app.settings.update_repo.trim();
    let source = if repo.is_empty() {
        "репозиторий не указан".to_string()
    } else {
        format!("github.com/{repo}")
    };
    r.text_cy(
        &source,
        x,
        y + 11.0,
        w - 128.0,
        10.2,
        600,
        Align::Left,
        p.text.mul_a(a),
    );
    small_button(
        r,
        app,
        p,
        x + w - 120.0,
        y,
        120.0,
        22.0,
        "Открыть на GitHub",
        Hit::UpdatePage,
        a,
        interactive,
        view_y,
        view_h,
    );
    y += 26.0;
    r.text_wrap(
        "Другой репозиторий задаётся строкой update_repo=owner/name в settings.ini. Если в релизе нет готового exe, кнопка открывает страницу загрузки.",
        x,
        y,
        w,
        30.0,
        9.2,
        500,
        Align::Left,
        p.dim.mul_a(0.9 * a),
    );
    y += 32.0;
    y
}

fn picker_view(
    r: &mut Renderer,
    app: &mut App,
    px: f32,
    py: f32,
    pw: f32,
    ph: f32,
    a: f32,
    interactive: bool,
) {
    let p = palette(app);
    let view_x = px + 2.0;
    let view_y = py + 45.0;
    let view_w = pw - 4.0;
    let view_h = ph - 51.0;
    let list_y = view_y + 34.0;
    let list_h = view_h - 34.0;
    let apps = app.picker.clone().unwrap_or_default();

    r.text_cy(
        "Выберите программы",
        px + 16.0,
        view_y + 14.0,
        pw - 100.0,
        12.4,
        700,
        Align::Left,
        p.text.mul_a(a),
    );
    small_button(
        r,
        app,
        &p,
        px + pw - 76.0,
        view_y + 3.0,
        60.0,
        22.0,
        "Готово",
        Hit::PickerDone,
        a,
        interactive,
        view_y,
        view_h,
    );

    r.push_round_clip(view_x, list_y, view_w, list_h, 0.0, 1.0);
    let mut y = list_y + 4.0 - app.picker_scroll;
    if apps.is_empty() {
        r.text_cy(
            "Нет открытых приложений",
            px + 16.0,
            list_y + list_h / 2.0,
            pw - 32.0,
            11.0,
            500,
            Align::Center,
            p.dim.mul_a(a),
        );
    } else {
        for (i, name) in apps.iter().enumerate() {
            let hit = Hit::PickerPick(i);
            let on = app
                .settings
                .excluded_apps
                .iter()
                .any(|p| p.eq_ignore_ascii_case(name));
            if app.hover == Some(hit) {
                r.fill_rrect(px + 12.0, y - 2.0, pw - 24.0, 25.0, 7.0, p.ov(0.07).mul_a(a));
            }
            r.text_cy(name, px + 20.0, y + 10.5, pw - 90.0, 11.2, 500, Align::Left, p.text.mul_a(a));
            let bx = px + pw - 30.0;
            r.fill_circle(
                bx,
                y + 10.5,
                8.0,
                if on {
                    C_GREEN.mul_a(a)
                } else {
                    p.ov(0.12).mul_a(a)
                },
            );
            if on {
                r.icon_check(bx, y + 10.5, 10.0, Color::WHITE.mul_a(a), 1.8);
            }
            visible_hit(
                app,
                interactive,
                list_y,
                list_h,
                hit,
                Rect4::new(px + 12.0, y - 2.0, pw - 24.0, 25.0),
            );
            y += 25.0;
        }
    }
    y += 4.0;
    r.pop_round_clip();

    let content_h = (y - (list_y + 4.0)) + 8.0;
    app.picker_max_scroll = (content_h - list_h).max(0.0);
    app.picker_scroll = app.picker_scroll.clamp(0.0, app.picker_max_scroll);
    let (scroll, max) = (app.picker_scroll, app.picker_max_scroll);
    scrollbar_drag(
        r,
        app,
        &p,
        crate::app::ScrollArea::Picker,
        px + pw - 7.0,
        list_y + 4.0,
        list_h - 8.0,
        scroll,
        max,
        a,
        interactive,
    );
}

#[cfg(test)]
mod tests {
    use super::{luminance, readable_accent, scrollbar_thumb_height};

    #[test]
    fn light_accent_stays_readable_on_light_theme() {
        // Pure white would vanish on the white panel, so it is darkened.
        assert!(luminance(readable_accent(0xFFFFFF, true)) < 0.6);
        // Saturated or already dark accents keep their exact colour.
        assert_eq!(readable_accent(0xFF453A, true), 0xFF453A);
        assert_eq!(readable_accent(0xFFFFFF, false), 0xFFFFFF);
    }

    #[test]
    fn scrollbar_thumb_survives_short_tracks() {
        // Chat opens with a spring animation; for a few frames the scrollbar
        // track is shorter than the minimum thumb.
        assert_eq!(scrollbar_thumb_height(21.718842, 500.0), 21.718842);
        assert_eq!(scrollbar_thumb_height(0.0, 500.0), 0.0);
        assert_eq!(scrollbar_thumb_height(100.0, 900.0), 26.0);
        assert_eq!(scrollbar_thumb_height(100.0, 0.0), 100.0);
    }
}
