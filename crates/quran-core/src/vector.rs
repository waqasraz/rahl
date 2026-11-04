//! Anti-aliased vector shapes for ornaments (the clock face's stars,
//! arches and bands): a path of lines and curves, filled into the coverage
//! canvas by the same rasterizer the glyphs use.
//!
//! Coverage composes three ways: [`Mode::Add`] (ink on ink stays solid,
//! like glyphs), [`Mode::Over`] (the shape's ink replaces what is under it,
//! so a white shape can sit on a gray band) and [`Mode::Erase`] (cuts the
//! shape out of whatever is there).

use alloc::vec::Vec;

use ab_glyph_rasterizer::{point, Point, Rasterizer};

use crate::canvas::Canvas;
use crate::raster::{ceil_i32, floor_i32};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Seg {
    Move(Point),
    Line(Point),
    Quad(Point, Point),
    Cubic(Point, Point, Point),
    Close,
}

/// How a filled shape combines with the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Saturating add (overlaps stay solid).
    Add,
    /// The shape's ink replaces the canvas under it, blended at its edges.
    Over,
    /// Remove ink under the shape.
    Erase,
}

/// A shape in device pixels (y down). Contours are closed implicitly when
/// filled; holes are contours wound the other way.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path {
    segs: Vec<Seg>,
    start: Option<Point>,
    cur: Point,
}

/// Bézier circle constant: 4/3·(√2 − 1).
const KAPPA: f32 = 0.552_284_8;

impl Path {
    pub fn new() -> Self {
        Path { segs: Vec::new(), start: None, cur: point(0.0, 0.0) }
    }

    pub fn move_to(&mut self, x: f32, y: f32) -> &mut Self {
        if self.start.is_some() {
            self.segs.push(Seg::Close);
        }
        let p = point(x, y);
        self.segs.push(Seg::Move(p));
        self.start = Some(p);
        self.cur = p;
        self
    }

