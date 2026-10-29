//! Page layout: assigns device coordinates to a page's glyph runs.
//!
//! Mushaf conventions handled here:
//! * 15 equal line slots between the top and bottom margins;
//! * right-to-left placement starting at the right margin;
//! * ayah lines are justified by widening inter-word gaps (`LineAlign::Justify`)
//!   or centred (`LineAlign::Center`, used for surah-final lines);
//! * surah header lines draw a frame with the surah name glyph centred;
//! * basmalah lines are centred.

use alloc::vec::Vec;
use core::fmt;

use quran_pack::{GlyphRec, LineAlign, LineKind, PageData};
use ttf_parser::GlyphId;

use crate::canvas::Canvas;
use crate::fonts::{FontSource, VMetrics};
use crate::raster::GlyphRasterizer;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutConfig {
    pub width: u32,
    pub height: u32,
    pub margin_left: u32,
    pub margin_right: u32,
    pub margin_top: u32,
    pub margin_bottom: u32,
    /// Bands above/below the text for the running header (juz, surah) and
    /// the page number.
    pub header_h: u32,
    pub footer_h: u32,
    /// Pixels at each edge the device's bezel covers. Nothing is drawn
    /// there: the frame starts inside them and the margins add to them.
    pub inset_top: u32,
    pub inset_right: u32,
    pub inset_bottom: u32,
    pub inset_left: u32,
    /// First line (0-based) and number of lines to show. Full page: (0, 15);
    /// half page views: (0, 8) and (7, 8).
    pub first_line: u8,
    pub line_count: u8,
    /// Frame thickness for surah headers, in pixels.
    pub frame_px: u32,
    /// Fraction of the line slot the surah-name glyph may occupy vertically.
    pub header_fill: f32,
    /// Pixel size cap, in em of the page font, so that very short pages
    /// (e.g. pages 1–2) do not blow up.
    pub max_em_px: f32,
    /// Fraction of the usable width reserved for inter-word gaps on the
    /// widest line. QPC glyph advances end at the ink (every line of a page
    /// sums to the same advance), so the printed Mushaf's word spacing has
    /// to be added here; ~14% matches the Madinah print.
    pub gap_frac: f32,
    /// Inter-word gap, in em, for centred (non-justified) lines.
    pub min_gap_em: f32,
}

impl LayoutConfig {
    /// Full-page view for the 480×800 panel.
    pub const fn x4_full() -> Self {
        LayoutConfig {
            width: 480,
            height: 800,
            margin_left: 12,
            margin_right: 12,
            margin_top: 8,
            margin_bottom: 6,
            header_h: 30,
            footer_h: 24,
            // Xteink X4 Pro bezel, measured by the FreeInk SDK (9/7/3/7) plus
            // one pixel of slack; `inset_*` in midad.cfg overrides these.
            inset_top: 10,
            inset_right: 8,
            inset_bottom: 4,
            inset_left: 8,
            first_line: 0,
            line_count: 15,
            frame_px: 2,
            header_fill: 0.78,
            max_em_px: 60.0,
            gap_frac: 0.14,
            min_gap_em: 0.3,
        }
    }

    /// Full-page view for the Kobo Mini / Touch class panel (600×800, 16 gray
    /// levels, 200 ppi). The bezel hides ~2 px at the top and the outer
    /// columns, so the margins are a little wider than on the X4.
    pub const fn kobo_mini() -> Self {
        LayoutConfig {
            width: 600,
            height: 800,
            margin_left: 14,
            margin_right: 14,
            margin_top: 10,
            margin_bottom: 8,
            header_h: 32,
            footer_h: 26,
            inset_top: 0,
            inset_right: 0,
            inset_bottom: 0,
            inset_left: 0,
            first_line: 0,
            line_count: 15,
            frame_px: 2,
            header_fill: 0.78,
            max_em_px: 75.0,
            gap_frac: 0.14,
            min_gap_em: 0.3,
        }
    }

    /// Half-page view: `top == true` shows lines 1–8, else lines 8–15.
    pub const fn x4_half(top: bool) -> Self {
        let mut c = Self::x4_full();
        c.first_line = if top { 0 } else { 7 };
        c.line_count = 8;
        c
    }

