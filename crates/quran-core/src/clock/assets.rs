//! The clock face's type: glyph outlines and pre-shaped strings, built on
//! the PC by `quran-build clock-assets` (rustybuzz, Amiri and Aref Ruqaa,
//! SIL OFL) and embedded in the firmware, so the clock draws without the
//! card.
//!
//! `clock.bin`, little-endian:
//!
//! ```text
//! header   16 B   "MCLK", u16 version=1, u16 n_glyphs, u16 n_strings,
//!                 u16 units_per_em, u32 strings_off
//! glyphs   n_glyphs × 16 B   u32 data_off, u16 data_len, i16 x_min, y_min,
//!                            x_max, y_max, u16 zero
//! outline  per glyph: ops, each u8 op then i16 (x, y) pairs in font units:
//!          0 move (1 point), 1 line (1), 2 quad (2), 3 cubic (3); every
//!          contour is closed
//! strings  n_strings × u32 offset (from the file start), then per string:
//!          u8 key_len, key (ASCII), u8 rtl, i16 ascent, i16 descent,
//!          i32 advance, u16 n, n × (u16 glyph, i32 x, i16 y)
//! ```
//!
//! String glyph positions are font units from the run's left edge and
//! baseline (y up), already in visual order for right-to-left runs.

use ab_glyph_rasterizer::{point, Point, Rasterizer};

use crate::canvas::Canvas;
use crate::raster::{ceil_i32, floor_i32};

pub const MAGIC: [u8; 4] = *b"MCLK";
pub const VERSION: u16 = 1;
const HEADER: usize = 16;
const GLYPH_REC: usize = 16;
const STRING_GLYPH: usize = 8;

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(o)?, *b.get(o + 1)?]))
}
fn i16_at(b: &[u8], o: usize) -> Option<i16> {
    u16_at(b, o).map(|v| v as i16)
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*b.get(o)?, *b.get(o + 1)?, *b.get(o + 2)?, *b.get(o + 3)?]))
}

/// Zero-copy view of `clock.bin`.
#[derive(Clone, Copy)]
pub struct Assets<'a> {
    b: &'a [u8],
    n_glyphs: usize,
    n_strings: usize,
    upem: u16,
    strings_off: usize,
}

/// A shaped string.
#[derive(Clone, Copy)]
pub struct Run<'a> {
    pub advance: i32,
    pub ascent: i16,
    pub descent: i16,
    pub rtl: bool,
    glyphs: &'a [u8],
}

impl<'a> Run<'a> {
    pub fn len(&self) -> usize {
        self.glyphs.len() / STRING_GLYPH
    }
    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }
    /// (glyph index, x, y) in font units.
    pub fn glyphs(&self) -> impl Iterator<Item = (u16, i32, i16)> + 'a {
        self.glyphs.as_chunks::<STRING_GLYPH>().0.iter().map(|g| {
            (u16::from_le_bytes([g[0], g[1]]), i32::from_le_bytes([g[2], g[3], g[4], g[5]]), i16::from_le_bytes([g[6], g[7]]))
        })
    }
}

/// The copy built into this firmware, if it is a valid file (a fresh
/// checkout has it; `quran-build clock-assets` rewrites it).
pub fn embedded() -> Option<Assets<'static>> {
    static BYTES: &[u8] = include_bytes!("../../assets/clock.bin");
    Assets::parse(BYTES)
}

impl<'a> Assets<'a> {
    /// Check the header and every table bound; glyph outlines and strings
    /// are bounds-checked again as they are read.
    pub fn parse(b: &'a [u8]) -> Option<Self> {
        if b.len() < HEADER || b[..4] != MAGIC || u16_at(b, 4)? != VERSION {
            return None;
        }
        let n_glyphs = u16_at(b, 6)? as usize;
        let n_strings = u16_at(b, 8)? as usize;
        let upem = u16_at(b, 10)?;
        let strings_off = u32_at(b, 12)? as usize;
        if upem == 0 || HEADER + n_glyphs * GLYPH_REC > b.len() || strings_off.checked_add(n_strings * 4)? > b.len() {
            return None;
        }
        let a = Assets { b, n_glyphs, n_strings, upem, strings_off };
        for i in 0..n_glyphs {
            let (off, len) = a.glyph_span(i as u16)?;
            off.checked_add(len).filter(|&e| e <= b.len())?;
        }
        Some(a)
    }

