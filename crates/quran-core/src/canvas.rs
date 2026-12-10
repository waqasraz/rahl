//! 8-bit coverage framebuffer.

use alloc::vec;
use alloc::vec::Vec;

/// Coverage buffer: one byte per pixel, 0 = no ink, 255 = full ink.
///
/// `width` × `height` is the screen drawn on. `data` holds rows `top ..
/// top + data.len() / width` of it: all of them, except where there is no
/// room for a whole screen (the original X4 draws in strips, see
/// [`Canvas::set_window`]). Drawing outside the rows held is clipped, as
/// drawing off the screen is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
    /// The first row `data` holds.
    pub top: usize,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Canvas { width, height, data: vec![0; width * height], top: 0 }
    }

    /// A `width` × `height` screen of which only `rows` rows from `top` are
    /// held (cleared).
    pub fn strip(width: usize, height: usize, top: usize, rows: usize) -> Self {
        let mut c = Canvas { width, height, data: Vec::new(), top: 0 };
        c.set_window(top, rows);
        c
    }

    /// Hold rows `top .. top + rows` of the screen (clipped to it), cleared.
    pub fn set_window(&mut self, top: usize, rows: usize) {
        let top = top.min(self.height);
        let rows = rows.min(self.height - top);
        self.top = top;
        self.data.clear();
        self.data.resize(self.width * rows, 0);
    }

    /// The rows held, as screen rows: `y0 .. y1`.
    #[inline]
    pub fn rows(&self) -> (i32, i32) {
        let held = if self.width == 0 { 0 } else { self.data.len() / self.width };
        (self.top as i32, (self.top + held).min(self.height) as i32)
    }

    /// Where pixel (`x`, `y`) is in `data`; `None` off the screen or outside
    /// the rows held.
    #[inline]
    pub fn index(&self, x: i32, y: i32) -> Option<usize> {
        let (y0, y1) = self.rows();
        if x < 0 || x as usize >= self.width || y < y0 || y >= y1 {
            return None;
        }
        Some((y - y0) as usize * self.width + x as usize)
    }

    pub fn clear(&mut self) {
        self.data.iter_mut().for_each(|p| *p = 0);
    }

    /// Make the canvas `width`×`height` (what it holds is left as it was,
    /// so clear it before drawing). Portrait and sideways screens have the
    /// same number of pixels: turning between them costs no allocation.
    pub fn resize(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height;
        self.top = 0;
        self.data.resize(width * height, 0);
    }

    /// Coverage at (`x`, `y`); 0 outside the rows held.
    #[inline]
    pub fn get(&self, x: usize, y: usize) -> u8 {
        self.index(x as i32, y as i32).map_or(0, |i| self.data[i])
    }

    /// Composite coverage with saturating add (overlapping marks stay solid).
    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, cov: u8) {
        if let Some(i) = self.index(x, y) {
            let p = &mut self.data[i];
            *p = p.saturating_add(cov);
        }
    }

    /// Thicken strokes in place by about `grow` / 255 of a pixel on each
    /// side; see [`embolden`]. On a strip, the rows next to its edges see no
    /// neighbours beyond them: draw a strip with a margin of rows.
    pub fn embolden(&mut self, grow: u8) {
        let (y0, y1) = self.rows();
        embolden(&mut self.data, self.width, (y1 - y0) as usize, grow);
    }

    /// Outline of a rectangle with rounded corners (radius `r`), `thickness`
    /// pixels wide; used for the cartouches of the decorative frame.
    pub fn stroke_rounded_rect(&mut self, x0: i32, y0: i32, w: i32, h: i32, r: i32, thickness: i32, cov: u8) {
        fn inside(px: f32, py: f32, x0: i32, y0: i32, w: i32, h: i32, r: f32) -> bool {
            if w <= 0 || h <= 0 {
                return false;
            }
            let (l, t, rt, bt) = (x0 as f32, y0 as f32, (x0 + w) as f32, (y0 + h) as f32);
            if px < l || py < t || px >= rt || py >= bt {
                return false;
            }
            let dx = (l + r - px).max(px - (rt - r)).max(0.0);
            let dy = (t + r - py).max(py - (bt - r)).max(0.0);
            dx * dx + dy * dy <= r * r
        }
        let r = r.max(0) as f32;
        let ri = (r - thickness as f32).max(0.0);
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                if inside(px, py, x0, y0, w, h, r) && !inside(px, py, x0 + thickness, y0 + thickness, w - 2 * thickness, h - 2 * thickness, ri) {
                    self.blend(x, y, cov);
                }
            }
        }
    }

    /// Fill an axis-aligned rectangle (clipped) with full coverage.
    pub fn fill_rect(&mut self, x0: i32, y0: i32, w: i32, h: i32, cov: u8) {
        let (ry0, ry1) = self.rows();
        let xa = x0.max(0);
        let ya = y0.max(ry0);
        let xb = (x0 + w).min(self.width as i32);
        let yb = (y0 + h).min(ry1);
        for y in ya..yb {
            let row = (y - ry0) as usize * self.width;
            for x in xa..xb {
                self.data[row + x as usize] = cov;
            }
        }
    }

    /// Hollow rectangle outline of `thickness` pixels.
    pub fn stroke_rect(&mut self, x0: i32, y0: i32, w: i32, h: i32, thickness: i32, cov: u8) {
        self.fill_rect(x0, y0, w, thickness, cov);
        self.fill_rect(x0, y0 + h - thickness, w, thickness, cov);
        self.fill_rect(x0, y0, thickness, h, cov);
        self.fill_rect(x0 + w - thickness, y0, thickness, h, cov);
    }
}