    pub fn line_to(&mut self, x: f32, y: f32) -> &mut Self {
        let p = point(x, y);
        self.segs.push(Seg::Line(p));
        self.cur = p;
        self
    }

    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) -> &mut Self {
        let p = point(x, y);
        self.segs.push(Seg::Quad(point(cx, cy), p));
        self.cur = p;
        self
    }

    pub fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) -> &mut Self {
        let p = point(x, y);
        self.segs.push(Seg::Cubic(point(c1x, c1y), point(c2x, c2y), p));
        self.cur = p;
        self
    }

    pub fn close(&mut self) -> &mut Self {
        if self.start.take().is_some() {
            self.segs.push(Seg::Close);
        }
        self
    }

    /// Circular arc around (`cx`, `cy`) from angle `a0` to `a1` (radians,
    /// 0 = +x, positive = clockwise on screen since y points down), as
    /// cubic pieces of at most 90°. Draws a line to the arc's start first
    /// if a contour is open, else starts one there.
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> &mut Self {
        let (s0, c0) = libm::sincosf(a0);
        let (x0, y0) = (cx + r * c0, cy + r * s0);
        if self.start.is_some() {
            self.line_to(x0, y0);
        } else {
            self.move_to(x0, y0);
        }
        let span = a1 - a0;
        let n = libm::ceilf(span.abs() / core::f32::consts::FRAC_PI_2).max(1.0) as usize;
        let step = span / n as f32;
        // Control point distance for a piece of `step` radians.
        let k = 4.0 / 3.0 * libm::tanf(step / 4.0) * r;
        let mut a = a0;
        for _ in 0..n {
            let b = a + step;
            let (sa, ca) = libm::sincosf(a);
            let (sb, cb) = libm::sincosf(b);
            let (ax, ay) = (cx + r * ca, cy + r * sa);
            let (bx, by) = (cx + r * cb, cy + r * sb);
            self.cubic_to(ax - k * sa, ay + k * ca, bx + k * sb, by - k * cb, bx, by);
            a = b;
        }
        self
    }

    pub fn circle(cx: f32, cy: f32, r: f32) -> Path {
        let mut p = Path::new();
        p.add_circle(cx, cy, r, false);
        p
    }

    /// Add a circle contour; `reverse` winds it the other way (a hole).
    pub fn add_circle(&mut self, cx: f32, cy: f32, r: f32, reverse: bool) -> &mut Self {
        let k = r * KAPPA;
        let s = if reverse { -1.0 } else { 1.0 };
        self.move_to(cx + r, cy);
        self.cubic_to(cx + r, cy + s * k, cx + k, cy + s * r, cx, cy + s * r);
        self.cubic_to(cx - k, cy + s * r, cx - r, cy + s * k, cx - r, cy);
        self.cubic_to(cx - r, cy - s * k, cx - k, cy - s * r, cx, cy - s * r);
        self.cubic_to(cx + k, cy - s * r, cx + r, cy - s * k, cx + r, cy);
        self.close()
    }

    /// Closed polygon through `pts`.
    pub fn add_polygon(&mut self, pts: &[(f32, f32)]) -> &mut Self {
        if let Some((&(x, y), rest)) = pts.split_first() {
            self.move_to(x, y);
            for &(x, y) in rest {
                self.line_to(x, y);
            }
            self.close();
        }
        self
    }

    pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Path {
        let mut p = Path::new();
        p.add_polygon(&[(x, y), (x + w, y), (x + w, y + h), (x, y + h)]);
        p
    }

    /// Bounding box of the control polygon (contains the shape).
    fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let mut b: Option<(f32, f32, f32, f32)> = None;
        let mut add = |p: Point| {
            b = Some(match b {
                None => (p.x, p.y, p.x, p.y),
                Some((x0, y0, x1, y1)) => (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y)),
            });
        };
        for s in &self.segs {
            match *s {
                Seg::Move(p) | Seg::Line(p) => add(p),
                Seg::Quad(c, p) => {
                    add(c);
                    add(p);
                }
                Seg::Cubic(c1, c2, p) => {
                    add(c1);
                    add(c2);
                    add(p);
                }
                Seg::Close => {}
            }
        }
        b
    }

    /// Fill the path with `ink` (0..=255) into `canvas`.
    pub fn fill(&self, canvas: &mut Canvas, ink: u8, mode: Mode) {
        let mut r = Rasterizer::new(1, 1);
        self.fill_with(&mut r, canvas, ink, mode);
    }

    /// [`fill`](Self::fill) reusing a rasterizer's buffer.
    pub fn fill_with(&self, r: &mut Rasterizer, canvas: &mut Canvas, ink: u8, mode: Mode) {
        let Some((bx0, by0, bx1, by1)) = self.bounds() else { return };
        // The rasterizer needs every point inside its box, so the box is the
        // whole shape; pixels off the canvas are dropped when written.
        let px0 = floor_i32(bx0) - 1;
        let py0 = floor_i32(by0) - 1;
        let px1 = ceil_i32(bx1) + 1;
        let py1 = ceil_i32(by1) + 1;
        if px1 <= 0 || py1 <= 0 || px0 >= canvas.width as i32 || py0 >= canvas.height as i32 {
            return;
        }
        let (w, h) = ((px1 - px0) as usize, (py1 - py0) as usize);
        if w > 4096 || h > 4096 {
            return;
        }
        r.reset(w, h);
        let off = |p: Point| point(p.x - px0 as f32, p.y - py0 as f32);
        let (mut cur, mut start) = (point(0.0, 0.0), point(0.0, 0.0));
        for s in &self.segs {
            match *s {
                Seg::Move(p) => {
                    if cur != start {
                        r.draw_line(off(cur), off(start));
                    }
                    cur = p;
                    start = p;
                }
                Seg::Line(p) => {
                    r.draw_line(off(cur), off(p));
                    cur = p;
                }
                Seg::Quad(c, p) => {
                    r.draw_quad(off(cur), off(c), off(p));
                    cur = p;
                }
                Seg::Cubic(c1, c2, p) => {
                    r.draw_cubic(off(cur), off(c1), off(c2), off(p));
                    cur = p;
                }
                Seg::Close => {
                    if cur != start {
                        r.draw_line(off(cur), off(start));
                    }
                    cur = start;
                }
            }
        }
        if cur != start {
            r.draw_line(off(cur), off(start));
        }
        let k = ink as f32;
        r.for_each_pixel_2d(|gx, gy, a| {
            let a = a.min(1.0);
            if a <= 0.002 {
                return;
            }
            let (x, y) = (px0 + gx as i32, py0 + gy as i32);
            if x < 0 || y < 0 || x >= canvas.width as i32 || y >= canvas.height as i32 {
                return;
            }
            let i = y as usize * canvas.width + x as usize;
            let old = canvas.data[i] as f32;
            let new = match mode {
                Mode::Add => old + a * k,
                Mode::Over => old * (1.0 - a) + a * k,
                Mode::Erase => old * (1.0 - a),
            };
            canvas.data[i] = (new + 0.5).clamp(0.0, 255.0) as u8;
        });
    }
}

