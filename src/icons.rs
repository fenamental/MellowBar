// Hand drawn vector icons on a 24x24 grid.

use crate::render::{Color, Renderer};

fn frame(cx: f32, cy: f32, size: f32) -> (impl Fn(f32) -> f32, impl Fn(f32) -> f32, f32) {
    let s = size / 24.0;
    let ox = cx - 12.0 * s;
    let oy = cy - 12.0 * s;
    (move |x| ox + x * s, move |y| oy + y * s, s)
}

impl Renderer {
    pub fn icon_music(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        self.fill_ellipse(px(9.0), py(16.7), 3.3 * s, 2.7 * s, c);
        self.line(px(12.1), py(17.0), px(12.1), py(5.0), 2.5 * s, c);
        let g = self
            .path(|p| {
                p.m(px(12.4), py(4.9));
                p.c(px(14.8), py(4.5), px(17.4), py(6.0), px(18.4), py(9.8));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 2.5 * s, c);
        }
    }

    pub fn icon_timer(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self.path(|p| p.circle(px(12.0), py(13.0), 7.3 * s)).ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.7 * s, c);
        }
        self.line(px(9.3), py(3.4), px(14.7), py(3.4), 2.1 * s, c);
        self.line(px(12.0), py(4.2), px(12.0), py(6.0), 1.9 * s, c);
        self.line(px(12.0), py(13.0), px(12.0), py(8.6), 1.8 * s, c);
        self.line(px(12.0), py(13.0), px(15.4), py(15.0), 1.8 * s, c);
    }

    pub fn icon_clip(&mut self, cx: f32, cy: f32, size: f32, c: Color, sw: f32) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(16.7), py(9.1));
                p.l(px(16.7), py(15.3));
                p.c(px(16.7), py(18.7), px(7.3), py(18.7), px(7.3), py(15.3));
                p.l(px(7.3), py(7.3));
                p.c(px(7.3), py(3.9), px(14.0), py(3.9), px(14.0), py(7.3));
                p.l(px(14.0), py(15.0));
                p.c(px(14.0), py(16.8), px(10.0), py(16.8), px(10.0), py(15.0));
                p.l(px(10.0), py(8.4));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, sw * s, c);
        }
    }

    pub fn icon_folder(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        self.fill_rrect(px(3.4), py(8.0), 17.2 * s, 12.4 * s, 3.0 * s, c);
        let g = self
            .path(|p| {
                p.m(px(3.4), py(9.2));
                p.l(px(3.4), py(7.0));
                p.c(px(3.4), py(5.9), px(4.3), py(5.0), px(5.4), py(5.0));
                p.l(px(9.4), py(5.0));
                p.c(px(10.2), py(5.0), px(10.9), py(5.4), px(11.4), py(6.1));
                p.l(px(12.4), py(9.2));
                p.close();
            })
            .ok();
        if let Some(g) = g {
            self.fill_path(&g, c);
        }
    }

    /// Outline folder used by the download card's "show in folder" button.
    pub fn icon_folder_outline(&mut self, cx: f32, cy: f32, size: f32, c: Color, sw: f32) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(3.2), py(9.0));
                p.l(px(3.2), py(6.4));
                p.c(px(3.2), py(5.3), px(4.1), py(4.4), px(5.2), py(4.4));
                p.l(px(9.0), py(4.4));
                p.c(px(9.9), py(4.4), px(10.6), py(4.8), px(11.2), py(5.6));
                p.l(px(12.2), py(7.0));
                p.l(px(18.8), py(7.0));
                p.c(px(19.9), py(7.0), px(20.8), py(7.9), px(20.8), py(9.0));
                p.l(px(20.8), py(17.2));
                p.c(px(20.8), py(18.3), px(19.9), py(19.2), px(18.8), py(19.2));
                p.l(px(5.2), py(19.2));
                p.c(px(4.1), py(19.2), px(3.2), py(18.3), px(3.2), py(17.2));
                p.close();
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, sw * s, c);
        }
    }

    pub fn icon_folder_plus(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        self.icon_folder(cx, cy - 1.0, size * 0.94, c);
        let s = size / 24.0;
        self.fill_circle(cx + 7.0 * s, cy + 7.0 * s, 5.4 * s, c);
        let bg = Color::rgb(0x0B0B0D);
        self.line(cx + 4.9 * s, cy + 7.0 * s, cx + 9.1 * s, cy + 7.0 * s, 1.7 * s, bg);
        self.line(cx + 7.0 * s, cy + 4.9 * s, cx + 7.0 * s, cy + 9.1 * s, 1.7 * s, bg);
    }

    pub fn icon_bars(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        self.fill_rrect(px(4.6), py(11.0), 3.4 * s, 8.6 * s, 1.7 * s, c);
        self.fill_rrect(px(10.3), py(4.6), 3.4 * s, 15.0 * s, 1.7 * s, c);
        self.fill_rrect(px(16.0), py(8.0), 3.4 * s, 11.6 * s, 1.7 * s, c);
    }

    /// Three faders, used for the app/output volume mixer.
    pub fn icon_mixer(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        for (x, knob_y) in [(5.2f32, 14.6f32), (12.0, 7.4), (18.8, 12.2)] {
            self.fill_rrect(
                px(x - 0.8),
                py(3.4),
                1.6 * s,
                17.2 * s,
                0.8 * s,
                c,
            );
            self.fill_circle(px(x), py(knob_y), 2.7 * s, c);
        }
    }

    /// Over-ear headphones, used as the master-output mixer icon.
    pub fn icon_headphones(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(4.4), py(14.2));
                p.c(px(4.4), py(5.4), px(19.6), py(5.4), px(19.6), py(14.2));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 2.3 * s, c);
        }
        self.fill_rrect(px(3.2), py(13.0), 4.6 * s, 7.2 * s, 2.2 * s, c);
        self.fill_rrect(px(16.2), py(13.0), 4.6 * s, 7.2 * s, 2.2 * s, c);
    }

    pub fn icon_gear(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                let teeth = 8;
                let r_out = 9.2;
                let r_root = 6.6;
                let step = std::f32::consts::TAU / teeth as f32;
                let mut first = true;
                for i in 0..teeth {
                    let a = i as f32 * step - std::f32::consts::FRAC_PI_2;
                    for (da, r) in [(-0.30, r_root), (-0.16, r_out), (0.16, r_out), (0.30, r_root)] {
                        let ang = a + da;
                        let x = px(12.0 + r * ang.cos());
                        let y = py(12.0 + r * ang.sin());
                        if first {
                            p.m(x, y);
                            first = false;
                        } else {
                            p.l(x, y);
                        }
                    }
                }
                p.close();
                p.circle(px(12.0), py(12.0), 2.9 * s);
            })
            .ok();
        if let Some(g) = g {
            self.fill_path(&g, c);
        }
    }

    pub fn icon_play(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, _s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(6.6), py(4.6));
                p.c(px(6.6), py(3.6), px(7.6), py(3.0), px(8.5), py(3.5));
                p.l(px(17.9), py(10.9));
                p.c(px(18.7), py(11.4), px(18.7), py(12.6), px(17.9), py(13.1));
                p.l(px(8.5), py(20.5));
                p.c(px(7.6), py(21.0), px(6.6), py(20.4), px(6.6), py(19.4));
                p.close();
            })
            .ok();
        if let Some(g) = g {
            self.fill_path(&g, c);
        }
    }

    pub fn icon_pause(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        self.fill_rrect(px(6.5), py(4.4), 4.2 * s, 15.2 * s, 2.1 * s, c);
        self.fill_rrect(px(13.1), py(4.4), 4.2 * s, 15.2 * s, 2.1 * s, c);
    }

    fn skip(&mut self, cx: f32, cy: f32, size: f32, c: Color, flip: bool) {
        let (px, py, _s) = frame(cx, cy, size);
        for offset in [5.6f32, 11.8] {
            let x = |v: f32| if flip { px(24.0 - v) } else { px(v) };
            let g = self
                .path(|p| {
                    p.m(x(offset), py(5.2));
                    p.l(x(offset + 6.6), py(12.0));
                    p.l(x(offset), py(18.8));
                    p.close();
                })
                .ok();
            if let Some(g) = g {
                self.fill_path(&g, c);
            }
        }
    }

    pub fn icon_prev(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        self.skip(cx, cy, size, c, true);
    }

    pub fn icon_next(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        self.skip(cx, cy, size, c, false);
    }

    pub fn icon_chat(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(5.8), py(4.6));
                p.l(px(18.2), py(4.6));
                p.c(px(19.7), py(4.6), px(20.4), py(5.4), px(20.4), py(6.8));
                p.l(px(20.4), py(15.4));
                p.c(px(20.4), py(16.8), px(19.7), py(17.6), px(18.2), py(17.6));
                p.l(px(10.0), py(17.6));
                p.l(px(6.4), py(20.6));
                p.l(px(6.6), py(17.6));
                p.l(px(5.8), py(17.6));
                p.c(px(4.3), py(17.6), px(3.6), py(16.8), px(3.6), py(15.4));
                p.l(px(3.6), py(6.8));
                p.c(px(3.6), py(5.4), px(4.3), py(4.6), px(5.8), py(4.6));
                p.close();
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.7 * s, c);
        }
        for i in 0..3 {
            self.fill_circle(px(8.4 + i as f32 * 3.6), py(11.1), 1.05 * s, c);
        }
    }

    pub fn icon_history(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        self.stroke_rrect(px(5.2), py(4.6), 13.6 * s, 13.6 * s, 6.8 * s, 1.7 * s, c, false);
        self.line(px(12.0), py(8.2), px(12.0), py(12.2), 1.7 * s, c);
        self.line(px(12.0), py(12.2), px(15.0), py(13.8), 1.7 * s, c);
        // small counter-clockwise arrow at the top-left
        let g = self
            .path(|p| {
                p.m(px(4.2), py(7.8));
                p.l(px(4.2), py(3.8));
                p.l(px(8.2), py(3.8));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.7 * s, c);
        }
    }

    pub fn icon_check(&mut self, cx: f32, cy: f32, size: f32, c: Color, sw: f32) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(5.0), py(12.4));
                p.l(px(10.0), py(17.2));
                p.l(px(19.2), py(6.8));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, sw * s, c);
        }
    }

    pub fn icon_x(&mut self, cx: f32, cy: f32, size: f32, c: Color, sw: f32) {
        let (px, py, s) = frame(cx, cy, size);
        self.line(px(6.4), py(6.4), px(17.6), py(17.6), sw * s, c);
        self.line(px(17.6), py(6.4), px(6.4), py(17.6), sw * s, c);
    }

    pub fn icon_plus(&mut self, cx: f32, cy: f32, size: f32, c: Color, sw: f32) {
        let (px, py, s) = frame(cx, cy, size);
        self.line(px(12.0), py(5.0), px(12.0), py(19.0), sw * s, c);
        self.line(px(5.0), py(12.0), px(19.0), py(12.0), sw * s, c);
    }

    /// Two offset rounded sheets: the usual "copy reply" glyph.
    pub fn icon_copy(&mut self, cx: f32, cy: f32, size: f32, c: Color, sw: f32) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(8.4), py(8.4));
                p.l(px(19.4), py(8.4));
                p.l(px(19.4), py(19.4));
                p.l(px(8.4), py(19.4));
                p.close();
                p.m(px(5.2), py(15.4));
                p.l(px(5.2), py(5.2));
                p.l(px(15.4), py(5.2));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, sw * s, c);
        }
    }

    pub fn icon_file(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(6.0), py(3.4));
                p.l(px(13.4), py(3.4));
                p.l(px(18.4), py(8.6));
                p.l(px(18.4), py(20.6));
                p.l(px(6.0), py(20.6));
                p.close();
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.7 * s, c);
        }
    }

    pub fn icon_note(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(5.6), py(3.4));
                p.l(px(13.6), py(3.4));
                p.l(px(18.4), py(8.4));
                p.l(px(18.4), py(20.6));
                p.l(px(5.6), py(20.6));
                p.close();
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.7 * s, c);
        }
        for y in [10.2f32, 13.8, 17.4] {
            self.line(px(9.0), py(y), px(15.0), py(y), 1.5 * s, c);
        }
    }

    pub fn icon_trash(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        self.line(px(4.6), py(6.4), px(19.4), py(6.4), 1.7 * s, c);
        self.line(px(9.2), py(3.6), px(14.8), py(3.6), 1.6 * s, c);
        let g = self
            .path(|p| {
                p.m(px(6.6), py(6.8));
                p.l(px(7.4), py(20.6));
                p.l(px(16.6), py(20.6));
                p.l(px(17.4), py(6.8));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.6 * s, c);
        }
        self.line(px(10.2), py(9.8), px(10.2), py(17.6), 1.4 * s, c);
        self.line(px(13.8), py(9.8), px(13.8), py(17.6), 1.4 * s, c);
    }

    /// A compact keyboard glyph: rounded body plus two rows of keys.
    pub fn icon_keyboard(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        self.stroke_rrect(
            px(2.8),
            py(6.4),
            18.4 * s,
            12.0 * s,
            2.6 * s,
            1.5 * s,
            c,
            false,
        );
        for row in 0..2 {
            let y = py(10.0 + row as f32 * 4.3);
            let mut x = px(5.8);
            for col in 0..4 {
                let w = if row == 1 && col == 3 { 4.2 } else { 2.4 };
                self.fill_rrect(x, y, w * s, 1.7 * s, 0.8 * s, c);
                x += if row == 1 && col == 3 { 5.2 } else { 3.4 } * s;
            }
        }
        self.fill_rrect(px(8.2), py(16.0), 7.6 * s, 1.5 * s, 0.7 * s, c);
    }

    /// Sun glyph for the monitor brightness row.
    pub fn icon_sun(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self.path(|p| p.circle(px(12.0), py(12.0), 4.4 * s)).ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.6 * s, c);
        }
        for (x1, y1, x2, y2) in [
            (12.0f32, 2.4f32, 12.0, 5.0),
            (12.0, 19.0, 12.0, 21.6),
            (2.4, 12.0, 5.0, 12.0),
            (19.0, 12.0, 21.6, 12.0),
            (5.2, 5.2, 7.2, 7.2),
            (16.8, 16.8, 18.8, 18.8),
            (16.8, 7.2, 18.8, 5.2),
            (5.2, 18.8, 7.2, 16.8),
        ] {
            self.line(px(x1), py(y1), px(x2), py(y2), 1.6 * s, c);
        }
    }

    /// Weather-tab glyph: a small sun behind a cloud.
    pub fn icon_weather(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self.path(|p| p.circle(px(8.2), py(7.6), 3.1 * s)).ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.5 * s, c);
        }
        for (x1, y1, x2, y2) in [
            (8.2f32, 2.0f32, 8.2, 3.5),
            (8.2, 11.7, 8.2, 13.2),
            (2.6, 7.6, 4.1, 7.6),
            (12.3, 7.6, 13.8, 7.6),
            (4.2, 3.6, 5.3, 4.7),
            (11.1, 10.5, 12.2, 11.6),
            (12.2, 3.6, 11.1, 4.7),
            (5.3, 10.5, 4.2, 11.6),
        ] {
            self.line(px(x1), py(y1), px(x2), py(y2), 1.4 * s, c);
        }
        self.fill_circle(px(10.6), py(15.0), 3.8 * s, c);
        self.fill_circle(px(15.0), py(13.6), 4.4 * s, c);
        self.fill_circle(px(18.3), py(15.6), 3.2 * s, c);
        self.fill_rrect(px(7.0), py(14.8), 14.2 * s, 5.4 * s, 2.7 * s, c);
    }

    /// Circular reload arrow, used by the weather refresh button.
    pub fn icon_refresh(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(18.8), py(10.6));
                p.c(px(18.2), py(6.6), px(15.4), py(3.4), px(12.0), py(3.4));
                p.c(px(7.3), py(3.4), px(3.4), py(7.3), px(3.4), py(12.0));
                p.c(px(3.4), py(16.7), px(7.3), py(20.6), px(12.0), py(20.6));
                p.c(px(16.0), py(20.6), px(18.8), py(18.0), px(19.6), py(14.4));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.8 * s, c);
        }
        self.line(px(15.5), py(10.8), px(19.2), py(10.4), 1.8 * s, c);
        self.line(px(19.2), py(10.4), px(20.0), py(13.0), 1.8 * s, c);
    }

    /// Filled shield used by the VPN country badge.
    pub fn icon_shield(&mut self, cx: f32, cy: f32, size: f32, c: Color) {        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(12.0), py(2.8));
                p.l(px(19.6), py(5.8));
                p.l(px(19.6), py(11.0));
                p.c(px(19.6), py(16.4), px(16.0), py(19.8), px(12.0), py(21.4));
                p.c(px(8.0), py(19.8), px(4.4), py(16.4), px(4.4), py(11.0));
                p.l(px(4.4), py(5.8));
                p.close();
            })
            .ok();
        if let Some(g) = g {
            self.fill_path(&g, c);
        }
        // A small check inside the shield.
        let w = Color::rgba(0x0B0B0D, 0.9);
        self.line(px(8.4), py(11.6), px(11.0), py(14.0), 1.6 * s, w);
        self.line(px(11.0), py(14.0), px(15.8), py(8.9), 1.6 * s, w);
    }

    /// Friendly "Clyde" silhouette for the Discord tab.
    pub fn icon_discord(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(8.4), py(5.6));
                p.c(px(9.9), py(5.0), px(14.1), py(5.0), px(15.6), py(5.6));
                p.c(px(19.0), py(6.7), px(21.1), py(10.5), px(20.6), py(14.9));
                p.c(px(20.3), py(17.7), px(18.5), py(19.3), px(16.5), py(18.7));
                p.c(px(15.5), py(18.4), px(14.8), py(17.9), px(14.1), py(17.3));
                p.c(px(12.8), py(16.3), px(11.2), py(16.3), px(9.9), py(17.3));
                p.c(px(9.2), py(17.9), px(8.5), py(18.4), px(7.5), py(18.7));
                p.c(px(5.5), py(19.3), px(3.7), py(17.7), px(3.4), py(14.9));
                p.c(px(2.9), py(10.5), px(5.0), py(6.7), px(8.4), py(5.6));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.9 * s, c);
        }
        self.fill_ellipse(px(9.2), py(12.0), 1.55 * s, 1.95 * s, c);
        self.fill_ellipse(px(14.8), py(12.0), 1.55 * s, 1.95 * s, c);
    }

    /// Microphone; `muted` adds the diagonal slash.
    pub fn icon_mic(&mut self, cx: f32, cy: f32, size: f32, c: Color, muted: bool) {
        let (px, py, s) = frame(cx, cy, size);
        self.fill_rrect(px(9.0), py(3.2), 6.0 * s, 10.4 * s, 3.0 * s, c);
        let g = self
            .path(|p| {
                p.m(px(6.0), py(11.2));
                p.c(px(6.0), py(16.4), px(8.6), py(19.0), px(12.0), py(19.0));
                p.c(px(15.4), py(19.0), px(18.0), py(16.4), px(18.0), py(11.2));
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.7 * s, c);
        }
        self.line(px(12.0), py(18.8), px(12.0), py(21.2), 1.7 * s, c);
        if muted {
            self.line(px(4.0), py(4.0), px(20.0), py(20.0), 2.0 * s, c);
        }
    }

    /// Screen-share monitor with a small stand.
    pub fn icon_screen(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        let g = self
            .path(|p| {
                p.m(px(3.0), py(4.6));
                p.l(px(21.0), py(4.6));
                p.l(px(21.0), py(16.2));
                p.l(px(3.0), py(16.2));
                p.close();
            })
            .ok();
        if let Some(g) = g {
            self.stroke_path(&g, 1.7 * s, c);
        }
        self.line(px(12.0), py(16.2), px(12.0), py(19.6), 1.7 * s, c);
        self.line(px(8.0), py(20.4), px(16.0), py(20.4), 1.7 * s, c);
    }

    /// Video camera.
    pub fn icon_camera(&mut self, cx: f32, cy: f32, size: f32, c: Color) {
        let (px, py, s) = frame(cx, cy, size);
        self.fill_rrect(px(2.8), py(6.8), 13.2 * s, 10.4 * s, 3.0 * s, c);
        let g = self
            .path(|p| {
                p.m(px(16.8), py(10.6));
                p.l(px(21.0), py(8.0));
                p.l(px(21.0), py(16.0));
                p.l(px(16.8), py(13.4));
                p.close();
            })
            .ok();
        if let Some(g) = g {
            self.fill_path(&g, c);
        }
    }
}
