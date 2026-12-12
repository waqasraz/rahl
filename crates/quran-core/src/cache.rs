//! Rasterized glyph cache (LRU by byte budget).
//!
//! Keyed by font id, glyph id, quantized scale and the subpixel phase of
//! the glyph origin, so a page re-render is a sequence of bitmap blits.
//! Origins snap to the nearest phase: [`X_PHASES`] steps a pixel across,
//! [`Y_PHASES`] down. On the device the cache lives in PSRAM; the budget is
//! set by the caller.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use ab_glyph_rasterizer::Rasterizer;
use ttf_parser::GlyphId;

use crate::fonts::Glyphs;

use crate::canvas::Canvas;
use crate::raster::{ceil_i32, floor_i32, Sink};

/// How far Bold thickens each side of a stroke, in 1/255 px of coverage.
pub const BOLD_GROW: u8 = 153;

/// Subpixel steps across: an origin is off by at most 1/8 px.
pub const X_PHASES: u8 = 4;
/// Subpixel steps down. Marks sit at fractional heights over their base
/// letters; rounding them to whole pixels moved harakat up to half a pixel
/// against their letters. Measured on eight pages (examples/glyph_phases.rs):
/// quarter steps cut the placement error by a third for ~6% more entries.
pub const Y_PHASES: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GlyphKey {
    pub font_id: u16,
    pub glyph_id: u16,
    /// `scale * 4096`, rounded.
    pub scale_q: u32,
    /// Subpixel x phase, 0..x phases.
    pub phase: u8,
    /// Subpixel y phase, 0..y phases.
    pub yphase: u8,
    /// Bold growth, 0 = none (see [`GlyphCache::set_bold`]).
    pub bold: u8,
}

/// `v` to the nearest of `steps` phases per pixel: (whole pixel, phase).
fn snap(v: f32, steps: u8) -> (i32, u8) {
    let s = steps.max(1) as i32;
    let q = floor_i32(v * s as f32 + 0.5);
    (q.div_euclid(s), q.rem_euclid(s) as u8)
}

