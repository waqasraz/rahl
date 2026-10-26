//! Pre-laid-out text cards: a hadith shown on the sleep screen.
//!
//! The PC build tool shapes and line-breaks the text (Arabic + translation);
//! the device only blits glyphs at the stored positions through the same
//! glyph cache as the Quran pages. Nothing here depends on the text being a
//! hadith: a card is a list of lines, a line is a list of positioned glyphs
//! from one font at one size, or a horizontal rule.
//!
//! File layout (`hadith.bin`, little-endian):
//!
//! ```text
//! header   32 B  "HDTH", u16 version=1, u16 n_fonts, u32 count, u16 width,
//!                u16 height, u32 fonts_off, u32 index_off, 8 B zero
//! fonts    n_fonts × 40 B   u16 id, u16 units_per_em, u8[36] path (NUL padded)
//! index    count × 8 B      u32 offset, u32 len (of a card, from file start)
//! card     8 B + lines      u32 number, u16 n_lines, u16 zero
//! line     12 B + glyphs    u16 font_id (0xFFFF = rule), u16 em_q (em px × 16;
//!                           rule: thickness px), i16 y, i16 x0, i16 x1, u16 n_glyphs
//! glyph    6 B              u16 glyph_id, i16 x_q (px × 4), i16 dy (px)
//! ```
//!
//! Coordinates are absolute device pixels; `y` is the baseline (or the top of
//! a rule). Font ids live in their own range so they never collide with the
//! Quran pack's page fonts.

use alloc::string::String;
use alloc::vec::Vec;

use crate::canvas::Canvas;
use crate::cache::GlyphCache;
use crate::fonts::FontSource;

pub const MAGIC: [u8; 4] = *b"HDTH";
pub const VERSION: u16 = 1;
/// First font id used by cards (the Quran pack uses 0..=605).
pub const FONT_ID_BASE: u16 = 700;
pub const RULE: u16 = 0xFFFF;

