//! Glyph rasterization from TrueType outlines by glyph id.

use ab_glyph_rasterizer::{point, Point, Rasterizer};
use ttf_parser::{GlyphId, OutlineBuilder};

use crate::fonts::Glyphs;

use crate::canvas::Canvas;

/// Reusable rasterizer (keeps its accumulation buffer between glyphs).
pub struct GlyphRasterizer {
    r: Rasterizer,
}

impl Default for GlyphRasterizer {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) struct Sink<'a> {
    r: &'a mut Rasterizer,
    scale: f32,
    ox: f32,
    oy: f32,
    cur: Point,
    start: Point,
}

impl<'a> Sink<'a> {
    pub(crate) fn new(r: &'a mut Rasterizer, scale: f32, ox: f32, oy: f32) -> Self {
        Sink { r, scale, ox, oy, cur: point(0.0, 0.0), start: point(0.0, 0.0) }
    }
    #[inline]
    fn map(&self, x: f32, y: f32) -> Point {
        point(self.ox + x * self.scale, self.oy - y * self.scale)
    }
}

impl OutlineBuilder for Sink<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.cur = p;
        self.start = p;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.r.draw_line(self.cur, p);
        self.cur = p;
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let c = self.map(x1, y1);
        let p = self.map(x, y);
        self.r.draw_quad(self.cur, c, p);
        self.cur = p;
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let c1 = self.map(x1, y1);
        let c2 = self.map(x2, y2);
        let p = self.map(x, y);
        self.r.draw_cubic(self.cur, c1, c2, p);
        self.cur = p;
    }
    fn close(&mut self) {
        if self.cur != self.start {
            self.r.draw_line(self.cur, self.start);
            self.cur = self.start;
        }
    }
}

impl GlyphRasterizer {
    pub fn new() -> Self {
        GlyphRasterizer { r: Rasterizer::new(1, 1) }
    }

    /// Draw `glyph` with its origin at device position (`x`, `y`) (baseline,
    /// y grows downwards) at `scale` pixels per font unit. Fractional
    /// positions are honoured, so the same glyph may land on different
    /// subpixel phases.
    ///
    /// Returns `false` if the glyph has no outline (space or missing glyph).
    pub fn draw(&mut self, canvas: &mut Canvas, face: &dyn Glyphs, glyph: GlyphId, scale: f32, x: f32, y: f32) -> bool {
        self.draw_ink(canvas, face, glyph, scale, x, y, 255)
    }

    /// [`draw`](Self::draw) with the coverage scaled by `ink` / 255.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_ink(&mut self, canvas: &mut Canvas, face: &dyn Glyphs, glyph: GlyphId, scale: f32, x: f32, y: f32, ink: u8) -> bool {
        let Some(bbox) = face.glyph_bounding_box(glyph) else {
            return false;
        };
        // Device-space bounds of the glyph, padded by one pixel for AA.
        let dx0 = x + bbox.x_min as f32 * scale;
        let dx1 = x + bbox.x_max as f32 * scale;
        let dy0 = y - bbox.y_max as f32 * scale;
        let dy1 = y - bbox.y_min as f32 * scale;
        let px0 = floor_i32(dx0) - 1;
        let py0 = floor_i32(dy0) - 1;
        let px1 = ceil_i32(dx1) + 1;
        let py1 = ceil_i32(dy1) + 1;
        let w = (px1 - px0).max(1) as usize;
        let h = (py1 - py0).max(1) as usize;
        if w > 4096 || h > 4096 {
            return false;
        }
        self.r.reset(w, h);
        let mut sink = Sink::new(&mut self.r, scale, x - px0 as f32, y - py0 as f32);
        if face.outline_glyph(glyph, &mut sink).is_none() {
            return false;
        }
        let k = ink as f32;
        self.r.for_each_pixel_2d(|gx, gy, a| {
            if a > 0.002 {
                let cov = (a.min(1.0) * k + 0.5) as u32;
                canvas.blend(px0 + gx as i32, py0 + gy as i32, cov.min(255) as u8);
            }
        });
        true
    }
}

#[inline]
pub(crate) fn floor_i32(v: f32) -> i32 {
    let t = v as i32;
    if (t as f32) > v {
        t - 1
    } else {
        t
    }
}

#[inline]
pub(crate) fn ceil_i32(v: f32) -> i32 {
    let t = v as i32;
    if (t as f32) < v {
        t + 1
    } else {
        t
    }
}
