//! Glyph files (`.glf`): a font laid out to be read a glyph at a time.
//!
//! The original Xteink X4 (ESP32-C3) has 400 KB of RAM and a page font
//! alone is up to 200 KB, so it cannot hold fonts whole the way
//! [`crate::fontstore`] does. `quran-build glyphs` writes a `.glf` beside
//! each `.ttf` of a pack: the metrics and character map up front, then a
//! fixed-size record per glyph, then the outlines, so a glyph costs two
//! small reads. [`GlfFont`] answers [`Glyphs`] from such a file through any
//! [`ReadAt`] (a file on the card, or bytes in memory).
//!
//! Layout (little-endian):
//!
//! ```text
//! header   32 B   "RGLF", u16 version=1, u16 units_per_em, i16 ascender,
//!                 i16 descender, i16 cap_height (i16::MIN = none),
//!                 u16 num_glyphs, u32 cmap_count, u32 cmap_off,
//!                 u32 index_off, u32 outlines_off
//! cmap     cmap_count × 8 B   u32 char, u16 glyph, u16 0 (by char)
//! index    num_glyphs × 16 B  u16 advance, i16 x_min, y_min, x_max, y_max
//!                             (x_min > x_max: no outline), u32 outline_off
//!                             (from outlines_off), u16 outline_len
//! outline  commands: u8 op (0 move, 1 line, 2 quad, 3 cubic, 4 close),
//!          then 1/2/3 points (none for close); each coordinate a zigzag
//!          LEB128 delta, in quarter font units, from the previous one.
//!          With op | 0x80 the points are f32 pairs instead (composite
//!          glyphs whose parts are scaled off the quarter grid), and the
//!          deltas go on from those points rounded to quarter units.
//! ```
//!
//! So every outline reads back exactly as `ttf_parser` gives it, and a
//! page drawn from `.glf` files is the page drawn from the fonts.

use alloc::vec::Vec;
use core::cell::RefCell;

use ttf_parser::{Face, GlyphId, OutlineBuilder, Rect};

use crate::fonts::Glyphs;

pub const MAGIC: &[u8; 4] = b"RGLF";
pub const VERSION: u16 = 1;
const HEADER: usize = 32;
const CMAP_REC: usize = 8;
const INDEX_REC: usize = 16;

const OP_MOVE: u8 = 0;
const OP_LINE: u8 = 1;
const OP_QUAD: u8 = 2;
const OP_CUBIC: u8 = 3;
const OP_CLOSE: u8 = 4;
/// Points that follow are f32 pairs.
const EXACT: u8 = 0x80;

/// Coordinates are stored in quarter font units.
const Q: f32 = 4.0;

// ------------------------------------------------------------------ writing

struct Encoder {
    out: Vec<u8>,
    x: i32,
    y: i32,
}

impl Encoder {
    fn varint(&mut self, v: i32) {
        let mut z = ((v << 1) ^ (v >> 31)) as u32;
        loop {
            let b = (z & 0x7f) as u8;
            z >>= 7;
            if z == 0 {
                self.out.push(b);
                break;
            }
            self.out.push(b | 0x80);
        }
    }
    /// One command: quarter-unit deltas when every point is on the quarter
    /// grid, else exact floats.
    fn command(&mut self, op: u8, pts: &[(f32, f32)]) {
        let on_grid = pts.iter().all(|&(x, y)| (round_i32(x * Q) as f32 / Q == x) && (round_i32(y * Q) as f32 / Q == y));
        self.out.push(if on_grid { op } else { op | EXACT });
        for &(x, y) in pts {
            let (qx, qy) = (round_i32(x * Q), round_i32(y * Q));
            if on_grid {
                self.varint(qx - self.x);
                self.varint(qy - self.y);
            } else {
                self.out.extend_from_slice(&x.to_le_bytes());
                self.out.extend_from_slice(&y.to_le_bytes());
            }
            self.x = qx;
            self.y = qy;
        }
    }
}

impl OutlineBuilder for Encoder {
    fn move_to(&mut self, x: f32, y: f32) {
        self.command(OP_MOVE, &[(x, y)]);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.command(OP_LINE, &[(x, y)]);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.command(OP_QUAD, &[(x1, y1), (x, y)]);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.command(OP_CUBIC, &[(x1, y1), (x2, y2), (x, y)]);
    }
    fn close(&mut self) {
        self.out.push(OP_CLOSE);
    }
}

