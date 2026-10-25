//! OpenType shaping with rustybuzz (HarfBuzz port). All shaping happens here,
//! on the PC; the device only sees glyph ids and positions.

use anyhow::{anyhow, Result};
use rustybuzz::{Direction, Face, Language, UnicodeBuffer};

/// One shaped glyph, in HarfBuzz's output (visual) order for RTL runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ShapedGlyph {
    pub glyph_id: u32,
    /// Character index (not byte offset) of the cluster start in the input.
    pub cluster: u32,
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
}

pub struct Shaper<'a> {
    face: Face<'a>,
}

impl<'a> Shaper<'a> {
    pub fn new(font_data: &'a [u8]) -> Result<Self> {
        let face = Face::from_slice(font_data, 0).ok_or_else(|| anyhow!("rustybuzz could not parse font"))?;
        Ok(Shaper { face })
    }

    pub fn face(&self) -> &Face<'a> {
        &self.face
    }

    /// Shape `text` right-to-left as Arabic. Output is in visual order
    /// (leftmost glyph first), exactly as HarfBuzz emits it.
    pub fn shape_rtl(&self, text: &str) -> Vec<ShapedGlyph> {
        self.shape(text, Direction::RightToLeft, rustybuzz::script::ARABIC, "ar")
    }

    /// Shape `text` left-to-right as Latin (translations, labels).
    pub fn shape_ltr(&self, text: &str) -> Vec<ShapedGlyph> {
        self.shape(text, Direction::LeftToRight, rustybuzz::script::LATIN, "en")
    }

    fn shape(&self, text: &str, dir: Direction, script: rustybuzz::Script, lang: &str) -> Vec<ShapedGlyph> {
        let mut buf = UnicodeBuffer::new();
        buf.push_str(text);
        buf.set_direction(dir);
        buf.set_script(script);
        if let Ok(lang) = lang.parse::<Language>() {
            buf.set_language(lang);
        }
        let out = rustybuzz::shape(&self.face, &[], buf);

        // rustybuzz clusters are UTF-8 byte offsets; convert to char indices
        // so they can be compared with uharfbuzz (which uses char indices).
        let mut byte_to_char = vec![0u32; text.len() + 1];
        for (ci, (bi, c)) in text.char_indices().enumerate() {
            for k in 0..c.len_utf8() {
                byte_to_char[bi + k] = ci as u32;
            }
        }
        byte_to_char[text.len()] = text.chars().count() as u32;

        out.glyph_infos()
            .iter()
            .zip(out.glyph_positions())
            .map(|(i, p)| ShapedGlyph {
                glyph_id: i.glyph_id,
                cluster: byte_to_char[i.cluster as usize],
                x_advance: p.x_advance,
                y_advance: p.y_advance,
                x_offset: p.x_offset,
                y_offset: p.y_offset,
            })
            .collect()
    }
}

/// Reverse a visual-order RTL run into logical (reading) order.
pub fn to_logical(mut visual: Vec<ShapedGlyph>) -> Vec<ShapedGlyph> {
    visual.reverse();
    visual
}