const HEADER_SIZE: usize = 32;
const FONT_SIZE: usize = 40;
const FONT_PATH_LEN: usize = 36;
const INDEX_SIZE: usize = 8;
const CARD_HEADER: usize = 8;
const LINE_SIZE: usize = 12;
const GLYPH_SIZE: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardError {
    TooShort,
    BadMagic,
    BadVersion,
    Corrupt(&'static str),
    OutOfRange,
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn i16_at(b: &[u8], o: usize) -> i16 {
    i16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardFont {
    pub id: u16,
    pub units_per_em: u16,
    /// Relative to the pack directory.
    pub path: String,
}

/// Zero-copy view of a card file.
pub struct Cards<'a> {
    bytes: &'a [u8],
    n_fonts: usize,
    count: u32,
    width: u16,
    height: u16,
    fonts_off: usize,
    index_off: usize,
}

impl<'a> Cards<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, CardError> {
        if bytes.len() < HEADER_SIZE {
            return Err(CardError::TooShort);
        }
        if bytes[..4] != MAGIC {
            return Err(CardError::BadMagic);
        }
        if u16_at(bytes, 4) != VERSION {
            return Err(CardError::BadVersion);
        }
        let n_fonts = u16_at(bytes, 6) as usize;
        let count = u32_at(bytes, 8);
        let width = u16_at(bytes, 12);
        let height = u16_at(bytes, 14);
        let fonts_off = u32_at(bytes, 16) as usize;
        let index_off = u32_at(bytes, 20) as usize;
        if fonts_off.checked_add(n_fonts * FONT_SIZE).map(|e| e > bytes.len()).unwrap_or(true) {
            return Err(CardError::Corrupt("font table"));
        }
        let index_end = (count as usize).checked_mul(INDEX_SIZE).and_then(|n| index_off.checked_add(n));
        if index_end.map(|e| e > bytes.len()).unwrap_or(true) {
            return Err(CardError::Corrupt("index"));
        }
        Ok(Cards { bytes, n_fonts, count, width, height, fonts_off, index_off })
    }

    pub fn count(&self) -> u32 {
        self.count
    }
    pub fn width(&self) -> u16 {
        self.width
    }
    pub fn height(&self) -> u16 {
        self.height
    }

    pub fn fonts(&self) -> impl Iterator<Item = CardFont> + '_ {
        (0..self.n_fonts).map(move |i| {
            let b = &self.bytes[self.fonts_off + i * FONT_SIZE..];
            let path = &b[4..4 + FONT_PATH_LEN];
            let end = path.iter().position(|&c| c == 0).unwrap_or(FONT_PATH_LEN);
            CardFont {
                id: u16_at(b, 0),
                units_per_em: u16_at(b, 2),
                path: String::from(core::str::from_utf8(&path[..end]).unwrap_or("")),
            }
        })
    }

    /// How many bytes from the start of the file `parse` needs to locate
    /// cards (header + font table + index), given at least the 32-byte
    /// header. A device can read just this prefix and then fetch one card at
    /// a time with `card_span` + `Card::parse`.
    pub fn prefix_len(header: &[u8]) -> Result<usize, CardError> {
        if header.len() < HEADER_SIZE {
            return Err(CardError::TooShort);
        }
        if header[..4] != MAGIC {
            return Err(CardError::BadMagic);
        }
        let count = u32_at(header, 8) as usize;
        let index_off = u32_at(header, 20) as usize;
        count.checked_mul(INDEX_SIZE).and_then(|n| index_off.checked_add(n)).ok_or(CardError::Corrupt("index"))
    }

    /// (offset, length) of card `i` in the file.
    pub fn card_span(&self, i: u32) -> Result<(usize, usize), CardError> {
        if i >= self.count {
            return Err(CardError::OutOfRange);
        }
        let e = self.index_off + i as usize * INDEX_SIZE;
        let off = u32_at(self.bytes, e) as usize;
        let len = u32_at(self.bytes, e + 4) as usize;
        off.checked_add(len).ok_or(CardError::Corrupt("card offset"))?;
        Ok((off, len))
    }

    pub fn card(&self, i: u32) -> Result<Card<'a>, CardError> {
        let (off, len) = self.card_span(i)?;
        if off + len > self.bytes.len() {
            return Err(CardError::Corrupt("card bounds"));
        }
        Card::parse(&self.bytes[off..off + len])
    }
}

impl<'a> Card<'a> {
    /// Parse one card from its own bytes (see `Cards::card_span`).
    pub fn parse(b: &'a [u8]) -> Result<Self, CardError> {
        if b.len() < CARD_HEADER {
            return Err(CardError::Corrupt("card bounds"));
        }
        let card = Card { number: u32_at(b, 0), n_lines: u16_at(b, 4), body: &b[CARD_HEADER..] };
        // Validate the line structure once so drawing can't run off the end.
        let mut p = 0;
        for _ in 0..card.n_lines {
            if p + LINE_SIZE > card.body.len() {
                return Err(CardError::Corrupt("line header"));
            }
            let n = u16_at(card.body, p + 10) as usize;
            p += LINE_SIZE + n * GLYPH_SIZE;
            if p > card.body.len() {
                return Err(CardError::Corrupt("glyphs"));
            }
        }
        Ok(card)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Card<'a> {
    pub number: u32,
    n_lines: u16,
    body: &'a [u8],
}

#[derive(Debug, Clone, Copy)]
pub struct Line<'a> {
    pub font_id: u16,
    /// Em size in pixels (rule: thickness).
    pub em_px: f32,
    pub y: i16,
    pub x0: i16,
    pub x1: i16,
    glyphs: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyph {
    pub glyph_id: u16,
    /// Absolute x in quarter pixels.
    pub x_q: i16,
    pub dy: i16,
}

impl<'a> Line<'a> {
    pub fn is_rule(&self) -> bool {
        self.font_id == RULE
    }
    pub fn glyphs(&self) -> impl Iterator<Item = Glyph> + 'a {
        self.glyphs.chunks_exact(GLYPH_SIZE).map(|g| Glyph { glyph_id: u16_at(g, 0), x_q: i16_at(g, 2), dy: i16_at(g, 4) })
    }
}

