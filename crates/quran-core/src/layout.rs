//! Page layout: assigns device coordinates to a page's glyph runs.
//!
//! Mushaf conventions handled here:
//! * 15 equal line slots between the top and bottom margins;
//! * right-to-left placement starting at the right margin;
//! * ayah lines are justified by widening inter-word gaps (`LineAlign::Justify`)
//!   or centred (`LineAlign::Center`: the lines the print sets short);
//! * surah header lines draw a frame with the surah name glyph centred;
//! * basmalah lines are centred;
//! * ayah-end markers become a ring with the ayah number (`MarkerStyle::Ring`).
//!
//! The 1441H look follows quran-ios's "Madani Mushaf (1441)" reading: its
//! header frame and ayah ring (the ornaments font, traced from quran-ios)
//! drawn in a lighter "chrome" ink than the text.

use alloc::vec::Vec;
use core::fmt;

use quran_pack::{GlyphRec, LineAlign, LineKind, PageData, FONT_ID_HAFS, FONT_ID_ORNAMENTS, GLYPH_AYAH_END, NO_AYAH};
use ttf_parser::GlyphId;

use crate::canvas::Canvas;
use crate::fonts::{FontSource, Glyphs, VMetrics};
use crate::raster::GlyphRasterizer;

/// How ayah-end markers are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerStyle {
    /// The page font's own marker: the 1441H print's medallion and number.
    Font,
    /// A ring with the ayah number inside, as quran-ios draws over its 1441
    /// pages. Needs the ornaments and HAFS fonts; without them markers fall
    /// back to [`MarkerStyle::Font`].
    Ring,
}

/// Header frame width as a fraction of the text width (quran-ios: 1038/1080).
const FRAME_WIDTH: f32 = 1038.0 / 1080.0;
/// Widest the surah name may be, as a fraction of the frame (the plain
/// middle of the frame, between the corner ornaments).
const HEADER_NAME_WIDTH: f32 = 0.56;
/// Height of the surah name's ink as a fraction of the frame's (quran-ios's
/// 1441 headers: 113 px in a 125 px frame).
const HEADER_NAME_FILL: f32 = 0.88;
/// Ring diameter as a fraction of the page font's marker ink width.
const RING_SIZE: f32 = 1.0;
/// Ayah number height and widest width, as fractions of the ring diameter.
const RING_DIGIT_H: f32 = 0.38;
const RING_DIGIT_W: f32 = 0.62;

/// Default [`LayoutConfig::chrome_ink`]: about the lightness of quran-ios's
/// dark green chrome (#047857) against black text; the dark tone on the X4.
pub const CHROME_INK: u8 = 170;

/// Magnified line ([`PageLayout::magnify`]): largest zoom, a row's height
/// before zooming in em of the page font (capped by the line pitch), and
/// the card's padding above and below its rows, in pixels.
const ZOOM_MAX: f32 = 2.2;
const ZOOM_ROW_EM: f32 = 1.8;
const ZOOM_PAD: f32 = 6.0;
/// Room kept free inside the card's sides, in pixels.
const ZOOM_SIDE: f32 = 10.0;

/// A word of a magnified line: ink from x0 to x1, and its first glyph's index.
type Word = (f32, f32, usize);

