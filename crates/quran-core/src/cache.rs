//! Rasterized glyph cache (LRU by byte budget).
//!
//! Keyed by font id, glyph id, quantized scale and the subpixel x phase
//! (quarter pixels), so a page re-render is a sequence of bitmap blits.
//! On the device the cache lives in PSRAM; the budget is set by the caller.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use ab_glyph_rasterizer::Rasterizer;
use ttf_parser::{Face, GlyphId};

use crate::canvas::Canvas;
use crate::raster::{ceil_i32, floor_i32, Sink};

pub const PHASES: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GlyphKey {
    pub font_id: u16,
    pub glyph_id: u16,
    /// `scale * 4096`, rounded.
    pub scale_q: u32,
    /// Subpixel x phase, 0..PHASES.
    pub phase: u8,
}

impl GlyphKey {
    pub fn new(font_id: u16, glyph_id: u16, scale: f32, x: f32) -> (Self, i32) {
        let xi = floor_i32(x);
        let frac = x - xi as f32;
        let phase = ((frac * PHASES as f32) as u8).min(PHASES - 1);
        (GlyphKey { font_id, glyph_id, scale_q: (scale * 4096.0 + 0.5) as u32, phase }, xi)
    }
    pub fn scale(&self) -> f32 {
        self.scale_q as f32 / 4096.0
    }
    pub fn phase_offset(&self) -> f32 {
        self.phase as f32 / PHASES as f32
    }
}

/// A rasterized glyph: coverage bitmap plus its offset from the glyph origin
/// (origin at an integer pixel; `left`/`top` may be negative).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlyphBitmap {
    pub w: u16,
    pub h: u16,
    pub left: i16,
    pub top: i16,
    pub data: Vec<u8>,
}

impl GlyphBitmap {
    pub fn bytes(&self) -> usize {
        self.data.len() + core::mem::size_of::<Self>()
    }

    /// Rasterize `glyph` at `scale` with subpixel x offset `phase_offset`,
    /// y origin on an integer pixel. `None` for glyphs without an outline.
    pub fn rasterize(r: &mut Rasterizer, face: &Face<'_>, glyph: GlyphId, scale: f32, phase_offset: f32) -> Option<Self> {
        let bbox = face.glyph_bounding_box(glyph)?;
        let dx0 = phase_offset + bbox.x_min as f32 * scale;
        let dx1 = phase_offset + bbox.x_max as f32 * scale;
        let dy0 = -(bbox.y_max as f32) * scale;
        let dy1 = -(bbox.y_min as f32) * scale;
        let px0 = floor_i32(dx0) - 1;
        let py0 = floor_i32(dy0) - 1;
        let px1 = ceil_i32(dx1) + 1;
        let py1 = ceil_i32(dy1) + 1;
        let w = (px1 - px0).max(1) as usize;
        let h = (py1 - py0).max(1) as usize;
        if w > 2048 || h > 2048 {
            return None;
        }
        r.reset(w, h);
        let mut sink = Sink::new(r, scale, phase_offset - px0 as f32, -(py0 as f32));
        face.outline_glyph(glyph, &mut sink)?;
        let mut data = alloc::vec![0u8; w * h];
        r.for_each_pixel(|i, a| {
            data[i] = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        });
        Some(GlyphBitmap { w: w as u16, h: h as u16, left: px0 as i16, top: py0 as i16, data })
    }

    /// Composite onto `canvas` with the glyph origin at integer (`x`, `y`).
    pub fn blit(&self, canvas: &mut Canvas, x: i32, y: i32) {
        self.blit_ink(canvas, x, y, 255);
    }

    /// [`blit`](Self::blit) with the coverage scaled by `ink` / 255.
    pub fn blit_ink(&self, canvas: &mut Canvas, x: i32, y: i32, ink: u8) {
        let x0 = x + self.left as i32;
        let y0 = y + self.top as i32;
        let w = self.w as i32;
        let h = self.h as i32;
        let cx0 = x0.max(0);
        let cy0 = y0.max(0);
        let cx1 = (x0 + w).min(canvas.width as i32);
        let cy1 = (y0 + h).min(canvas.height as i32);
        if cx0 >= cx1 || cy0 >= cy1 {
            return;
        }
        for cy in cy0..cy1 {
            let src_row = ((cy - y0) * w) as usize;
            let dst_row = cy as usize * canvas.width;
            for cx in cx0..cx1 {
                let mut s = self.data[src_row + (cx - x0) as usize];
                if ink != 255 {
                    s = ((s as u16 * ink as u16 + 127) / 255) as u8;
                }
                if s != 0 {
                    let d = &mut canvas.data[dst_row + cx as usize];
                    *d = d.saturating_add(s);
                }
            }
        }
    }
}

struct Entry {
    bitmap: Option<GlyphBitmap>,
    last_used: u64,
}

/// LRU cache of rasterized glyphs bounded by a byte budget.
pub struct GlyphCache {
    map: BTreeMap<GlyphKey, Entry>,
    budget: usize,
    used: usize,
    clock: u64,
    rasterizer: Rasterizer,
    pub hits: u64,
    pub misses: u64,
}

impl GlyphCache {
    pub fn new(budget_bytes: usize) -> Self {
        GlyphCache { map: BTreeMap::new(), budget: budget_bytes, used: 0, clock: 0, rasterizer: Rasterizer::new(1, 1), hits: 0, misses: 0 }
    }