    pub fn usable_width(&self) -> f32 {
        (self.width - self.margin_left - self.margin_right) as f32
    }
    pub fn usable_height(&self) -> f32 {
        (self.height - self.margin_top - self.margin_bottom - self.header_h - self.footer_h) as f32
    }
    /// Top of the first line slot.
    pub fn text_top(&self) -> f32 {
        (self.margin_top + self.header_h) as f32
    }
    pub fn line_pitch(&self) -> f32 {
        self.usable_height() / self.line_count.max(1) as f32
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedGlyph {
    pub font_id: u16,
    pub glyph_id: u16,
    /// Device position of the glyph origin (baseline), y downwards.
    pub x: f32,
    pub y: f32,
    /// Pixels per font unit.
    pub scale: f32,
    /// Global ayah index or `NO_AYAH`.
    pub ayah: u16,
    /// Line index on the page (0-based).
    pub line: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Default)]
pub struct PageLayout {
    pub glyphs: Vec<PlacedGlyph>,
    pub frames: Vec<Rect>,
    /// Pixel size (em) chosen for the page font.
    pub em_px: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutError {
    MissingFont(u16),
    Pack(quran_pack::PackError),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::MissingFont(id) => write!(f, "font {id} not loaded"),
            LayoutError::Pack(e) => write!(f, "{e}"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for LayoutError {}

impl From<quran_pack::PackError> for LayoutError {
    fn from(e: quran_pack::PackError) -> Self {
        LayoutError::Pack(e)
    }
}

/// Choose the page font's pixel size: the widest ayah line fills the usable
/// width exactly (QPC page fonts are designed so lines are nearly equal), but
/// never taller than the line pitch allows.
fn page_em_px(page: &PageData<'_>, fonts: &dyn FontSource, cfg: &LayoutConfig) -> Result<f32, LayoutError> {
    let face = fonts.face(page.font_id()).ok_or(LayoutError::MissingFont(page.font_id()))?;
    let vm = VMetrics::of(face);
    let upem = vm.units_per_em as f32;
    let max_adv = page
        .lines()
        .filter(|l| l.kind == LineKind::Ayah && l.font_id == page.font_id())
        .map(|l| l.advance)
        .max()
        .unwrap_or(0);
    let by_width = if max_adv > 0 { cfg.usable_width() * (1.0 - cfg.gap_frac) / max_adv as f32 * upem } else { cfg.max_em_px };
    // The QPC fonts' ascender/descender box is generous; allow ink to use the
    // whole pitch by measuring against the em box instead of asc-desc.
    let by_height = cfg.line_pitch() * 1.15;
    Ok(by_width.min(by_height).min(cfg.max_em_px))
}

pub fn layout_page(page: &PageData<'_>, fonts: &dyn FontSource, cfg: &LayoutConfig) -> Result<PageLayout, LayoutError> {
    let em_px = page_em_px(page, fonts, cfg)?;
    let page_face = fonts.face(page.font_id()).ok_or(LayoutError::MissingFont(page.font_id()))?;
    let page_vm = VMetrics::of(page_face);
    let pitch = cfg.line_pitch();
    let right = (cfg.width - cfg.margin_right) as f32;
    let left = cfg.margin_left as f32;
    let usable = cfg.usable_width();

    let mut out = PageLayout { em_px, ..Default::default() };

    let last = (cfg.first_line + cfg.line_count).min(page.line_count());
    for li in cfg.first_line..last {
        let line = page.line(li)?;
        let slot_top = cfg.text_top() + (li - cfg.first_line) as f32 * pitch;
        // Baseline: split the slot by the page font's ascender/descender ratio.
        let baseline = slot_top + pitch * page_vm.ascender as f32 / page_vm.height() as f32;

        match line.kind {
            LineKind::Empty => continue,
            LineKind::SurahHeader => {
                let fx = left as i32;
                let fy = (slot_top + pitch * 0.06) as i32;
                let fw = usable as i32;
                let fh = (pitch * 0.88) as i32;
                out.frames.push(Rect { x: fx, y: fy, w: fw, h: fh });
                if line.glyph_count == 0 {
                    continue;
                }
                let face = fonts.face(line.font_id).ok_or(LayoutError::MissingFont(line.font_id))?;
                let vm = VMetrics::of(face);
                // Scale so the name glyph's ink box fits `header_fill` of the frame height.
                let glyphs: Vec<GlyphRec> = page.line_glyphs(&line).collect();
                let (mut ink_top, mut ink_bot) = (i32::MIN, i32::MAX);
                for g in &glyphs {
                    if let Some(bb) = face.glyph_bounding_box(GlyphId(g.glyph_id)) {
                        ink_top = ink_top.max(bb.y_max as i32 + g.y_offset as i32);
                        ink_bot = ink_bot.min(bb.y_min as i32 + g.y_offset as i32);
                    }
                }
                let ink_h = if ink_top > ink_bot { (ink_top - ink_bot) as f32 } else { vm.height() as f32 };
                let scale = (fh as f32 * cfg.header_fill / ink_h).min(usable * 0.9 / line.advance.max(1) as f32);
                let width_px = line.advance as f32 * scale;
                // Centre vertically on the ink box.
                let ink_mid = (ink_top + ink_bot) as f32 / 2.0 * scale;
                let base = fy as f32 + fh as f32 / 2.0 + ink_mid;
                let mut pen = right - (usable - width_px) / 2.0;
                for g in &glyphs {
                    pen -= g.x_advance as f32 * scale;
                    out.glyphs.push(PlacedGlyph {
                        font_id: g.font_id,
                        glyph_id: g.glyph_id,
                        x: pen + g.x_offset as f32 * scale,
                        y: base - g.y_offset as f32 * scale,
                        scale,
                        ayah: g.ayah,
                        line: li,
                    });
                }
            }
            LineKind::Ayah | LineKind::Basmalah => {
                if line.glyph_count == 0 {
                    continue;
                }
                let face = fonts.face(line.font_id).ok_or(LayoutError::MissingFont(line.font_id))?;
                let vm = VMetrics::of(face);
                // Basmalah lines are in the HAFS font: match the page font's em
                // visually (HAFS looks smaller at equal em), then centre.
                let scale = if line.kind == LineKind::Basmalah {
                    em_px * 1.08 / vm.units_per_em as f32
                } else {
                    em_px / vm.units_per_em as f32
                };
                let natural = line.advance as f32 * scale;
                let glyphs: Vec<GlyphRec> = page.line_glyphs(&line).collect();
                let word_starts = glyphs.iter().skip(1).filter(|g| g.is_word_start()).count();
                let (mut pen, gap) = match (line.kind, line.align) {
                    (LineKind::Ayah, LineAlign::Justify) if word_starts > 0 && natural < usable => {
                        (right, (usable - natural) / word_starts as f32)
                    }
                    (LineKind::Ayah, _) => {
                        // Centred: fixed gap, shrunk only if the line would overflow.
                        let gap = (cfg.min_gap_em * em_px).min(((usable - natural) / word_starts.max(1) as f32).max(0.0));
                        let width = natural + gap * word_starts as f32;
                        (right - ((usable - width) / 2.0).max(0.0), gap)
                    }
                    _ => (right - ((usable - natural) / 2.0).max(0.0), 0.0),
                };
                for (i, g) in glyphs.iter().enumerate() {
                    if i > 0 && g.is_word_start() {
                        pen -= gap;
                    }
                    pen -= g.x_advance as f32 * scale;
                    out.glyphs.push(PlacedGlyph {
                        font_id: g.font_id,
                        glyph_id: g.glyph_id,
                        x: pen + g.x_offset as f32 * scale,
                        y: baseline - g.y_offset as f32 * scale,
                        scale,
                        ayah: g.ayah,
                        line: li,
                    });
                }
            }
        }
    }
    Ok(out)
}

impl PageLayout {
    fn draw_frames(&self, canvas: &mut Canvas) {
        for f in &self.frames {
            canvas.stroke_rect(f.x, f.y, f.w, f.h, 2, 255);
            canvas.stroke_rect(f.x + 4, f.y + 4, f.w - 8, f.h - 8, 1, 255);
        }
    }

    /// Rasterize the placed glyphs and frames into `canvas`.
    pub fn draw(&self, fonts: &dyn FontSource, canvas: &mut Canvas, r: &mut GlyphRasterizer) {
        self.draw_frames(canvas);
        for g in &self.glyphs {
            if let Some(face) = fonts.face(g.font_id) {
                r.draw(canvas, face, GlyphId(g.glyph_id), g.scale, g.x, g.y);
            }
        }
    }

    /// Same as [`draw`](Self::draw) but through the glyph bitmap cache.
    pub fn draw_cached(&self, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut crate::cache::GlyphCache) {
        self.draw_frames(canvas);
        for g in &self.glyphs {
            if let Some(face) = fonts.face(g.font_id) {
                cache.draw(canvas, face, g.font_id, g.glyph_id, g.scale, g.x, g.y);
            }
        }
    }

    /// Ayah under a device point (for tap → ayah mapping), if any.
    pub fn ayah_at(&self, x: f32, y: f32, line_pitch: f32) -> Option<u16> {
        self.glyphs
            .iter()
            .filter(|g| g.ayah != quran_pack::NO_AYAH && (y - g.y).abs() < line_pitch && x >= g.x - 2.0)
            .min_by(|a, b| ((a.y - y).abs() + (a.x - x).abs() * 0.01).partial_cmp(&((b.y - y).abs() + (b.x - x).abs() * 0.01)).unwrap())
            .map(|g| g.ayah)
    }
}