impl GlyphKey {
    /// The key for a glyph with its origin at (`x`, `y`), and the whole
    /// pixel its bitmap is drawn from.
    #[allow(clippy::too_many_arguments)]
    pub fn new(font_id: u16, glyph_id: u16, scale: f32, x: f32, y: f32, x_phases: u8, y_phases: u8) -> (Self, i32, i32) {
        let (xi, phase) = snap(x, x_phases);
        let (yi, yphase) = snap(y, y_phases);
        (GlyphKey { font_id, glyph_id, scale_q: (scale * 4096.0 + 0.5) as u32, phase, yphase, bold: 0 }, xi, yi)
    }
    pub fn scale(&self) -> f32 {
        self.scale_q as f32 / 4096.0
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

    /// Rasterize `glyph` at `scale` with its origin (`ox`, `oy`) pixels
    /// right of and below a whole pixel (the subpixel phase). `None` for
    /// glyphs without an outline.
    pub fn rasterize(r: &mut Rasterizer, face: &dyn Glyphs, glyph: GlyphId, scale: f32, ox: f32, oy: f32) -> Option<Self> {
        Self::rasterize_within(r, face, glyph, scale, ox, oy, usize::MAX)
    }

    /// [`rasterize`](Self::rasterize) with the rasterizer's buffer (4 bytes
    /// a pixel) kept to `max_buffer` bytes: a bigger glyph is rasterized a
    /// band of rows at a time. A 426×40 surah banner takes 68 KB at once,
    /// which the original X4 cannot spare. Bands may differ from the
    /// whole glyph in the last bit of a pixel's coverage.
    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_within(r: &mut Rasterizer, face: &dyn Glyphs, glyph: GlyphId, scale: f32, ox: f32, oy: f32, max_buffer: usize) -> Option<Self> {
        let bbox = face.glyph_bounding_box(glyph)?;
        let dx0 = ox + bbox.x_min as f32 * scale;
        let dx1 = ox + bbox.x_max as f32 * scale;
        let dy0 = oy - bbox.y_max as f32 * scale;
        let dy1 = oy - bbox.y_min as f32 * scale;
        let px0 = floor_i32(dx0) - 1;
        let py0 = floor_i32(dy0) - 1;
        let px1 = ceil_i32(dx1) + 1;
        let py1 = ceil_i32(dy1) + 1;
        let w = (px1 - px0).max(1) as usize;
        let h = (py1 - py0).max(1) as usize;
        if w > 2048 || h > 2048 {
            return None;
        }
        let band = (max_buffer / (4 * w)).clamp(1, h);
        let mut data = alloc::vec![0u8; w * h];
        let mut y = 0;
        while y < h {
            let rows = band.min(h - y);
            // Rows above the band fall off the rasterizer's top, rows below
            // off its bottom: each band sees its own rows of the outline.
            r.reset(w, rows);
            let mut sink = Sink::new(r, scale, ox - px0 as f32, oy - (py0 + y as i32) as f32);
            face.outline_glyph(glyph, &mut sink)?;
            let out = &mut data[y * w..(y + rows) * w];
            r.for_each_pixel(|i, a| {
                out[i] = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            });
            y += rows;
        }
        if band < h {
            // Give the band's buffer back rather than keep it for the next.
            *r = Rasterizer::new(1, 1);
        }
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
        let ((ry0, ry1), (rx0, rx1), stride) = (canvas.rows(), canvas.columns(), canvas.stride());
        let cx0 = x0.max(rx0);
        let cy0 = y0.max(ry0);
        let cx1 = (x0 + w).min(rx1);
        let cy1 = (y0 + h).min(ry1);
        if cx0 >= cx1 || cy0 >= cy1 {
            return;
        }
        for cy in cy0..cy1 {
            let src_row = ((cy - y0) * w) as usize;
            let dst_row = (cy - ry0) as usize * stride;
            for cx in cx0..cx1 {
                let mut s = self.data[src_row + (cx - x0) as usize];
                if ink != 255 {
                    s = ((s as u16 * ink as u16 + 127) / 255) as u8;
                }
                if s != 0 {
                    let d = &mut canvas.data[dst_row + (cx - rx0) as usize];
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

/// False when the glyph drawn at (`x`, `y`) cannot reach the window of a
/// canvas that holds only part of its screen (the original X4's strips):
/// it is then not rasterized at all, where each strip would otherwise
/// rasterize the whole page. A canvas holding its whole screen draws every
/// glyph as it always has.
fn touches_window(canvas: &Canvas, face: &dyn Glyphs, glyph_id: u16, scale: f32, x: f32, y: f32) -> bool {
    let ((y0, y1), (x0, x1)) = (canvas.rows(), canvas.columns());
    if y0 == 0 && x0 == 0 && y1 as usize == canvas.height && x1 as usize == canvas.width {
        return true;
    }
    let Some(b) = face.glyph_bounding_box(GlyphId(glyph_id)) else { return true };
    // Bold grows a pixel, the bitmap has a pixel of padding, the phase
    // snaps half a pixel: two pixels of margin cover them.
    let (gx0, gx1) = (floor_i32(x + b.x_min as f32 * scale) - 2, ceil_i32(x + b.x_max as f32 * scale) + 2);
    let (gy0, gy1) = (floor_i32(y - b.y_max as f32 * scale) - 2, ceil_i32(y - b.y_min as f32 * scale) + 2);
    gx1 >= x0 && gx0 < x1 && gy1 >= y0 && gy0 < y1
}

/// LRU cache of rasterized glyphs bounded by a byte budget.
pub struct GlyphCache {
    map: BTreeMap<GlyphKey, Entry>,
    budget: usize,
    used: usize,
    clock: u64,
    rasterizer: Rasterizer,
    /// Largest rasterizer buffer, bytes (see [`GlyphCache::set_raster_limit`]).
    raster_limit: usize,
    x_phases: u8,
    y_phases: u8,
    bold: u8,
    pub hits: u64,
    pub misses: u64,
}

impl GlyphCache {
    pub fn new(budget_bytes: usize) -> Self {
        Self::with_phases(budget_bytes, X_PHASES, Y_PHASES)
    }

    /// A cache with its own subpixel steps (for measuring the trade-off).
    pub fn with_phases(budget_bytes: usize, x_phases: u8, y_phases: u8) -> Self {
        GlyphCache {
            map: BTreeMap::new(),
            budget: budget_bytes,
            used: 0,
            clock: 0,
            rasterizer: Rasterizer::new(1, 1),
            raster_limit: usize::MAX,
            x_phases: x_phases.max(1),
            y_phases: y_phases.max(1),
            bold: 0,
            hits: 0,
            misses: 0,
        }
    }

    /// The Bold ink setting: text glyphs (drawn at full ink) are thickened
    /// one by one as they are rasterized, gaps between strokes kept open
    /// ([`crate::canvas::embolden`]). Lighter marks (the ayah rings, the
    /// header frame) and everything not drawn through the cache keep their
    /// weight. Both weights can sit in the cache at once.
    pub fn set_bold(&mut self, bold: bool) {
        self.set_bold_grow(if bold { BOLD_GROW } else { 0 });
    }

    /// Rasterize glyphs a band of rows at a time when the whole glyph would
    /// take more than `bytes` of rasterizer buffer (the original X4; the
    /// others leave it unbounded).
    pub fn set_raster_limit(&mut self, bytes: usize) {
        self.raster_limit = bytes.max(1);
    }

    /// [`set_bold`](Self::set_bold) with its own growth (0 = off).
    pub fn set_bold_grow(&mut self, grow: u8) {
        self.bold = grow;
    }

    /// The cache key for a glyph drawn at (`x`, `y`) with `ink`, and the
    /// whole pixel its bitmap goes to. Only full-ink glyphs are emboldened.
    fn key(&self, font_id: u16, glyph_id: u16, scale: f32, x: f32, y: f32, ink: u8) -> (GlyphKey, i32, i32) {
        let (mut k, xi, yi) = GlyphKey::new(font_id, glyph_id, scale, x, y, self.x_phases, self.y_phases);
        k.bold = if ink == 255 { self.bold } else { 0 };
        (k, xi, yi)
    }

    /// Rasterize the bitmap `key` names: at its subpixel phase, thickened
    /// when the key asks for Bold.
    fn rasterize(&mut self, face: &dyn Glyphs, key: &GlyphKey) -> Option<GlyphBitmap> {
        let (ox, oy) = (key.phase as f32 / self.x_phases as f32, key.yphase as f32 / self.y_phases as f32);
        let mut b = GlyphBitmap::rasterize_within(&mut self.rasterizer, face, GlyphId(key.glyph_id), key.scale(), ox, oy, self.raster_limit)?;
        // The bitmap has a pixel of padding all round to grow into.
        crate::canvas::embolden(&mut b.data, b.w as usize, b.h as usize, key.bold);
        Some(b)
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
    pub fn draw(&mut self, canvas: &mut Canvas, face: &dyn Glyphs, font_id: u16, glyph_id: u16, scale: f32, x: f32, y: f32) {
        self.draw_ink(canvas, face, font_id, glyph_id, scale, x, y, 255);
    }

    /// [`draw`](Self::draw) with the coverage scaled by `ink` / 255.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_ink(&mut self, canvas: &mut Canvas, face: &dyn Glyphs, font_id: u16, glyph_id: u16, scale: f32, x: f32, y: f32, ink: u8) {
        if !touches_window(canvas, face, glyph_id, scale, x, y) {
            return;
        }
        let (key, xi, yi) = self.key(font_id, glyph_id, scale, x, y, ink);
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
        let bitmap = self.rasterize(face, &key);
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
    #[allow(clippy::too_many_arguments)]
    pub fn warm(&mut self, face: &dyn Glyphs, font_id: u16, glyph_id: u16, scale: f32, x: f32, y: f32, ink: u8) {
        let (key, _, _) = self.key(font_id, glyph_id, scale, x, y, ink);
        self.clock += 1;
        if let Some(e) = self.map.get_mut(&key) {
            e.last_used = self.clock;
            return;
        }
        let bitmap = self.rasterize(face, &key);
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
        let key = |g: u16| GlyphKey { font_id: 1, glyph_id: g, scale_q: 4096, phase: 0, yphase: 0, bold: 0 };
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
    fn key_phase_is_the_nearest() {
        let key = |x: f32, y: f32| GlyphKey::new(1, 2, 0.5, x, y, 4, 2);
        // 10.6 is nearest 10.5 (phase 2), 10.9 nearest 11.0 (next pixel).
        let (k, xi, _) = key(10.6, 0.0);
        assert_eq!((xi, k.phase), (10, 2));
        let (k, xi, _) = key(10.9, 0.0);
        assert_eq!((xi, k.phase), (11, 0));
        let (k, xi, _) = key(-0.3, 0.0);
        assert_eq!((xi, k.phase), (-1, 3));
        // Half-pixel steps down.
        let (k, _, yi) = key(0.0, 7.3);
        assert_eq!((yi, k.yphase), (7, 1));
        let (k, _, yi) = key(0.0, 7.8);
        assert_eq!((yi, k.yphase), (8, 0));
    }
}