    pub fn used_bytes(&self) -> usize {
        self.used
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    pub fn clear(&mut self) {
        self.map.clear();
        self.used = 0;
    }

    /// Draw a glyph through the cache; origin at (`x`, `y`) in device pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, canvas: &mut Canvas, face: &Face<'_>, font_id: u16, glyph_id: u16, scale: f32, x: f32, y: f32) {
        self.draw_ink(canvas, face, font_id, glyph_id, scale, x, y, 255);
    }

    /// [`draw`](Self::draw) with the coverage scaled by `ink` / 255.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_ink(&mut self, canvas: &mut Canvas, face: &Face<'_>, font_id: u16, glyph_id: u16, scale: f32, x: f32, y: f32, ink: u8) {
        let (key, xi) = GlyphKey::new(font_id, glyph_id, scale, x);
        let yi = floor_i32(y + 0.5);
        self.clock += 1;
        let clock = self.clock;
        if let Some(e) = self.map.get_mut(&key) {
            e.last_used = clock;
            self.hits += 1;
            if let Some(b) = &e.bitmap {
                b.blit_ink(canvas, xi, yi, ink);
            }
            return;
        }
        self.misses += 1;
        let bitmap = GlyphBitmap::rasterize(&mut self.rasterizer, face, GlyphId(glyph_id), key.scale(), key.phase_offset());
        if let Some(b) = &bitmap {
            b.blit_ink(canvas, xi, yi, ink);
        }
        let bytes = bitmap.as_ref().map(|b| b.bytes()).unwrap_or(32);
        self.evict_for(bytes);
        self.used += bytes;
        self.map.insert(key, Entry { bitmap, last_used: clock });
    }

    /// Rasterize a glyph into the cache without drawing it (used to
    /// pre-render the next page while idle).
    pub fn warm(&mut self, face: &Face<'_>, font_id: u16, glyph_id: u16, scale: f32, x: f32) {
        let (key, _) = GlyphKey::new(font_id, glyph_id, scale, x);
        self.clock += 1;
        if let Some(e) = self.map.get_mut(&key) {
            e.last_used = self.clock;
            return;
        }
        let bitmap = GlyphBitmap::rasterize(&mut self.rasterizer, face, GlyphId(glyph_id), key.scale(), key.phase_offset());
        let bytes = bitmap.as_ref().map(|b| b.bytes()).unwrap_or(32);
        self.evict_for(bytes);
        self.used += bytes;
        self.map.insert(key, Entry { bitmap, last_used: self.clock });
    }

    /// Make room for `incoming` bytes. One scan sorts the entries by age
    /// and frees the oldest down to 7/8 of the budget, so a full cache
    /// scans once per many new glyphs instead of once per glyph (hits stay
    /// a plain map lookup).
    fn evict_for(&mut self, incoming: usize) {
        if self.used + incoming <= self.budget || self.map.is_empty() {
            return;
        }
        let target = (self.budget - self.budget / 8).saturating_sub(incoming);
        let mut by_age: Vec<(u64, GlyphKey)> = self.map.iter().map(|(k, e)| (e.last_used, *k)).collect();
        by_age.sort_unstable_by_key(|&(t, _)| t);
        for (_, key) in by_age {
            if self.used <= target {
                break;
            }
            if let Some(e) = self.map.remove(&key) {
                self.used -= e.bitmap.as_ref().map(|b| b.bytes()).unwrap_or(32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_clips_and_accumulates() {
        let mut c = Canvas::new(4, 4);
        let b = GlyphBitmap { w: 2, h: 2, left: -1, top: -1, data: alloc::vec![100, 200, 50, 255] };
        b.blit(&mut c, 0, 0); // only pixel (0,0) is inside: source (1,1) = 255
        assert_eq!(c.get(0, 0), 255);
        assert_eq!(c.get(1, 1), 0);
        b.blit(&mut c, 3, 3);
        assert_eq!(c.get(2, 2), 100);
        assert_eq!(c.get(3, 3), 255);
        assert_eq!(c.get(3, 2), 200);
    }

    #[test]
    fn eviction_frees_the_oldest_in_a_batch() {
        let mut c = GlyphCache::new(10 * 32);
        let key = |g: u16| GlyphKey { font_id: 1, glyph_id: g, scale_q: 4096, phase: 0 };
        // Ten outline-less entries (32 bytes each) fill the budget.
        for g in 0..10 {
            c.clock += 1;
            c.used += 32;
            c.map.insert(key(g), Entry { bitmap: None, last_used: c.clock });
        }
        // Glyph 0 used again: it is the newest now.
        c.map.get_mut(&key(0)).unwrap().last_used = 100;
        c.evict_for(32);
        // Down to 7/8 of the budget less the newcomer: the oldest go first.
        assert!(c.used + 32 <= 10 * 32 - 10 * 32 / 8);
        assert!(c.map.contains_key(&key(0)) && c.map.contains_key(&key(9)));
        assert!(!c.map.contains_key(&key(1)) && !c.map.contains_key(&key(2)));
        assert_eq!(c.used, c.map.len() * 32);
    }

    #[test]
    fn key_phase() {
        let (k, xi) = GlyphKey::new(1, 2, 0.5, 10.6);
        assert_eq!(xi, 10);
        assert_eq!(k.phase, 2);
        let (k, xi) = GlyphKey::new(1, 2, 0.5, -0.3);
        assert_eq!(xi, -1);
        assert_eq!(k.phase, 2);
    }
}