fn round_i32(v: f32) -> i32 {
    let r = v as i32;
    let f = v - r as f32;
    if f >= 0.5 {
        r + 1
    } else if f < -0.5 {
        r - 1
    } else {
        r
    }
}

/// The `.glf` for a parsed font: every glyph, and the character map.
pub fn encode(face: &Face<'_>) -> Vec<u8> {
    let n = face.number_of_glyphs();
    let mut cmap: Vec<(u32, u16)> = Vec::new();
    if let Some(t) = face.tables().cmap {
        for sub in t.subtables {
            if !sub.is_unicode() {
                continue;
            }
            sub.codepoints(|c| {
                if let Some(g) = sub.glyph_index(c) {
                    cmap.push((c, g.0));
                }
            });
        }
    }
    cmap.sort();
    // Several subtables may map a character; the first in table order is
    // what `Face::glyph_index` answers.
    cmap.dedup_by_key(|e| e.0);
    for e in cmap.iter_mut() {
        if let Some(ch) = char::from_u32(e.0) {
            if let Some(g) = face.glyph_index(ch) {
                e.1 = g.0;
            }
        }
    }

    let cmap_off = HEADER;
    let index_off = cmap_off + cmap.len() * CMAP_REC;
    let outlines_off = index_off + n as usize * INDEX_REC;
    let mut out = Vec::with_capacity(outlines_off);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&face.units_per_em().to_le_bytes());
    out.extend_from_slice(&face.ascender().to_le_bytes());
    out.extend_from_slice(&face.descender().to_le_bytes());
    out.extend_from_slice(&face.capital_height().unwrap_or(i16::MIN).to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&(cmap.len() as u32).to_le_bytes());
    out.extend_from_slice(&(cmap_off as u32).to_le_bytes());
    out.extend_from_slice(&(index_off as u32).to_le_bytes());
    out.extend_from_slice(&(outlines_off as u32).to_le_bytes());
    debug_assert_eq!(out.len(), HEADER);
    for (c, g) in &cmap {
        out.extend_from_slice(&c.to_le_bytes());
        out.extend_from_slice(&g.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    let mut outlines: Vec<u8> = Vec::new();
    for g in 0..n {
        let id = GlyphId(g);
        let mut enc = Encoder { out: Vec::new(), x: 0, y: 0 };
        let bbox = face.outline_glyph(id, &mut enc);
        let rect = match (bbox, face.glyph_bounding_box(id)) {
            (Some(_), Some(r)) => r,
            _ => {
                enc.out.clear();
                Rect { x_min: 1, y_min: 0, x_max: 0, y_max: 0 }
            }
        };
        assert!(enc.out.len() <= u16::MAX as usize, "glyph {g}: outline too long for a .glf");
        out.extend_from_slice(&face.glyph_hor_advance(id).unwrap_or(0).to_le_bytes());
        for v in [rect.x_min, rect.y_min, rect.x_max, rect.y_max] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(outlines.len() as u32).to_le_bytes());
        out.extend_from_slice(&(enc.out.len() as u16).to_le_bytes());
        outlines.extend_from_slice(&enc.out);
    }
    out.extend_from_slice(&outlines);
    out
}

// ------------------------------------------------------------------ reading

/// Random access to a file's bytes: `false` if `buf` could not be filled.
pub trait ReadAt {
    fn read_at(&self, offset: u32, buf: &mut [u8]) -> bool;
}

impl ReadAt for [u8] {
    fn read_at(&self, offset: u32, buf: &mut [u8]) -> bool {
        let o = offset as usize;
        match self.get(o..o + buf.len()) {
            Some(s) => {
                buf.copy_from_slice(s);
                true
            }
            None => false,
        }
    }
}