/// Fill an axis-aligned rectangle like `Path::rect(..).fill(..)`, each pixel
/// covered by the area it shares with the rectangle, without the
/// rasterizer's buffer: that buffer is 4 bytes a pixel of the box, so a
/// screen-sized rectangle asked the X4 for 1.4 MB in one piece.
pub fn fill_rect(canvas: &mut Canvas, x: f32, y: f32, w: f32, h: f32, ink: u8, mode: Mode) {
    // Either corner may come first, as with `Path::rect`.
    let (x, x1) = (x.min(x + w), x.max(x + w));
    let (y, y1) = (y.min(y + h), y.max(y + h));
    if !(x1 > x && y1 > y) {
        return;
    }
    let cols = floor_i32(x).max(0)..ceil_i32(x1).min(canvas.width as i32);
    let rows = floor_i32(y).max(0)..ceil_i32(y1).min(canvas.height as i32);
    let span = |p: i32, a: f32, b: f32| (b.min(p as f32 + 1.0) - a.max(p as f32)).max(0.0);
    let k = ink as f32;
    for py in rows {
        let ay = span(py, y, y1);
        let row = py as usize * canvas.width;
        for px in cols.clone() {
            let a = (ay * span(px, x, x1)).min(1.0);
            if a <= 0.002 {
                continue;
            }
            let i = row + px as usize;
            let old = canvas.data[i] as f32;
            let new = match mode {
                Mode::Add => old + a * k,
                Mode::Over => old * (1.0 - a) + a * k,
                Mode::Erase => old * (1.0 - a),
            };
            canvas.data[i] = (new + 0.5).clamp(0.0, 255.0) as u8;
        }
    }
}

/// A straight stroke from (`x0`, `y0`) to (`x1`, `y1`), `width` px wide,
/// with flat ends.
pub fn line(canvas: &mut Canvas, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, ink: u8) {
    let (dx, dy) = (x1 - x0, y1 - y0);
    let len = libm::sqrtf(dx * dx + dy * dy);
    if len <= 0.0 {
        return;
    }
    let (nx, ny) = (-dy / len * width / 2.0, dx / len * width / 2.0);
    let mut p = Path::new();
    p.add_polygon(&[(x0 + nx, y0 + ny), (x1 + nx, y1 + ny), (x1 - nx, y1 - ny), (x0 - nx, y0 - ny)]);
    p.fill(canvas, ink, Mode::Add);
}

/// Points of an eight-pointed star made of two overlapping squares (the
/// khatam, as in ۞): eight tips at radius `r`, the notches between them at
/// `r·0.7654`, the first tip pointing `rot` radians from straight up.
pub fn star8_points(cx: f32, cy: f32, r: f32, rot: f32) -> [(f32, f32); 16] {
    // Where the edges of the two squares cross: r·cos 45° / cos 22.5°.
    let inner = r * 0.765_366_9;
    let mut pts = [(0.0, 0.0); 16];
    for (i, p) in pts.iter_mut().enumerate() {
        let a = rot - core::f32::consts::FRAC_PI_2 + i as f32 * core::f32::consts::PI / 8.0;
        let rr = if i % 2 == 0 { r } else { inner };
        let (s, c) = libm::sincosf(a);
        *p = (cx + rr * c, cy + rr * s);
    }
    pts
}

/// A filled eight-pointed star.
pub fn star8(cx: f32, cy: f32, r: f32, rot: f32) -> Path {
    let mut p = Path::new();
    p.add_polygon(&star8_points(cx, cy, r, rot));
    p
}