/// Lines one sideways screen shows: a 15-line page is three such screens.
pub const SIDEWAYS_LINES: u8 = 5;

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
    /// widest line, for packs whose pages do not set it ([`PageData::word_gap`],
    /// version 2): QPC V2 glyph advances end at the ink, so the printed
    /// Mushaf's word spacing has to be added; ~14% matches the 1421H print.
    pub gap_frac: f32,
    /// Inter-word gap, in em, for centred (non-justified) lines.
    pub min_gap_em: f32,
    /// Ayah-end markers: the font's own or the ring.
    pub marker: MarkerStyle,
    /// Ink (0–255) for the header frame and the ayah rings and numbers;
    /// quran-ios tints them with its chrome colour, a panel shows them in
    /// a dark gray against the black text.
    pub chrome_ink: u8,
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
            // one pixel of slack; `inset_*` in rahl.cfg overrides these.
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
            marker: MarkerStyle::Ring,
            chrome_ink: CHROME_INK,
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
            marker: MarkerStyle::Ring,
            chrome_ink: CHROME_INK,
        }
    }

    /// Full-page view for the Kobo Glo HD (1072×1448, 16 gray levels,
    /// 300 ppi): the Mini's layout scaled by the width ratio (≈1.79), so
    /// the page looks the same, only sharper.
    pub const fn kobo_glohd() -> Self {
        LayoutConfig {
            width: 1072,
            height: 1448,
            margin_left: 25,
            margin_right: 25,
            margin_top: 18,
            margin_bottom: 14,
            header_h: 57,
            footer_h: 46,
            inset_top: 0,
            inset_right: 0,
            inset_bottom: 0,
            inset_left: 0,
            first_line: 0,
            line_count: 15,
            frame_px: 4,
            header_fill: 0.78,
            max_em_px: 134.0,
            gap_frac: 0.14,
            min_gap_em: 0.3,
            marker: MarkerStyle::Ring,
            chrome_ink: CHROME_INK,
        }
    }

    /// The same screen with the device turned on its side (`left`: turned
    /// counter-clockwise, its right edge up; otherwise clockwise): width and
    /// height swapped, the bezel insets turned with it, a slim header and
    /// footer, and [`SIDEWAYS_LINES`] lines a screen. A Mushaf line then
    /// spans the long side, so the text is as large as that width allows.
    pub fn sideways(&self, left: bool) -> Self {
        let mut c = *self;
        c.width = self.height;
        c.height = self.width;
        (c.inset_top, c.inset_right, c.inset_bottom, c.inset_left) = if left {
            (self.inset_right, self.inset_bottom, self.inset_left, self.inset_top)
        } else {
            (self.inset_left, self.inset_top, self.inset_right, self.inset_bottom)
        };
        c.margin_top = 4;
        c.margin_bottom = 4;
        // Wider side margins: letters that reach past the line (page 272's
        // long kaf) grow with the text and must stay off the bezel.
        c.margin_left = 18;
        c.margin_right = 18;
        c.header_h = 26;
        c.footer_h = 20;
        c.first_line = 0;
        c.line_count = SIDEWAYS_LINES;
        // At most 0.6 of the line pitch (the app folds the insets into the
        // margins): pages 1 and 2 have short lines, and filling the width
        // would make their text larger than the rest and their lines touch.
        let used = c.inset_top + c.margin_top + c.inset_bottom + c.margin_bottom + c.header_h + c.footer_h;
        c.max_em_px = c.height.saturating_sub(used) as f32 / SIDEWAYS_LINES as f32 * 0.6;
        c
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
    /// Ink, 0–255: 255 draws the glyph's coverage as is, less draws it lighter.
    pub ink: u8,
    /// First glyph of a word: where a magnified line may break into rows.
    pub word_start: bool,
    /// The word's 1-based place in its ayah (the ayah-end marker is the
    /// last word); 0 for headers, the basmalah's frame and other chrome.
    pub word: u16,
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
    let gap_frac = if page.word_gap() > 0 { page.word_gap() as f32 / 1000.0 } else { cfg.gap_frac };
    let by_width = if max_adv > 0 { cfg.usable_width() * (1.0 - gap_frac) / max_adv as f32 * upem } else { cfg.max_em_px };
    // The QPC fonts' ascender/descender box is generous; allow ink to use the
    // whole pitch by measuring against the em box instead of asc-desc.
    let by_height = cfg.line_pitch() * 1.15;
    Ok(by_width.min(by_height).min(cfg.max_em_px))
}