impl ReadAt for Vec<u8> {
    fn read_at(&self, offset: u32, buf: &mut [u8]) -> bool {
        self.as_slice().read_at(offset, buf)
    }
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn i16_at(b: &[u8], o: usize) -> i16 {
    u16_at(b, o) as i16
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    advance: u16,
    rect: Rect,
    off: u32,
    len: u16,
}

impl Entry {
    fn parse(b: &[u8]) -> Self {
        Entry {
            advance: u16_at(b, 0),
            rect: Rect { x_min: i16_at(b, 2), y_min: i16_at(b, 4), x_max: i16_at(b, 6), y_max: i16_at(b, 8) },
            off: u32_at(b, 10),
            len: u16_at(b, 14),
        }
    }
    fn has_outline(&self) -> bool {
        self.rect.x_min <= self.rect.x_max
    }
}

/// Index records kept: a direct-mapped cache of this many, for fonts whose
/// whole index is too big to hold (`hafs` has some 2,800 glyphs).
const SLOTS: usize = 256;

/// Character maps up to this size are read whole (the ornaments, the surah
/// names); a bigger one (`hafs`) is searched on the card.
pub const WHOLE_CMAP_MAX: usize = 2 * 1024;

/// Characters remembered per font, by code point (direct-mapped).
const CHAR_SLOTS: usize = 32;

/// A character the font does not map, as remembered.
const NO_GLYPH: u16 = u16::MAX;

/// The outline buffer kept between glyphs, bytes.
const SCRATCH_KEEP: usize = 1024;

/// Indexes up to this size are read whole by [`GlfFont::open`] (a page
/// font: a few hundred glyphs).
pub const WHOLE_INDEX_MAX: usize = 8 * 1024;

/// A `.glf` read on demand. Holds the header, the index when it is small,
/// otherwise [`SLOTS`] index records, and the outline being drawn.
pub struct GlfFont<R: ReadAt> {
    src: R,
    units_per_em: u16,
    ascender: i16,
    descender: i16,
    cap_height: Option<i16>,
    num_glyphs: u16,
    cmap_count: u32,
    cmap_off: u32,
    index_off: u32,
    outlines_off: u32,
    /// The whole index, when it is at most [`WHOLE_INDEX_MAX`].
    index: Option<Vec<u8>>,
    /// The whole character map, when it is at most [`WHOLE_CMAP_MAX`].
    cmap: Option<Vec<u8>>,
    /// Characters looked up on the card: digits and ornaments, asked for
    /// again on every ayah marker of every strip.
    chars: RefCell<[(u32, u16); CHAR_SLOTS]>,
    slots: RefCell<Vec<Option<(u16, Entry)>>>,
    scratch: RefCell<Vec<u8>>,
}

impl<R: ReadAt> GlfFont<R> {
    /// `None` if `src` is not a `.glf` this code reads.
    pub fn open(src: R) -> Option<Self> {
        let mut h = [0u8; HEADER];
        if !src.read_at(0, &mut h) || &h[0..4] != MAGIC || u16_at(&h, 4) != VERSION {
            return None;
        }
        let cap = i16_at(&h, 12);
        let mut f = GlfFont {
            units_per_em: u16_at(&h, 6),
            ascender: i16_at(&h, 8),
            descender: i16_at(&h, 10),
            cap_height: (cap != i16::MIN).then_some(cap),
            num_glyphs: u16_at(&h, 14),
            cmap_count: u32_at(&h, 16),
            cmap_off: u32_at(&h, 20),
            index_off: u32_at(&h, 24),
            outlines_off: u32_at(&h, 28),
            index: None,
            cmap: None,
            chars: RefCell::new([(u32::MAX, 0); CHAR_SLOTS]),
            slots: RefCell::new(Vec::new()),
            scratch: RefCell::new(Vec::new()),
            src,
        };
        let cmap = f.cmap_count as usize * CMAP_REC;
        if cmap <= WHOLE_CMAP_MAX {
            let mut b = alloc::vec![0u8; cmap];
            if !f.src.read_at(f.cmap_off, &mut b) {
                return None;
            }
            f.cmap = Some(b);
        }
        let size = f.num_glyphs as usize * INDEX_REC;
        if size <= WHOLE_INDEX_MAX {
            let mut idx = alloc::vec![0u8; size];
            if !f.src.read_at(f.index_off, &mut idx) {
                return None;
            }
            f.index = Some(idx);
        } else {
            f.slots = RefCell::new(alloc::vec![None; SLOTS]);
        }
        Some(f)
    }

    /// Bytes held besides `src`.
    pub fn resident_bytes(&self) -> usize {
        self.index.as_ref().map_or(0, |i| i.capacity())
            + self.cmap.as_ref().map_or(0, |c| c.capacity())
            + self.slots.borrow().capacity() * core::mem::size_of::<Option<(u16, Entry)>>()
            + self.scratch.borrow().capacity()
    }