impl<'a> Card<'a> {
    pub fn lines(&self) -> impl Iterator<Item = Line<'a>> + 'a {
        let body = self.body;
        let n = self.n_lines;
        let mut p = 0usize;
        (0..n).map(move |_| {
            let b = &body[p..];
            let n_glyphs = u16_at(b, 10) as usize;
            let font_id = u16_at(b, 0);
            let em_q = u16_at(b, 2);
            let line = Line {
                font_id,
                // Rules store their thickness in whole pixels.
                em_px: if font_id == RULE { em_q as f32 } else { em_q as f32 / 16.0 },
                y: i16_at(b, 4),
                x0: i16_at(b, 6),
                x1: i16_at(b, 8),
                glyphs: &b[LINE_SIZE..LINE_SIZE + n_glyphs * GLYPH_SIZE],
            };
            p += LINE_SIZE + n_glyphs * GLYPH_SIZE;
            line
        })
    }

    /// Every font the card draws with.
    pub fn font_ids(&self) -> Vec<u16> {
        let mut ids: Vec<u16> = self.lines().filter(|l| !l.is_rule()).map(|l| l.font_id).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Draw onto a cleared canvas. Lines whose font is missing are skipped.
    pub fn draw(&self, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        for line in self.lines() {
            if line.is_rule() {
                let w = line.x1 as i32 - line.x0 as i32;
                canvas.fill_rect(line.x0 as i32, line.y as i32, w, line.em_px.max(1.0) as i32, 255);
                continue;
            }
            let Some(face) = fonts.face(line.font_id) else { continue };
            let scale = line.em_px / face.units_per_em() as f32;
            for g in line.glyphs() {
                cache.draw(canvas, face, line.font_id, g.glyph_id, scale, g.x_q as f32 / 4.0, (line.y as i32 + g.dy as i32) as f32);
            }
        }
    }
}

/// Builds a card file in memory (used by the PC build tool and tests).
pub struct Writer {
    width: u16,
    height: u16,
    fonts: Vec<CardFont>,
    cards: Vec<Vec<u8>>,
    current: Option<(u32, Vec<u8>, u16)>,
}

impl Writer {
    pub fn new(width: u16, height: u16) -> Self {
        Writer { width, height, fonts: Vec::new(), cards: Vec::new(), current: None }
    }

    pub fn add_font(&mut self, id: u16, units_per_em: u16, path: &str) {
        assert!(path.len() < FONT_PATH_LEN, "card font path too long: {path}");
        self.fonts.push(CardFont { id, units_per_em, path: String::from(path) });
    }

    pub fn begin_card(&mut self, number: u32) {
        assert!(self.current.is_none(), "card already open");
        self.current = Some((number, Vec::new(), 0));
    }

    fn line_header(buf: &mut Vec<u8>, font_id: u16, em_q: u16, y: i16, x0: i16, x1: i16, n: u16) {
        buf.extend_from_slice(&font_id.to_le_bytes());
        buf.extend_from_slice(&em_q.to_le_bytes());
        buf.extend_from_slice(&y.to_le_bytes());
        buf.extend_from_slice(&x0.to_le_bytes());
        buf.extend_from_slice(&x1.to_le_bytes());
        buf.extend_from_slice(&n.to_le_bytes());
    }

    /// A horizontal rule `thickness` px tall with its top edge at `y`.
    pub fn rule(&mut self, y: i16, x0: i16, x1: i16, thickness: u16) {
        let (_, buf, n) = self.current.as_mut().expect("no open card");
        Self::line_header(buf, RULE, thickness, y, x0, x1, 0);
        *n += 1;
    }