/// Place every glyph of `page` for `cfg`: header frames and surah names,
/// the basmalah, and the ayah lines justified (or centred) at the page's
/// pixel size, ayah-end markers as rings unless the font's own are asked
/// for. Fails when a font the page needs is missing.
pub fn layout_page(page: &PageData<'_>, fonts: &dyn FontSource, cfg: &LayoutConfig) -> Result<PageLayout, LayoutError> {
    let em_px = page_em_px(page, fonts, cfg)?;
    let page_face = fonts.face(page.font_id()).ok_or(LayoutError::MissingFont(page.font_id()))?;
    let page_vm = VMetrics::of(page_face);
    let pitch = cfg.line_pitch();
    let right = (cfg.width - cfg.margin_right) as f32;
    let left = cfg.margin_left as f32;
    let usable = cfg.usable_width();

    let mut out = PageLayout { em_px, ..Default::default() };
    let centred_gap = centred_gap(page, fonts, em_px, usable, cfg);

    let last = (cfg.first_line + cfg.line_count).min(page.line_count());
    for li in cfg.first_line..last {
        let line = page.line(li)?;
        let slot_top = cfg.text_top() + (li - cfg.first_line) as f32 * pitch;
        // Baseline: split the slot by the page font's ascender/descender ratio.
        let baseline = slot_top + pitch * page_vm.ascender as f32 / page_vm.height() as f32;

        match line.kind {
            LineKind::Empty => continue,
            LineKind::SurahHeader => {
                // The ornaments font's frame, as wide as quran-ios draws it
                // and centred in the slot; else a plain double rule.
                // (frame box, widest and tallest the name may be)
                let ((fx, fy, fw, fh), max_w, fill) = match ornament(fonts, quran_pack::ORNAMENT_FRAME) {
                    Some((gid, bb)) => {
                        let (bw, bh) = ((bb.x_max - bb.x_min) as f32, (bb.y_max - bb.y_min) as f32);
                        let scale = (usable * FRAME_WIDTH / bw).min(pitch * 0.96 / bh);
                        let (fw, fh) = (bw * scale, bh * scale);
                        let (fx, fy) = (left + (usable - fw) / 2.0, slot_top + (pitch - fh) / 2.0);
                        out.glyphs.push(PlacedGlyph {
                            font_id: FONT_ID_ORNAMENTS,
                            glyph_id: gid,
                            x: fx - bb.x_min as f32 * scale,
                            y: fy + bb.y_max as f32 * scale,
                            scale,
                            ayah: NO_AYAH,
                            line: li,
                            ink: cfg.chrome_ink,
                            word_start: true,
                            word: 0,
                        });
                        ((fx, fy, fw, fh), fw * HEADER_NAME_WIDTH, HEADER_NAME_FILL)
                    }
                    None => {
                        let (fx, fy) = (left as i32, (slot_top + pitch * 0.06) as i32);
                        let (fw, fh) = (usable as i32, (pitch * 0.88) as i32);
                        out.frames.push(Rect { x: fx, y: fy, w: fw, h: fh });
                        ((fx as f32, fy as f32, fw as f32, fh as f32), usable * 0.9, cfg.header_fill)
                    }
                };
                if line.glyph_count == 0 {
                    continue;
                }
                let face = fonts.face(line.font_id).ok_or(LayoutError::MissingFont(line.font_id))?;
                let vm = VMetrics::of(face);
                // Scale so the name's ink box fills `header_fill` of the frame
                // height (and stays inside its plain middle), centred on it.
                let glyphs: Vec<GlyphRec> = page.line_glyphs(&line).collect();
                let (mut ink_top, mut ink_bot) = (i32::MIN, i32::MAX);
                for g in &glyphs {
                    if let Some(bb) = face.glyph_bounding_box(GlyphId(g.glyph_id)) {
                        ink_top = ink_top.max(bb.y_max as i32 + g.y_offset as i32);
                        ink_bot = ink_bot.min(bb.y_min as i32 + g.y_offset as i32);
                    }
                }
                let ink_h = if ink_top > ink_bot { (ink_top - ink_bot) as f32 } else { vm.height() as f32 };
                let scale = (fh * fill / ink_h).min(max_w / line.advance.max(1) as f32);
                let width_px = line.advance as f32 * scale;
                let ink_mid = (ink_top + ink_bot) as f32 / 2.0 * scale;
                let base = fy + fh / 2.0 + ink_mid;
                let mut pen = fx + (fw + width_px) / 2.0;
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
                        ink: 255,
                        word_start: g.is_word_start(),
                        word: 0,
                    });
                }
            }
            LineKind::Ayah | LineKind::Basmalah => {
                if line.glyph_count == 0 {
                    continue;
                }
                let face = fonts.face(line.font_id).ok_or(LayoutError::MissingFont(line.font_id))?;
                let vm = VMetrics::of(face);
                // The 1441H basmalah font is drawn to the page fonts' scale;
                // the HAFS basmalah of older packs looks smaller at equal em.
                let scale = if line.kind == LineKind::Basmalah && line.font_id == FONT_ID_HAFS {
                    em_px * 1.08 / vm.units_per_em as f32
                } else {
                    em_px / vm.units_per_em as f32
                };
                let natural = line.advance as f32 * scale;
                let glyphs: Vec<GlyphRec> = page.line_glyphs(&line).collect();
                let word_starts = glyphs.iter().skip(1).filter(|g| g.is_word_start()).count();
                // The basmalah's alifs rise far above the text: centre its ink
                // in the slot (as quran-ios places it) rather than sitting it
                // on the text baseline, where it reaches the header above.
                let baseline = if line.kind == LineKind::Basmalah { ink_centred_baseline(face, &glyphs, scale, slot_top + pitch / 2.0).unwrap_or(baseline) } else { baseline };
                let (mut pen, gap) = match (line.kind, line.align) {
                    (LineKind::Ayah, LineAlign::Justify) if word_starts > 0 && natural < usable => {
                        (right, (usable - natural) / word_starts as f32)
                    }
                    (LineKind::Ayah, _) => {
                        // Centred: fixed gap, shrunk only if the line would overflow.
                        let gap = centred_gap.min(((usable - natural) / word_starts.max(1) as f32).max(0.0));
                        let width = natural + gap * word_starts as f32;
                        (right - ((usable - width) / 2.0).max(0.0), gap)
                    }
                    _ => (right - ((usable - natural) / 2.0).max(0.0), 0.0),
                };
                // The ayah-end word whose ring is drawn: its other glyphs (a
                // companion glyph's colour layers, say) get no second ring.
                let mut ringed = false;
                for (i, g) in glyphs.iter().enumerate() {
                    if i > 0 && g.is_word_start() {
                        pen -= gap;
                    }
                    if g.is_word_start() {
                        ringed = false;
                    }
                    pen -= g.x_advance as f32 * scale;
                    let (x, y) = (pen + g.x_offset as f32 * scale, baseline - g.y_offset as f32 * scale);
                    if g.flags & GLYPH_AYAH_END != 0 && cfg.marker == MarkerStyle::Ring {
                        if ringed {
                            continue;
                        }
                        if ring_marker(&mut out.glyphs, fonts, g, x, y, scale, li, cfg.chrome_ink) {
                            ringed = true;
                            continue;
                        }
                    }
                    out.glyphs.push(PlacedGlyph { font_id: g.font_id, glyph_id: g.glyph_id, x, y, scale, ayah: g.ayah, line: li, ink: 255, word_start: g.is_word_start(), word: g.cluster });
                }
            }
        }
    }
    Ok(out)
}