    fn entry(&self, g: GlyphId) -> Option<Entry> {
        if g.0 >= self.num_glyphs {
            return None;
        }
        let at = g.0 as usize * INDEX_REC;
        if let Some(idx) = &self.index {
            return Some(Entry::parse(&idx[at..at + INDEX_REC]));
        }
        let mut slots = self.slots.borrow_mut();
        let slot = g.0 as usize % SLOTS;
        if let Some((id, e)) = slots[slot] {
            if id == g.0 {
                return Some(e);
            }
        }
        let mut rec = [0u8; INDEX_REC];
        if !self.src.read_at(self.index_off + at as u32, &mut rec) {
            return None;
        }
        let e = Entry::parse(&rec);
        slots[slot] = Some((g.0, e));
        Some(e)
    }
}

impl<R: ReadAt> Glyphs for GlfFont<R> {
    fn units_per_em(&self) -> u16 {
        self.units_per_em
    }
    fn ascender(&self) -> i16 {
        self.ascender
    }
    fn descender(&self) -> i16 {
        self.descender
    }
    fn capital_height(&self) -> Option<i16> {
        self.cap_height
    }
    /// A binary search of the character map, held or on the card (a few
    /// reads, then kept: only the clock, digits and ornaments ask).
    fn glyph_index(&self, c: char) -> Option<GlyphId> {
        let c = c as u32;
        let slot = c as usize % CHAR_SLOTS;
        let (k, g) = self.chars.borrow()[slot];
        if k == c {
            return (g != NO_GLYPH).then_some(GlyphId(g));
        }
        let (mut lo, mut hi) = (0u32, self.cmap_count);
        let mut rec = [0u8; CMAP_REC];
        let mut found = None;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let at = mid as usize * CMAP_REC;
            match &self.cmap {
                Some(m) => rec.copy_from_slice(&m[at..at + CMAP_REC]),
                None => {
                    if !self.src.read_at(self.cmap_off + at as u32, &mut rec) {
                        return None;
                    }
                }
            }
            let k = u32_at(&rec, 0);
            if k == c {
                found = Some(u16_at(&rec, 4));
                break;
            }
            if k < c {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        self.chars.borrow_mut()[slot] = (c, found.unwrap_or(NO_GLYPH));
        found.map(GlyphId)
    }
    fn glyph_hor_advance(&self, glyph: GlyphId) -> Option<u16> {
        self.entry(glyph).map(|e| e.advance)
    }
    fn glyph_bounding_box(&self, glyph: GlyphId) -> Option<Rect> {
        self.entry(glyph).filter(Entry::has_outline).map(|e| e.rect)
    }
    fn outline_glyph(&self, glyph: GlyphId, builder: &mut dyn OutlineBuilder) -> Option<Rect> {
        let e = self.entry(glyph).filter(Entry::has_outline)?;
        let mut buf = self.scratch.borrow_mut();
        buf.clear();
        buf.resize(e.len as usize, 0);
        if !self.src.read_at(self.outlines_off + e.off, &mut buf) {
            return None;
        }
        let drawn = decode(&buf, builder);
        // A long outline's buffer is not kept for the next glyph.
        if buf.capacity() > SCRATCH_KEEP {
            *buf = Vec::new();
        }
        drawn?;
        Some(e.rect)
    }
}

/// Replay an outline's commands; `None` if they are cut short.
fn decode(b: &[u8], builder: &mut dyn OutlineBuilder) -> Option<()> {
    let mut i = 0;
    let (mut x, mut y) = (0i32, 0i32);
    let varint = |i: &mut usize| -> Option<i32> {
        let mut z = 0u32;
        let mut shift = 0;
        loop {
            let byte = *b.get(*i)?;
            *i += 1;
            z |= ((byte & 0x7f) as u32) << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 28 {
                return None;
            }
        }
        Some((z >> 1) as i32 ^ -((z & 1) as i32))
    };
    let f32_at = |i: &mut usize| -> Option<f32> {
        let s = b.get(*i..*i + 4)?;
        *i += 4;
        Some(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    let mut pts = [(0f32, 0f32); 3];
    while i < b.len() {
        let op = b[i];
        i += 1;
        let n = match op & !EXACT {
            OP_MOVE | OP_LINE => 1,
            OP_QUAD => 2,
            OP_CUBIC => 3,
            OP_CLOSE => 0,
            _ => return None,
        };
        for p in pts.iter_mut().take(n) {
            if op & EXACT != 0 {
                *p = (f32_at(&mut i)?, f32_at(&mut i)?);
                x = round_i32(p.0 * Q);
                y = round_i32(p.1 * Q);
            } else {
                x += varint(&mut i)?;
                y += varint(&mut i)?;
                *p = (x as f32 / Q, y as f32 / Q);
            }
        }
        let [(x1, y1), (x2, y2), (x3, y3)] = pts;
        match op & !EXACT {
            OP_MOVE => builder.move_to(x1, y1),
            OP_LINE => builder.line_to(x1, y1),
            OP_QUAD => builder.quad_to(x1, y1, x2, y2),
            OP_CUBIC => builder.curve_to(x1, y1, x2, y2, x3, y3),
            _ => builder.close(),
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use alloc::string::String;
    use core::fmt::Write;

    /// Records an outline as text, for comparing two sources of one glyph.
    struct Trace(String);
    impl OutlineBuilder for Trace {
        fn move_to(&mut self, x: f32, y: f32) {
            let _ = write!(self.0, "M{x},{y} ");
        }
        fn line_to(&mut self, x: f32, y: f32) {
            let _ = write!(self.0, "L{x},{y} ");
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            let _ = write!(self.0, "Q{x1},{y1} {x},{y} ");
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            let _ = write!(self.0, "C{x1},{y1} {x2},{y2} {x},{y} ");
        }
        fn close(&mut self) {
            self.0.push('Z');
        }
    }

    /// Every glyph and every mapped character of `ttf` reads back from its
    /// `.glf` as from the font itself.
    fn round_trip(ttf: &[u8]) {
        let face = Face::parse(ttf, 0).unwrap();
        let glf = encode(&face);
        let font = GlfFont::open(glf).unwrap();
        assert_eq!(Glyphs::units_per_em(&font), face.units_per_em());
        assert_eq!(Glyphs::ascender(&font), face.ascender());
        assert_eq!(Glyphs::descender(&font), face.descender());
        assert_eq!(Glyphs::capital_height(&font), face.capital_height());
        for g in 0..face.number_of_glyphs() {
            let id = GlyphId(g);
            assert_eq!(Glyphs::glyph_hor_advance(&font, id), face.glyph_hor_advance(id), "advance {g}");
            let (mut a, mut b) = (Trace(String::new()), Trace(String::new()));
            let ra = face.outline_glyph(id, &mut a);
            let rb = Glyphs::outline_glyph(&font, id, &mut b);
            assert_eq!(ra.is_some(), rb.is_some(), "outline {g}");
            if ra.is_some() {
                assert_eq!(a.0, b.0, "outline {g}");
                assert_eq!(rb, face.glyph_bounding_box(id), "bbox {g}");
            }
        }
        for c in ['0', '9', 'A', 'a', ':', '\u{06DD}', '\u{0661}'] {
            assert_eq!(Glyphs::glyph_index(&font, c), face.glyph_index(c), "cmap {c:?}");
        }
    }

    #[test]
    fn the_ui_font_reads_back_glyph_for_glyph() {
        round_trip(include_bytes!("../assets/ui-inter-medium.ttf"));
    }

    /// The Quran fonts of a full pack, when one is built (`out/pack_all`).
    #[test]
    fn the_quran_fonts_read_back_glyph_for_glyph() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../out/pack_all/fonts");
        let mut paths = alloc::vec![dir.join("hafs.ttf"), dir.join("surah_names_v4.ttf"), dir.join("basmalah_v4.ttf")];
        paths.extend([1, 2, 50, 187, 604].map(|p| dir.join(alloc::format!("qpc_v4/p{p:03}.ttf"))));
        for p in paths {
            match std::fs::read(&p) {
                Ok(b) => round_trip(&b),
                Err(_) => std::eprintln!("{} missing: skipped", p.display()),
            }
        }
    }

    #[test]
    fn the_ornaments_font_reads_back_glyph_for_glyph() {
        round_trip(include_bytes!("../../quran-build/assets/ornaments.ttf"));
    }

    #[test]
    fn a_cut_outline_is_refused_not_misdrawn() {
        let mut t = Trace(String::new());
        assert!(decode(&[OP_MOVE, 0x80], &mut t).is_none());
        assert!(decode(&[9], &mut t).is_none());
    }
}