    /// A text line: glyphs as (glyph id, absolute x in px, dy in px).
    pub fn line(&mut self, font_id: u16, em_px: f32, y: i16, x0: i16, x1: i16, glyphs: &[(u16, f32, i16)]) {
        let (_, buf, n) = self.current.as_mut().expect("no open card");
        assert!(glyphs.len() < u16::MAX as usize);
        Self::line_header(buf, font_id, (em_px * 16.0 + 0.5) as u16, y, x0, x1, glyphs.len() as u16);
        for &(gid, x, dy) in glyphs {
            buf.extend_from_slice(&gid.to_le_bytes());
            let xq = libm::roundf(x * 4.0).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            buf.extend_from_slice(&xq.to_le_bytes());
            buf.extend_from_slice(&dy.to_le_bytes());
        }
        *n += 1;
    }

    pub fn end_card(&mut self) {
        let (number, body, n_lines) = self.current.take().expect("no open card");
        let mut card = Vec::with_capacity(CARD_HEADER + body.len());
        card.extend_from_slice(&number.to_le_bytes());
        card.extend_from_slice(&n_lines.to_le_bytes());
        card.extend_from_slice(&[0, 0]);
        card.extend_from_slice(&body);
        self.cards.push(card);
    }

    pub fn count(&self) -> usize {
        self.cards.len()
    }

    pub fn finish(self) -> Vec<u8> {
        assert!(self.current.is_none(), "card still open");
        let fonts_off = HEADER_SIZE;
        let index_off = fonts_off + self.fonts.len() * FONT_SIZE;
        let data_off = index_off + self.cards.len() * INDEX_SIZE;
        let total: usize = data_off + self.cards.iter().map(|c| c.len()).sum::<usize>();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(self.fonts.len() as u16).to_le_bytes());
        out.extend_from_slice(&(self.cards.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&(fonts_off as u32).to_le_bytes());
        out.extend_from_slice(&(index_off as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 8]);
        debug_assert_eq!(out.len(), HEADER_SIZE);
        for f in &self.fonts {
            out.extend_from_slice(&f.id.to_le_bytes());
            out.extend_from_slice(&f.units_per_em.to_le_bytes());
            let b = f.path.as_bytes();
            out.extend_from_slice(b);
            out.extend(core::iter::repeat(0u8).take(FONT_PATH_LEN - b.len()));
        }
        let mut off = data_off;
        for c in &self.cards {
            out.extend_from_slice(&(off as u32).to_le_bytes());
            out.extend_from_slice(&(c.len() as u32).to_le_bytes());
            off += c.len();
        }
        for c in &self.cards {
            out.extend_from_slice(c);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn roundtrip() {
        let mut w = Writer::new(600, 800);
        w.add_font(FONT_ID_BASE, 1000, "hadith/a.ttf");
        w.begin_card(7);
        w.rule(100, 30, 570, 2);
        w.line(FONT_ID_BASE, 30.0, 160, 30, 570, &[(5, 100.25, 0), (9, 140.5, -3)]);
        w.end_card();
        w.begin_card(8);
        w.end_card();
        let bytes = w.finish();
        let cards = Cards::parse(&bytes).unwrap();
        assert_eq!(cards.count(), 2);
        assert_eq!((cards.width(), cards.height()), (600, 800));
        let fonts: Vec<CardFont> = cards.fonts().collect();
        assert_eq!(fonts, vec![CardFont { id: FONT_ID_BASE, units_per_em: 1000, path: "hadith/a.ttf".into() }]);
        let c = cards.card(0).unwrap();
        assert_eq!(c.number, 7);
        let lines: Vec<Line> = c.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].is_rule());
        assert_eq!(lines[0].em_px, 2.0);
        let g: Vec<Glyph> = lines[1].glyphs().collect();
        assert_eq!(g, vec![Glyph { glyph_id: 5, x_q: 401, dy: 0 }, Glyph { glyph_id: 9, x_q: 562, dy: -3 }]);
        assert_eq!(c.font_ids(), vec![FONT_ID_BASE]);
        assert_eq!(cards.card(1).unwrap().lines().count(), 0);
        assert_eq!(cards.card(2).err(), Some(CardError::OutOfRange));
        assert_eq!(Cards::parse(&bytes[..10]).err(), Some(CardError::TooShort));
    }
}
