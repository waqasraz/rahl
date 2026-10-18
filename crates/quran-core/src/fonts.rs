//! Access to parsed fonts by pack font id.

use ttf_parser::Face;

/// Provides parsed faces for the font ids referenced by a pack.
///
/// The firmware keeps only the current page font and its neighbours loaded;
/// the simulator may keep everything. The layout engine never asks for a
/// font that the page does not reference.
pub trait FontSource {
    fn face(&self, font_id: u16) -> Option<&Face<'_>>;
}

/// Vertical metrics in font units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VMetrics {
    pub units_per_em: u16,
    pub ascender: i16,
    pub descender: i16,
}

impl VMetrics {
    pub fn of(face: &Face<'_>) -> Self {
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