    pub fn units_per_em(&self) -> f32 {
        self.upem as f32
    }

    fn glyph_span(&self, i: u16) -> Option<(usize, usize)> {
        if i as usize >= self.n_glyphs {
            return None;
        }
        let r = HEADER + i as usize * GLYPH_REC;
        Some((u32_at(self.b, r)? as usize, u16_at(self.b, r + 4)? as usize))
    }

    /// Ink bounds of glyph `i` in font units: (x_min, y_min, x_max, y_max).
    pub fn glyph_bounds(&self, i: u16) -> Option<(i16, i16, i16, i16)> {
        if i as usize >= self.n_glyphs {
            return None;
        }
        let r = HEADER + i as usize * GLYPH_REC + 6;
        Some((i16_at(self.b, r)?, i16_at(self.b, r + 2)?, i16_at(self.b, r + 4)?, i16_at(self.b, r + 6)?))
    }

    /// The string named `key`.
    pub fn string(&self, key: &str) -> Option<Run<'a>> {
        for i in 0..self.n_strings {
            let off = u32_at(self.b, self.strings_off + i * 4)? as usize;
            let klen = *self.b.get(off)? as usize;
            let k = self.b.get(off + 1..off + 1 + klen)?;
            if k != key.as_bytes() {
                continue;
            }
            let p = off + 1 + klen;
            let rtl = *self.b.get(p)? != 0;
            let ascent = i16_at(self.b, p + 1)?;
            let descent = i16_at(self.b, p + 3)?;
            let advance = u32_at(self.b, p + 5)? as i32;
            let n = u16_at(self.b, p + 9)? as usize;
            let glyphs = self.b.get(p + 11..p + 11 + n * STRING_GLYPH)?;
            return Some(Run { advance, ascent, descent, rtl, glyphs });
        }
        None
    }

    /// Draw glyph `i` with its origin at (`x`, `y`) (baseline, y down) at
    /// `scale` pixels per font unit, adding `ink` coverage.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_glyph(&self, r: &mut Rasterizer, canvas: &mut Canvas, i: u16, scale: f32, x: f32, y: f32, ink: u8) {
        let (Some((off, len)), Some((bx0, by0, bx1, by1))) = (self.glyph_span(i), self.glyph_bounds(i)) else { return };
        if bx1 <= bx0 || by1 <= by0 {
            return; // a space
        }
        let px0 = floor_i32(x + bx0 as f32 * scale) - 1;
        let px1 = ceil_i32(x + bx1 as f32 * scale) + 1;
        let py0 = floor_i32(y - by1 as f32 * scale) - 1;
        let py1 = ceil_i32(y - by0 as f32 * scale) + 1;
        if px1 <= 0 || py1 <= 0 || px0 >= canvas.width as i32 || py0 >= canvas.height as i32 {
            return;
        }
        let (w, h) = ((px1 - px0) as usize, (py1 - py0) as usize);
        if w > 4096 || h > 4096 {
            return;
        }
        r.reset(w, h);
        let ops = &self.b[off..off + len];
        let map = |p: &[u8], k: usize| -> Option<Point> {
            let gx = i16_at(p, k)? as f32;
            let gy = i16_at(p, k + 2)? as f32;
            // Glyph outlines stay inside their bounding box, so the points
            // land inside the raster box; clamp anyway against bad data.
            Some(point(((x - px0 as f32) + gx * scale).clamp(0.0, w as f32), ((y - py0 as f32) - gy * scale).clamp(0.0, h as f32)))
        };
        let (mut cur, mut start) = (point(0.0, 0.0), point(0.0, 0.0));
        let mut k = 0;
        while k < ops.len() {
            let op = ops[k];
            k += 1;
            let n = match op {
                0 | 1 => 1,
                2 => 2,
                3 => 3,
                _ => break,
            };
            if k + n * 4 > ops.len() {
                break;
            }
            let pts = &ops[k..k + n * 4];
            k += n * 4;
            let (Some(p0), p1, p2) = (map(pts, 0), map(pts, 4), map(pts, 8)) else { break };
            match op {
                0 => {
                    if cur != start {
                        r.draw_line(cur, start);
                    }
                    cur = p0;
                    start = p0;
                }
                1 => {
                    r.draw_line(cur, p0);
                    cur = p0;
                }
                2 => {
                    let Some(p1) = p1 else { break };
                    r.draw_quad(cur, p0, p1);
                    cur = p1;
                }
                _ => {
                    let (Some(p1), Some(p2)) = (p1, p2) else { break };
                    r.draw_cubic(cur, p0, p1, p2);
                    cur = p2;
                }
            }
        }
        if cur != start {
            r.draw_line(cur, start);
        }
        let k = ink as f32;
        r.for_each_pixel_2d(|gx, gy, a| {
            if a > 0.002 {
                let cov = (a.min(1.0) * k + 0.5) as u32;
                canvas.blend(px0 + gx as i32, py0 + gy as i32, cov.min(255) as u8);
            }
        });
    }

    /// Draw a run with its left edge at `x` and baseline at `y`, `em` px per em.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_run(&self, r: &mut Rasterizer, canvas: &mut Canvas, run: &Run<'_>, em: f32, x: f32, y: f32, ink: u8) {
        let scale = em / self.units_per_em();
        for (g, gx, gy) in run.glyphs() {
            self.draw_glyph(r, canvas, g, scale, x + gx as f32 * scale, y - gy as f32 * scale, ink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_assets_parse_and_draw() {
        let Some(a) = embedded() else {
            panic!("crates/quran-core/assets/clock.bin is missing or invalid: run `cargo run -p quran-build -- clock-assets`");
        };
        for key in ["big.0", "big.colon", "bigar.9", "num.5", "day.ar.5", "day.en.5", "hm.ar.9", "hm.en.5", "gm.en.10", "ah.ar", "dk.ar.5", "am", "pm"] {
            let run = a.string(key).unwrap_or_else(|| panic!("{key} missing"));
            assert!(run.advance > 0 && !run.is_empty(), "{key}");
        }
        assert!(a.string("no.such.key").is_none());
        assert!(a.string("day.ar.0").unwrap().rtl);
        let mut c = Canvas::new(200, 120);
        let mut r = Rasterizer::new(1, 1);
        let run = a.string("big.8").unwrap();
        a.draw_run(&mut r, &mut c, &run, 100.0, 20.0, 100.0, 255);
        assert!(c.data.iter().filter(|&&v| v == 255).count() > 500, "an 8 at 100 px has solid ink");
        // Drawn off the canvas: clipped, no panic.
        a.draw_run(&mut r, &mut c, &run, 100.0, -60.0, 20.0, 255);
        a.draw_run(&mut r, &mut c, &run, 100.0, 190.0, 300.0, 255);
    }

    #[test]
    fn bad_files_are_refused() {
        assert!(Assets::parse(b"").is_none());
        assert!(Assets::parse(b"MCLK\x01\x00\xff\xff\x00\x00\xe8\x03\x00\x00\x00\x00").is_none(), "glyph table past the end");
        if let Some(a) = embedded() {
            let mut b = a.b.to_vec();
            b.truncate(b.len() / 2);
            // A truncated file either fails to parse or fails the lookups; it never panics.
            if let Some(t) = Assets::parse(&b) {
                for key in ["dk.en.6", "gm.en.12", "big.0"] {
                    let _ = t.string(key);
                }
            }
        }
    }
}