/// Coverage at or above which a pixel counts as stroke for the gap guard.
const STROKE: u8 = 128;
/// Gaps this many pixels wide or less are kept open by [`embolden`].
const GAP_REACH: i32 = 2;

/// Thicken the strokes of a coverage bitmap (`w` × `h`): every pixel takes
/// at least `grow` / 255 of its darkest 4-neighbour, so a stroke gains about
/// that much of a pixel on each side.
///
/// A paper pixel with stroke within two pixels on both opposite sides (left
/// and right, or above and below) is in a narrow gap, such as the space
/// between a haraka and its letter or inside a small loop, and is left
/// alone, so gaps up to two pixels wide stay open instead of filling in.
/// Measured on eight pages (examples/bold_weight.rs), Bold this way adds
/// ~2/3 more ink than Dark and fills ~10% of such gaps; the old whole-page
/// dilation with its steeper curve filled ~80%.
pub fn embolden(data: &mut [u8], w: usize, h: usize, grow: u8) {
    if w < 2 || h < 2 || grow == 0 {
        return;
    }
    let src = data.to_vec();
    let at = |x: i32, y: i32| if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h { src[y as usize * w + x as usize] } else { 0 };
    // Stroke within GAP_REACH pixels in direction (dx, dy).
    let near = |x: i32, y: i32, dx: i32, dy: i32| (1..=GAP_REACH).any(|k| at(x + dx * k, y + dy * k) >= STROKE);
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let i = y as usize * w + x as usize;
            let (l, r, u, d) = (at(x - 1, y), at(x + 1, y), at(x, y - 1), at(x, y + 1));
            if src[i] < STROKE && ((near(x, y, -1, 0) && near(x, y, 1, 0)) || (near(x, y, 0, -1) && near(x, y, 0, 1))) {
                continue;
            }
            let m = l.max(r).max(u).max(d);
            let grown = (m as u16 * grow as u16 / 255) as u8;
            if grown > data[i] {
                data[i] = grown;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embolden_grows_strokes_but_keeps_one_pixel_gaps() {
        // Strokes with a one-, a two- and a three-pixel gap between them.
        let (w, h) = (14, 3);
        let mut c = Canvas::new(w, h);
        for y in 0..h {
            for x in [1, 3, 6, 10] {
                c.data[y * w + x] = 255;
            }
        }
        c.embolden(100);
        let row = &c.data[w..2 * w];
        assert_eq!((row[2], row[4], row[5]), (0, 0, 0), "a narrow gap filled: {row:?}");
        assert_eq!((row[7], row[9]), (100, 100), "the wide gap kept its paper: {row:?}");
        assert_eq!(row[8], 0);
        assert_eq!((row[0], row[11]), (100, 100), "outer edges grow: {row:?}");
    }
}