/// Word gap for centred ayah lines (a surah's last line, pages 1–2). With
/// fonts that carry the print's word spacing (pages that set
/// [`PageData::word_gap`]) it is the page's average justified gap, so such a
/// line is spaced like the lines above it; otherwise `min_gap_em`.
fn centred_gap(page: &PageData<'_>, fonts: &dyn FontSource, em_px: f32, usable: f32, cfg: &LayoutConfig) -> f32 {
    if page.word_gap() == 0 {
        return cfg.min_gap_em * em_px;
    }
    let (mut sum, mut n) = (0.0f32, 0u32);
    for line in page.lines().filter(|l| l.kind == LineKind::Ayah && l.align == LineAlign::Justify) {
        let Some(face) = fonts.face(line.font_id) else { continue };
        let natural = line.advance as f32 * em_px / face.units_per_em() as f32;
        let starts = page.line_glyphs(&line).skip(1).filter(|g| g.is_word_start()).count();
        if starts > 0 && natural < usable {
            sum += (usable - natural) / starts as f32;
            n += 1;
        }
    }
    // No justified line (pages 1–2): the glyphs' own spacing and a hair more.
    if n > 0 { sum / n as f32 } else { 0.05 * em_px }
}

/// Baseline that puts the vertical middle of `glyphs`' ink at `mid`.
fn ink_centred_baseline(face: &dyn Glyphs, glyphs: &[GlyphRec], scale: f32, mid: f32) -> Option<f32> {
    let (mut top, mut bot) = (i32::MIN, i32::MAX);
    for g in glyphs {
        if let Some(bb) = face.glyph_bounding_box(GlyphId(g.glyph_id)) {
            top = top.max(bb.y_max as i32 + g.y_offset as i32);
            bot = bot.min(bb.y_min as i32 + g.y_offset as i32);
        }
    }
    (top > bot).then(|| mid + (top + bot) as f32 / 2.0 * scale)
}

