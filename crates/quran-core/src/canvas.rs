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