/// An eight-pointed star outline `width` px wide (outer star minus an
/// inner one whose edges run parallel at that distance).
pub fn star8_ring(canvas: &mut Canvas, cx: f32, cy: f32, r: f32, width: f32, rot: f32, ink: u8) {
    star8(cx, cy, r, rot).fill(canvas, ink, Mode::Over);
    // Every edge of the star is an edge of one of its squares, which sits
    // r/√2 from the centre; shrinking r by width·√2 moves each edge in by
    // `width`.
    star8(cx, cy, (r - width * core::f32::consts::SQRT_2).max(0.0), rot).fill(canvas, 255, Mode::Erase);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_rect_matches_the_rasterizer() {
        let rects = [(10.0, 10.0, 20.0, 30.0), (3.3, 7.6, 41.2, 0.7), (60.5, 2.25, 25.75, 90.1), (30.4, 40.8, -12.6, -9.3), (-5.5, 90.2, 20.0, 30.0)];
        for (x, y, w, h) in rects {
            for (ink, mode) in [(255, Mode::Over), (90, Mode::Add), (0, Mode::Erase)] {
                let mut a = Canvas::new(100, 100);
                let mut b = Canvas::new(100, 100);
                a.data.iter_mut().enumerate().for_each(|(i, v)| *v = (i * 7 % 256) as u8);
                b.data.copy_from_slice(&a.data);
                Path::rect(x, y, w, h).fill(&mut a, ink, mode);
                fill_rect(&mut b, x, y, w, h, ink, mode);
                let worst = a.data.iter().zip(&b.data).map(|(p, q)| p.abs_diff(*q)).max().unwrap();
                assert!(worst <= 1, "rect {x},{y},{w},{h}: off by {worst}");
            }
        }
        let mut c = Canvas::new(10, 10);
        fill_rect(&mut c, 2.0, 2.0, 0.0, 5.0, 255, Mode::Over);
        assert!(c.data.iter().all(|&v| v == 0), "zero width draws nothing");
    }

    #[test]
    fn filled_shapes_cover_their_area() {
        let mut c = Canvas::new(100, 100);
        Path::rect(10.0, 10.0, 20.0, 30.0).fill(&mut c, 255, Mode::Add);
        let ink: u32 = c.data.iter().map(|&v| v as u32).sum();
        assert_eq!(ink, 20 * 30 * 255, "pixel-aligned rect is exact");
        let mut c = Canvas::new(100, 100);
        Path::circle(50.0, 50.0, 30.0).fill(&mut c, 255, Mode::Add);
        let area = c.data.iter().map(|&v| v as f32 / 255.0).sum::<f32>();
        let want = core::f32::consts::PI * 900.0;
        assert!((area - want).abs() / want < 0.01, "{area} vs {want}");
    }

    #[test]
    fn modes_compose() {
        let mut c = Canvas::new(40, 40);
        Path::rect(0.0, 0.0, 40.0, 40.0).fill(&mut c, 100, Mode::Add);
        Path::rect(10.0, 10.0, 10.0, 10.0).fill(&mut c, 0, Mode::Over);
        assert_eq!((c.get(5, 5), c.get(15, 15)), (100, 0));
        Path::rect(10.0, 10.0, 10.0, 10.0).fill(&mut c, 255, Mode::Over);
        assert_eq!(c.get(15, 15), 255);
        Path::rect(0.0, 0.0, 12.0, 40.0).fill(&mut c, 255, Mode::Erase);
        assert_eq!((c.get(5, 5), c.get(11, 15), c.get(15, 15)), (0, 0, 255));
        // Off-canvas parts are clipped, not a panic.
        Path::circle(-10.0, 50.0, 30.0).fill(&mut c, 255, Mode::Add);
    }

    #[test]
    fn a_circle_with_a_reversed_hole_is_a_ring() {
        let mut c = Canvas::new(100, 100);
        let mut p = Path::new();
        p.add_circle(50.0, 50.0, 40.0, false).add_circle(50.0, 50.0, 30.0, true);
        p.fill(&mut c, 255, Mode::Add);
        assert_eq!(c.get(50, 50), 0);
        assert_eq!(c.get(50, 15), 255);
    }

    #[test]
    fn star_tips_and_notches() {
        let pts = star8_points(0.0, 0.0, 100.0, 0.0);
        assert!((pts[0].0).abs() < 1e-3 && (pts[0].1 + 100.0).abs() < 1e-3, "first tip points up");
        let r1 = libm::sqrtf(pts[1].0 * pts[1].0 + pts[1].1 * pts[1].1);
        assert!((r1 - 76.54).abs() < 0.01);
        let mut c = Canvas::new(60, 60);
        star8_ring(&mut c, 30.0, 30.0, 25.0, 3.0, 0.0, 255);
        assert_eq!(c.get(30, 30), 0, "the ring is hollow");
        assert!(c.get(30, 6) > 128, "the top tip is inked");
    }

    #[test]
    fn arcs_close_into_a_disc() {
        let mut c = Canvas::new(100, 100);
        let mut p = Path::new();
        p.arc(50.0, 50.0, 30.0, 0.0, 2.0 * core::f32::consts::PI);
        p.close();
        p.fill(&mut c, 255, Mode::Add);
        let area = c.data.iter().map(|&v| v as f32 / 255.0).sum::<f32>();
        let want = core::f32::consts::PI * 900.0;
        assert!((area - want).abs() / want < 0.01, "{area} vs {want}");
    }
}