/// Glyph id and ink box of an ornaments-font glyph, if the pack has the font.
fn ornament(fonts: &dyn FontSource, c: char) -> Option<(u16, ttf_parser::Rect)> {
    let face = fonts.face(FONT_ID_ORNAMENTS)?;
    let gid = face.glyph_index(c)?;
    Some((gid.0, face.glyph_bounding_box(gid)?))
}

/// Replace the ayah-end glyph `g` (drawn at `x`, `y`) with a ring over its
/// ink box and the ayah number inside, in Arabic-Indic digits from the HAFS
/// font. The ring takes `ink` (the chrome gray); the digits are black like
/// the text, so they read as clearly and do not fade in with the gray pass.
/// Returns false (nothing pushed) when a font is missing.
#[allow(clippy::too_many_arguments)]
fn ring_marker(out: &mut Vec<PlacedGlyph>, fonts: &dyn FontSource, g: &GlyphRec, x: f32, y: f32, scale: f32, line: u8, ink: u8) -> bool {
    let bb = fonts.face(g.font_id).and_then(|f| f.glyph_bounding_box(GlyphId(g.glyph_id)));
    let (Some(bb), Some((ring, rb)), Some(hafs), Some((_, ayah))) = (bb, ornament(fonts, quran_pack::ORNAMENT_RING), fonts.face(FONT_ID_HAFS), quran_pack::ayah_number(g.ayah)) else {
        return false;
    };
    // Digits, most significant first (numbers run left to right).
    let mut digits: Vec<(GlyphId, f32)> = Vec::new();
    let mut n = ayah;
    loop {
        let Some(gid) = char::from_u32(0x0660 + (n % 10) as u32).and_then(|c| hafs.glyph_index(c)) else {
            return false;
        };
        digits.insert(0, (gid, hafs.glyph_hor_advance(gid).unwrap_or(0) as f32));
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let cx = x + (bb.x_min + bb.x_max) as f32 / 2.0 * scale;
    let cy = y - (bb.y_min + bb.y_max) as f32 / 2.0 * scale;
    let d = (bb.x_max - bb.x_min) as f32 * scale * RING_SIZE;
    let rs = d / (rb.x_max - rb.x_min).max(1) as f32;
    out.push(PlacedGlyph {
        font_id: FONT_ID_ORNAMENTS,
        glyph_id: ring,
        x: cx - (rb.x_min + rb.x_max) as f32 / 2.0 * rs,
        y: cy + (rb.y_min + rb.y_max) as f32 / 2.0 * rs,
        scale: rs,
        ayah: g.ayah,
        line,
        ink,
        word_start: g.is_word_start(),
        word: g.cluster,
    });
    // Size the number by the digits' common height (that of ١), so ٥ and ٠
    // are not blown up, and centre it on that height and its ink width.
    let one = hafs.glyph_index('\u{0661}').and_then(|g| hafs.glyph_bounding_box(g));
    let (d_bot, d_top) = one.map(|b| (b.y_min as f32, b.y_max as f32)).unwrap_or((0.0, hafs.units_per_em() as f32 * 0.27));
    let (mut ink_l, mut ink_r, mut pen) = (f32::MAX, f32::MIN, 0.0f32);
    for &(gid, adv) in &digits {
        if let Some(b) = hafs.glyph_bounding_box(gid) {
            ink_l = ink_l.min(pen + b.x_min as f32);
            ink_r = ink_r.max(pen + b.x_max as f32);
        }
        pen += adv;
    }
    if ink_l > ink_r {
        return true;
    }
    let ds = (d * RING_DIGIT_H / (d_top - d_bot).max(1.0)).min(d * RING_DIGIT_W / (ink_r - ink_l).max(1.0));
    let x0 = cx - (ink_l + ink_r) / 2.0 * ds;
    let base = cy + (d_bot + d_top) / 2.0 * ds;
    let mut pen = 0.0f32;
    for &(gid, adv) in &digits {
        out.push(PlacedGlyph { font_id: FONT_ID_HAFS, glyph_id: gid.0, x: x0 + pen * ds, y: base, scale: ds, ayah: g.ayah, line, ink: 255, word_start: false, word: g.cluster });
        pen += adv;
    }
    true
}

impl PageLayout {
    /// The plain header frames (drawn first, before the glyphs).
    pub fn draw_frames(&self, canvas: &mut Canvas) {
        for f in &self.frames {
            canvas.stroke_rect(f.x, f.y, f.w, f.h, 2, 255);
            canvas.stroke_rect(f.x + 4, f.y + 4, f.w - 8, f.h - 8, 1, 255);
        }
    }

    /// Glyph `i` through the glyph bitmap cache, as
    /// [`draw_cached`](Self::draw_cached) draws it (nothing when its font
    /// is not loaded).
    pub fn draw_glyph_cached(&self, i: usize, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut crate::cache::GlyphCache) {
        let g = &self.glyphs[i];
        if g.ink == 0 {
            return;
        }
        if let Some(face) = fonts.face(g.font_id) {
            cache.draw_ink(canvas, face, g.font_id, g.glyph_id, g.scale, g.x, g.y, g.ink);
        }
    }

    /// Rasterize the placed glyphs and frames into `canvas`.
    pub fn draw(&self, fonts: &dyn FontSource, canvas: &mut Canvas, r: &mut GlyphRasterizer) {
        self.draw_frames(canvas);
        for g in &self.glyphs {
            if let Some(face) = fonts.face(g.font_id) {
                r.draw_ink(canvas, face, GlyphId(g.glyph_id), g.scale, g.x, g.y, g.ink);
            }
        }
    }

    /// Same as [`draw`](Self::draw) but through the glyph bitmap cache.
    pub fn draw_cached(&self, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut crate::cache::GlyphCache) {
        self.draw_frames(canvas);
        for i in 0..self.glyphs.len() {
            self.draw_glyph_cached(i, fonts, canvas, cache);
        }
    }

    /// Zoom ayah line `line` in place, as the watch reader's magnifier does:
    /// the line is drawn larger in a card that takes its slot, broken into
    /// two rows at a word boundary when it does not fit the width in one.
    /// The lines below move down to make room, and when the card would run
    /// past the bottom of the text the whole page moves up just enough to
    /// show it; lines pushed out of the text area are dropped.
    ///
    /// The zoom is the same for every line of the page (set by the page's
    /// widest two-row split), so the text keeps its size while the reader
    /// steps from line to line. Returns the card's box, or `None` (layout
    /// unchanged) when `line` has nothing to magnify.
    pub fn magnify(&mut self, page: &PageData<'_>, fonts: &dyn FontSource, cfg: &LayoutConfig, line: u8) -> Option<Rect> {
        let pitch = cfg.line_pitch();
        let text_top = cfg.text_top();
        let text_bot = text_top + cfg.line_count as f32 * pitch;
        let left = cfg.margin_left as f32;
        let usable = cfg.usable_width();

        // Every ayah line's words as ink extents (x0, x1), right to left,
        // with the index of each word's first glyph.
        let mut words_of: Vec<(u8, Vec<Word>)> = Vec::new();
        for (i, g) in self.glyphs.iter().enumerate() {
            if page.line(g.line).map(|l| l.kind != LineKind::Ayah).unwrap_or(true) {
                continue;
            }
            let bb = fonts.face(g.font_id).and_then(|f| f.glyph_bounding_box(GlyphId(g.glyph_id)));
            let (x0, x1) = match bb {
                Some(b) => (g.x + b.x_min as f32 * g.scale, g.x + b.x_max as f32 * g.scale),
                None => (f32::MAX, f32::MIN),
            };
            if words_of.last().map(|(l, _)| *l != g.line).unwrap_or(true) {
                words_of.push((g.line, Vec::new()));
            }
            let words = &mut words_of.last_mut().unwrap().1;
            match words.last_mut() {
                Some(w) if !g.word_start => {
                    w.0 = w.0.min(x0);
                    w.1 = w.1.max(x1);
                }
                _ => words.push((x0, x1, i)),
            }
        }
        for (_, words) in &mut words_of {
            words.retain(|w| w.0 <= w.1);
        }
        // Width of a run of words, and the split whose wider row is narrowest.
        let width = |w: &[Word]| -> f32 {
            let x0 = w.iter().map(|w| w.0).fold(f32::MAX, f32::min);
            let x1 = w.iter().map(|w| w.1).fold(f32::MIN, f32::max);
            (x1 - x0).max(0.0)
        };
        let best_split = |w: &[Word]| -> (usize, f32) {
            let mut best = (w.len(), width(w));
            for k in 1..w.len() {
                let wider = width(&w[..k]).max(width(&w[k..]));
                if wider < best.1 {
                    best = (k, wider);
                }
            }
            best
        };
        let widest = words_of.iter().map(|(_, w)| best_split(w).1).fold(0.0f32, f32::max);
        let words = &words_of.iter().find(|(l, _)| *l == line)?.1;
        if words.is_empty() || widest <= 0.0 {
            return None;
        }

        // Rows are as tall as the text needs (a half view's slots are
        // roomier than the full page's), scaled with it.
        let row_h0 = pitch.min(self.em_px * ZOOM_ROW_EM);
        let pad = ZOOM_PAD;
        let room_w = usable - 2.0 * ZOOM_SIDE;
        let mut zoom = (room_w / widest).clamp(1.0, ZOOM_MAX);
        let one_row = width(words) * zoom <= room_w;
        // Two rows only when a split leaves words on both sides (a one-word
        // line too wide even at 1x stays one row).
        let split = if one_row { None } else { Some(best_split(words).0).filter(|&k| k > 0 && k < words.len()) };
        let rows: Vec<&[Word]> = match split {
            Some(k) => alloc::vec![&words[..k], &words[k..]],
            None => alloc::vec![&words[..]],
        };
        // The card must fit the text area.
        let room = text_bot - text_top - 2.0 * pad;
        zoom = zoom.min(room / (rows.len() as f32 * row_h0)).max(1.0);
        let row_h = row_h0 * zoom;
        let card_h = rows.len() as f32 * row_h + 2.0 * pad;

        // Where the line's slot is, and how the page moves around the card.
        let first = cfg.first_line;
        let slot_top = text_top + line.saturating_sub(first) as f32 * pitch;
        let extra = card_h - pitch;
        let lift = (slot_top + card_h - text_bot).max(0.0);
        let card_top = slot_top - lift;
        let shift = |li: u8| -> f32 { if li > line { extra - lift } else { -lift } };
        let visible = |li: u8| -> bool {
            let top = text_top + li.saturating_sub(first) as f32 * pitch + shift(li);
            top >= text_top - 0.5 && top + pitch <= text_bot + 0.5
        };

        // The page font's baseline in a slot, as layout_page puts it.
        let vm = VMetrics::of(fonts.face(page.font_id())?);
        let asc = vm.ascender as f32 / vm.height().max(1) as f32;
        let base0 = slot_top + pitch * asc;

        // Magnified glyphs, row by row; every row centred.
        // A line's glyphs are contiguous; a row runs from its first word to
        // the next row's (glyphs without ink stay with the word before).
        let line_start = self.glyphs.iter().position(|g| g.line == line)?;
        let line_end = self.glyphs.iter().rposition(|g| g.line == line)? + 1;
        let mut zoomed: Vec<PlacedGlyph> = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            let start = if r == 0 { line_start } else { row[0].2 };
            let end = rows.get(r + 1).map(|n| n[0].2).unwrap_or(line_end);
            let right = row.iter().map(|w| w.1).fold(f32::MIN, f32::max);
            let w = width(row) * zoom;
            let to_right = left + (usable + w) / 2.0;
            let row_base = card_top + pad + r as f32 * row_h + row_h * asc;
            for g in &self.glyphs[start..end] {
                let mut z = *g;
                z.x = to_right - (right - g.x) * zoom;
                z.y = row_base + (g.y - base0) * zoom;
                z.scale = g.scale * zoom;
                zoomed.push(z);
            }
        }

        // The rest of the page, moved and cut to the text area.
        let mut moved: Vec<PlacedGlyph> = self.glyphs.iter().filter(|g| g.line != line && visible(g.line)).copied().collect();
        for g in &mut moved {
            g.y += shift(g.line);
        }
        moved.extend(zoomed);
        self.glyphs = moved;
        let frames = core::mem::take(&mut self.frames);
        self.frames = frames
            .into_iter()
            .filter_map(|mut f| {
                let li = first + ((f.y as f32 - text_top) / pitch).max(0.0) as u8;
                (li != line && visible(li)).then(|| {
                    f.y += shift(li) as i32;
                    f
                })
            })
            .collect();
        let inset = (cfg.margin_left as i32 - cfg.inset_left as i32).clamp(0, 6);
        Some(Rect { x: left as i32 - inset, y: card_top as i32, w: usable as i32 + 2 * inset, h: card_h as i32 })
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
