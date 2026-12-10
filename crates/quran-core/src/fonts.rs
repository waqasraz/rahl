//! Access to parsed fonts by pack font id.

use ttf_parser::{Face, GlyphId, OutlineBuilder, Rect};

/// What drawing needs from a font: metrics, the character map, advances,
/// bounding boxes and outlines. A parsed TrueType file ([`Face`]) is one;
/// the original X4, with no room for whole fonts, reads each glyph from the
/// card instead (`quran_pack::glyphs`). Named as in `ttf_parser`.
pub trait Glyphs {
    fn units_per_em(&self) -> u16;
    fn ascender(&self) -> i16;
    fn descender(&self) -> i16;
    fn capital_height(&self) -> Option<i16>;
    fn glyph_index(&self, c: char) -> Option<GlyphId>;
    fn glyph_hor_advance(&self, glyph: GlyphId) -> Option<u16>;
    fn glyph_bounding_box(&self, glyph: GlyphId) -> Option<Rect>;
    fn outline_glyph(&self, glyph: GlyphId, builder: &mut dyn OutlineBuilder) -> Option<Rect>;
}

impl Glyphs for Face<'_> {
    fn units_per_em(&self) -> u16 {
        Face::units_per_em(self)
    }
    fn ascender(&self) -> i16 {
        Face::ascender(self)
    }
    fn descender(&self) -> i16 {
        Face::descender(self)
    }
    fn capital_height(&self) -> Option<i16> {
        Face::capital_height(self)
    }
    fn glyph_index(&self, c: char) -> Option<GlyphId> {
        Face::glyph_index(self, c)
    }
    fn glyph_hor_advance(&self, glyph: GlyphId) -> Option<u16> {
        Face::glyph_hor_advance(self, glyph)
    }
    fn glyph_bounding_box(&self, glyph: GlyphId) -> Option<Rect> {
        Face::glyph_bounding_box(self, glyph)
    }
    fn outline_glyph(&self, glyph: GlyphId, builder: &mut dyn OutlineBuilder) -> Option<Rect> {
        Face::outline_glyph(self, glyph, builder)
    }
}

/// Provides the fonts for the font ids referenced by a pack.
///
/// The firmware keeps only the current page font and its neighbours loaded;
/// the simulator may keep everything. The layout engine never asks for a
/// font that the page does not reference.
pub trait FontSource {
    fn face(&self, font_id: u16) -> Option<&dyn Glyphs>;
}

/// Vertical metrics in font units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VMetrics {
    pub units_per_em: u16,
    pub ascender: i16,
    pub descender: i16,
}

impl VMetrics {
    pub fn of(face: &dyn Glyphs) -> Self {
        VMetrics {
            units_per_em: face.units_per_em(),
            ascender: face.ascender(),
            descender: face.descender(),
        }
    }
    pub fn height(&self) -> i32 {
        self.ascender as i32 - self.descender as i32
    }
}
