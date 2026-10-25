//! 8-bit coverage framebuffer.

use alloc::vec;
use alloc::vec::Vec;

/// Coverage buffer: one byte per pixel, 0 = no ink, 255 = full ink.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Canvas { width, height, data: vec![0; width * height] }
    }

    pub fn clear(&mut self) {
        self.data.iter_mut().for_each(|p| *p = 0);
    }

    #[inline]
    pub fn get(&self, x: usize, y: usize) -> u8 {
        self.data[y * self.width + x]
    }

    /// Composite coverage with saturating add (overlapping marks stay solid).
    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, cov: u8) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return;
        }
        let p = &mut self.data[y as usize * self.width + x as usize];
        *p = p.saturating_add(cov);
    }

    /// Half-pixel dilation: every pixel takes at least 60% of its darkest
    /// 4-neighbour. Thickens strokes by about half a pixel on each side
    /// without filling counters.
    pub fn embolden(&mut self) {
        let (w, h) = (self.width, self.height);
        if w < 2 || h < 2 {
            return;
        }
        let src = self.data.clone();
        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                let i = row + x;
                let mut m = 0u8;
                if x > 0 {
                    m = m.max(src[i - 1]);
                }
                if x + 1 < w {
                    m = m.max(src[i + 1]);
                }
                if y > 0 {
                    m = m.max(src[i - w]);
                }
                if y + 1 < h {
                    m = m.max(src[i + w]);
                }
                let grown = (m as u16 * 153 / 255) as u8;
                if grown > self.data[i] {
                    self.data[i] = grown;
                }
            }
        }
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
        let xa = x0.max(0);
        let ya = y0.max(0);
        let xb = (x0 + w).min(self.width as i32);
        let yb = (y0 + h).min(self.height as i32);
        for y in ya..yb {
            let row = y as usize * self.width;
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
