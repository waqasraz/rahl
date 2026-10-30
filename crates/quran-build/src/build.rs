//! `build`: shape every selected page/ayah and write the render pack.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use quran_pack::{
    AyahModel, FontKind, FontRec, GlyphRec, JuzRec, LineAlign, LineKind, LineRec, PackModel, PageModel, SurahRec,
    FONT_ID_BASMALAH, FONT_ID_HAFS, FONT_ID_ORNAMENTS, FONT_ID_SURAH_NAMES, GLYPH_AYAH_END, GLYPH_BREAK_BEFORE,
    GLYPH_SPACE, GLYPH_WORD_START, LINES_PER_PAGE, NO_AYAH, SURAH_WORD_CODEPOINT,
};
use rustybuzz::ttf_parser;

use crate::data::{self, Chapter, DataDir, Verse};
use crate::shape::{to_logical, ShapedGlyph, Shaper};

/// Basmalah in the KFGQPC HAFS encoding (identical to quran.com's
/// `text_qpc_hafs` for 1:1 without the ayah number).
pub const BASMALAH_HAFS: &str = "بِسۡمِ ٱللَّهِ ٱلرَّحۡمَٰنِ ٱلرَّحِيمِ";

/// The 1441H basmalah in the basmalah font, in reading order: بِسۡمِ ٱللَّهِ
/// ٱلرَّحۡمَٰنِ ٱلرَّحِيمِ, the long forms whose kashidas meet, as printed above
/// each surah. (U+FB57 U+FC9B U+FC9E U+FCA4 are a shorter set.)
pub const BASMALAH_V4: [char; 4] = ['\u{FCAA}', '\u{FCAB}', '\u{FCAE}', '\u{FCB4}'];

/// The ornaments font (surah header frame and ayah number ring), traced from
/// quran-ios by `tools/make_ornaments.py`; see `assets/NOTICE`.
pub const ORNAMENTS_TTF: &[u8] = include_bytes!("../assets/ornaments.ttf");

/// Space between سورة and the surah name, in names-font units (1024/em); the
/// 1441H headers set the two words almost touching.
const SURAH_WORD_GAP: i32 = 40;

/// Inter-word gaps on a page's widest line, in thousandths of the text
/// width. The V4 glyphs carry the print's word spacing in their side
/// bearings (about twice V2's), so lines need only a little more; 2% makes
/// the text the size quran-ios shows its 1441 pages at, relative to the
/// line width.
pub const WORD_GAP_PERMILLE: u16 = 20;

/// `code_v2` with the space that separates a rub-el-hizb marker from its word
/// removed (page fonts have no space glyph; the marker glyph carries its own
/// advance).
pub fn page_font_codes(code_v2: &str) -> String {
    code_v2.chars().filter(|c| *c != ' ').collect()
}

pub fn font_rec(id: u16, kind: FontKind, face: &ttf_parser::Face<'_>) -> FontRec {
    FontRec {
        id,
        kind,
        units_per_em: face.units_per_em(),
        ascender: face.ascender(),
        descender: face.descender(),
        line_gap: face.line_gap(),
        path: data::pack_font_path(id),
    }
}

/// Glyph id of surah `n`'s name in the surah-names font (0 if absent).
pub fn surah_name_glyph(face: &ttf_parser::Face<'_>, surah: u16) -> u16 {
    char::from_u32(quran_pack::surah_name_codepoint(surah))
        .and_then(|c| face.glyph_index(c))
        .map(|g| g.0)
        .unwrap_or(0)
}

fn clamp_i16(v: i32, what: &str) -> Result<i16> {
    i16::try_from(v).with_context(|| format!("{what} {v} does not fit i16"))
}

/// Shaped basmalah / ayah text (HAFS font) → logical-order glyph records.
pub fn hafs_run(shaper: &Shaper<'_>, text: &str, ayah: u16) -> Result<Vec<GlyphRec>> {
    let chars: Vec<char> = text.chars().collect();
    let visual = shaper.shape_rtl(text);
    let logical = to_logical(visual);
    let mut out = Vec::with_capacity(logical.len());
    let mut prev_cluster: Option<u32> = None;
    for g in &logical {
        let ch = chars.get(g.cluster as usize).copied().unwrap_or(' ');
        let mut flags = 0;
        let new_cluster = prev_cluster != Some(g.cluster);
        if ch == ' ' {
            flags |= GLYPH_SPACE;
        }
        if new_cluster {
            // A word starts at the text start or right after a space.
            let after_space = g.cluster > 0 && chars.get(g.cluster as usize - 1) == Some(&' ');
            if ch != ' ' && (g.cluster == 0 || after_space) {
                flags |= GLYPH_WORD_START;
                if g.cluster != 0 {
                    flags |= GLYPH_BREAK_BEFORE;
                }
            }
        }
        out.push(GlyphRec {
            font_id: FONT_ID_HAFS,
            glyph_id: u16::try_from(g.glyph_id)?,
            x_advance: clamp_i16(g.x_advance, "x_advance")?,
            x_offset: clamp_i16(g.x_offset, "x_offset")?,
            y_offset: clamp_i16(g.y_offset, "y_offset")?,
            flags,
            ayah,
            cluster: g.cluster as u16,
        });
        prev_cluster = Some(g.cluster);
    }
    Ok(out)
}

struct WordRef<'v> {
    verse: &'v Verse,
    word: &'v data::Word,
}

/// Header line: سورة then the surah name (reading order), placed by their
/// ink boxes [`SURAH_WORD_GAP`] apart so the line's advance is its ink width
/// (the names font's advances do not always cover the ink).
pub fn surah_header_run(face: &ttf_parser::Face<'_>, surah: u16) -> Result<Vec<GlyphRec>> {
    let glyph = |cp: u32| -> Result<(u16, ttf_parser::Rect)> {
        let gid = char::from_u32(cp).and_then(|c| face.glyph_index(c)).with_context(|| format!("surah names font has no U+{cp:04X}"))?;
        let bb = face.glyph_bounding_box(gid).with_context(|| format!("surah names glyph U+{cp:04X} is empty"))?;
        Ok((gid.0, bb))
    };
    let (word, wb) = glyph(SURAH_WORD_CODEPOINT)?;
    let (name, nb) = glyph(quran_pack::surah_name_codepoint(surah))?;
    let rec = |glyph_id: u16, x_advance: i32, x_offset: i32| -> Result<GlyphRec> {
        Ok(GlyphRec {
            font_id: FONT_ID_SURAH_NAMES,
            glyph_id,
            x_advance: clamp_i16(x_advance, "header advance")?,
            x_offset: clamp_i16(x_offset, "header offset")?,
            y_offset: 0,
            flags: GLYPH_WORD_START,
            ayah: NO_AYAH,
            cluster: 0,
        })
    };
    // Pen moves right to left: سورة's ink ends at the line's right edge, the
    // name's ink starts at its left edge.
    let w_word = (wb.x_max - wb.x_min) as i32;
    let w_name = (nb.x_max - nb.x_min) as i32;
    Ok(vec![rec(word, w_word + SURAH_WORD_GAP, SURAH_WORD_GAP - wb.x_min as i32)?, rec(name, w_name, -(nb.x_min as i32))?])
}

/// Basmalah line: the four word glyphs of the 1441H basmalah.
pub fn basmalah_run(face: &ttf_parser::Face<'_>) -> Result<Vec<GlyphRec>> {
    BASMALAH_V4
        .iter()
        .map(|&c| {
            let gid = face.glyph_index(c).with_context(|| format!("basmalah font has no U+{:04X}", c as u32))?;
            let adv = face.glyph_hor_advance(gid).unwrap_or(0) as i32;
            Ok(GlyphRec {
                font_id: FONT_ID_BASMALAH,
                glyph_id: gid.0,
                x_advance: clamp_i16(adv, "basmalah advance")?,
                x_offset: 0,
                y_offset: 0,
                flags: GLYPH_WORD_START,
                ayah: NO_AYAH,
                cluster: 0,
            })
        })
        .collect()
}

/// Glyph codes the page uses that its plain V4 font lacks (QUL's plain set
/// misses one glyph on page 307 and one on page 351; the tajweed set has
/// both, see [`companion_glyphs`]).
pub fn missing_page_codes(dir: &DataDir, page: u16) -> Result<Vec<char>> {
    let verses = dir.load_page_merged(page)?;
    let bytes = dir.load_font(page)?;
    let face = ttf_parser::Face::parse(&bytes, 0)?;
    Ok(missing_codes(&verses, page, &face))
}

fn missing_codes(verses: &[Verse], page: u16, face: &ttf_parser::Face<'_>) -> Vec<char> {
    let mut out: Vec<char> = verses
        .iter()
        .flat_map(|v| v.words.iter())
        .filter(|w| w.page_number == page)
        .flat_map(|w| page_font_codes(&w.code_v2).chars().collect::<Vec<_>>())
        .filter(|&c| face.glyph_index(c).is_none())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Layer glyphs of a colour (COLR) glyph, in painting order; empty for a
/// plain glyph.
fn colour_layers(face: &ttf_parser::Face<'_>, gid: ttf_parser::GlyphId) -> Vec<u16> {
    use ttf_parser::colr::{ClipBox, CompositeMode, Paint, Painter};
    struct Layers(Vec<u16>);
    impl<'a> Painter<'a> for Layers {
        fn outline_glyph(&mut self, g: ttf_parser::GlyphId) {
            self.0.push(g.0);
        }
        fn paint(&mut self, _: Paint<'a>) {}
        fn push_clip(&mut self) {}
        fn push_clip_box(&mut self, _: ClipBox) {}
        fn pop_clip(&mut self) {}
        fn push_layer(&mut self, _: CompositeMode) {}
        fn pop_layer(&mut self) {}
        fn push_transform(&mut self, _: ttf_parser::Transform) {}
        fn pop_transform(&mut self) {}
    }
    let mut layers = Layers(Vec::new());
    if face.is_color_glyph(gid) {
        face.paint_color_glyph(gid, 0, ttf_parser::RgbaColor::new(0, 0, 0, 255), &mut layers);
    }
    layers.0
}

/// How a page's companion (tajweed) font draws code `c`: its advance and the
/// glyphs to draw at one origin, all black: a colour glyph's layers (its base
/// outline lacks the coloured parts), else the glyph itself; glyphs without
/// an outline are left out. On page 307 U+FCD9, the 1421H data's waqf mark
/// after يَأۡتُونَنَا (19:38), is such a zero-width empty glyph: no 1441H font
/// draws a mark there (quran-qcf4's has no such glyph either).
pub fn companion_glyphs(face: &ttf_parser::Face<'_>, c: char) -> Option<(i32, Vec<u16>)> {
    let gid = face.glyph_index(c)?;
    let adv = face.glyph_hor_advance(gid).unwrap_or(0) as i32;
    let mut glyphs = colour_layers(face, gid);
    if glyphs.is_empty() {
        glyphs.push(gid.0);
    }
    glyphs.retain(|&g| face.glyph_bounding_box(ttf_parser::GlyphId(g)).is_some());
    Some((adv, glyphs))
}

/// The fonts one Mode-A page is built with.
pub struct PageFonts<'a> {
    /// The page's own (plain V4) font.
    pub page: &'a Shaper<'a>,
    /// Its tajweed font, when the plain one lacks a glyph.
    pub companion: Option<&'a ttf_parser::Face<'a>>,
    pub names: &'a ttf_parser::Face<'a>,
    pub basmalah: &'a ttf_parser::Face<'a>,
}

/// Build one Mode-A page.
pub fn build_page<'v>(
    page: u16,
    verses: &'v [Verse],
    chapters: &[Chapter],
    fonts: &PageFonts<'_>,
    centred_lines: &BTreeSet<u8>,
    next_page: Option<&'v [Verse]>,
) -> Result<PageModel> {
    let (page_shaper, names_face, basmalah_face, companion) = (fonts.page, fonts.names, fonts.basmalah, fonts.companion);
    // Words by line, in reading order.
    let mut by_line: BTreeMap<u8, Vec<WordRef>> = BTreeMap::new();
    // Only this page's words: an ayah spanning two pages appears in both
    // pages' data with per-word page numbers.
    for v in verses {
        for w in v.words.iter().filter(|w| w.page_number == page) {
            anyhow::ensure!((1..=LINES_PER_PAGE).contains(&w.line_number), "page {page}: {}:{} line {}", v.verse_key, w.position, w.line_number);
            by_line.entry(w.line_number).or_default().push(WordRef { verse: v, word: w });
        }
    }

    // Surah headers / basmalah lines. A surah whose first word is on line L
    // needs a header on L-1 (bismillah_pre: header on L-2, basmalah on L-1).
    // When that would be above line 1, the lines spill onto the end of the
    // previous page (e.g. surah 27: header on page 376 line 15, basmalah on
    // page 377 line 1), so look at both this page and the next one.
    let mut special: BTreeMap<u8, (LineKind, u16)> = BTreeMap::new();
    let mut place = |first_line: i32, surah: u16, bismillah_pre: bool, shift: i32| -> Result<()> {
        let mut wanted = vec![(LineKind::SurahHeader, first_line - 1 - bismillah_pre as i32)];
        if bismillah_pre {
            wanted.push((LineKind::Basmalah, first_line - 1));
        }
        for (kind, line) in wanted {
            let line = line + shift;
            if (1..=LINES_PER_PAGE as i32).contains(&line) {
                anyhow::ensure!(special.insert(line as u8, (kind, surah)).is_none(), "page {page}: line {line} double-booked");
            }
        }
        Ok(())
    };
    // A surah starts on page P when the first word of its first ayah is there.
    let starts_on = |vs: &'v [Verse], p: u16| -> Vec<(u16, i32)> {
        vs.iter()
            .filter(|v| v.verse_number == 1)
            .filter_map(|v| v.words.iter().find(|w| w.position == 1 && w.page_number == p).map(|w| (v.surah(), w.line_number as i32)))
            .collect()
    };
    for (surah, first_line) in starts_on(verses, page) {
        let ch = chapters.iter().find(|c| c.id == surah).with_context(|| format!("chapter {surah}"))?;
        place(first_line, surah, ch.bismillah_pre, 0)?;
    }
    if let Some(next) = next_page {
        for (surah, first_line) in starts_on(next, page + 1) {
            let ch = chapters.iter().find(|c| c.id == surah).with_context(|| format!("chapter {surah}"))?;
            // Lines ≤ 0 on the next page map onto lines 15, 14 of this page.
            place(first_line, surah, ch.bismillah_pre, LINES_PER_PAGE as i32)?;
        }
    }
    for (l, _) in &special {
        anyhow::ensure!(!by_line.contains_key(l), "page {page}: line {l} has words but is also a header/basmalah");
    }

    let mut model = PageModel { page, font_id: page, word_gap: WORD_GAP_PERMILLE, lines: Vec::with_capacity(15), glyphs: Vec::new() };

    for li in 1..=LINES_PER_PAGE {
        let start = model.glyphs.len() as u16;
        if let Some(&(kind, surah)) = special.get(&li) {
            match kind {
                LineKind::SurahHeader => {
                    let run = surah_header_run(names_face, surah)?;
                    let adv: i32 = run.iter().map(|g| g.x_advance as i32).sum();
                    model.glyphs.extend(run);
                    model.lines.push(LineRec {
                        kind,
                        align: LineAlign::Center,
                        surah,
                        glyph_start: start,
                        glyph_count: model.glyphs.len() as u16 - start,
                        advance: adv,
                        font_id: FONT_ID_SURAH_NAMES,
                    });
                }
                LineKind::Basmalah => {
                    let run = basmalah_run(basmalah_face)?;
                    let adv: i32 = run.iter().map(|g| g.x_advance as i32).sum();
                    model.glyphs.extend(run);
                    model.lines.push(LineRec {
                        kind,
                        align: LineAlign::Center,
                        surah,
                        glyph_start: start,
                        glyph_count: model.glyphs.len() as u16 - start,
                        advance: adv,
                        font_id: FONT_ID_BASMALAH,
                    });
                }
                _ => unreachable!(),
            }
            continue;
        }

        let Some(words) = by_line.get(&li) else {
            // Every page from 3 on is a full 15 lines in the Madinah Mushaf;
            // an empty line there means missing source data.
            anyhow::ensure!(page <= 2, "page {page}: line {li} has no words (incomplete data?)");
            model.lines.push(LineRec {
                kind: LineKind::Empty,
                align: LineAlign::Center,
                surah: 0,
                glyph_start: start,
                glyph_count: 0,
                advance: 0,
                font_id: page,
            });
            continue;
        };

        // Shape the whole line as one RTL run, without the page fonts' bogus
        // kerning (see `shape::PAGE_LINE_FEATURES`).
        let mut text = String::new();
        let mut char_to_word: Vec<usize> = Vec::new();
        for (wi, w) in words.iter().enumerate() {
            // Words carrying a rub-el-hizb marker are "<marker> <word>"; the
            // page fonts have no space glyph, so keep only the glyph codes.
            let code = page_font_codes(&w.word.code_v2);
            anyhow::ensure!(!code.is_empty(), "page {page}: empty code_v2 for {}:{}", w.verse.verse_key, w.word.position);
            for _ in code.chars() {
                char_to_word.push(wi);
            }
            text.push_str(&code);
        }
        let logical: Vec<ShapedGlyph> = to_logical(page_shaper.shape_rtl_with(&text, crate::shape::PAGE_LINE_FEATURES));
        let chars: Vec<char> = text.chars().collect();
        let mut prev_word = usize::MAX;
        let mut adv = 0i32;
        for g in &logical {
            let wi = *char_to_word.get(g.cluster as usize).with_context(|| format!("page {page}: cluster {} out of range", g.cluster))?;
            let w = &words[wi];
            let mut flags = 0;
            if wi != prev_word {
                flags |= GLYPH_WORD_START;
            }
            if w.word.char_type_name == "end" {
                flags |= GLYPH_AYAH_END;
            }
            let c = chars[g.cluster as usize];
            if page_shaper.face().glyph_index(c).is_none() {
                // The plain font lacks this glyph: draw it from the companion.
                let face = companion.with_context(|| format!("page {page}: no glyph for U+{:04X} and no companion font", c as u32))?;
                let (x_advance, glyphs) = companion_glyphs(face, c).with_context(|| format!("page {page}: companion font has no U+{:04X} either", c as u32))?;
                if glyphs.is_empty() && x_advance == 0 {
                    continue; // nothing to draw (see `companion_glyphs`)
                }
                anyhow::ensure!(!glyphs.is_empty(), "page {page}: companion glyph U+{:04X} has an advance but no outline", c as u32);
                for (i, &gid) in glyphs.iter().enumerate() {
                    model.glyphs.push(GlyphRec {
                        font_id: quran_pack::companion_font_id(page),
                        glyph_id: gid,
                        // Layers share one origin: only the first advances.
                        x_advance: if i == 0 { clamp_i16(x_advance, "x_advance")? } else { 0 },
                        x_offset: 0,
                        y_offset: 0,
                        flags: if i == 0 { flags } else { flags & !GLYPH_WORD_START },
                        ayah: w.verse.ayah_index(),
                        cluster: w.word.position,
                    });
                }
                adv += x_advance;
                prev_word = wi;
                continue;
            }
            adv += g.x_advance;
            model.glyphs.push(GlyphRec {
                font_id: page,
                glyph_id: u16::try_from(g.glyph_id)?,
                x_advance: clamp_i16(g.x_advance, "x_advance")?,
                x_offset: clamp_i16(g.x_offset, "x_offset")?,
                y_offset: clamp_i16(g.y_offset, "y_offset")?,
                flags,
                ayah: w.verse.ayah_index(),
                cluster: w.word.position,
            });
            prev_word = wi;
        }

        // Lines the print sets short are centred, the rest justified: QUL's
        // layout marks them (pages 1–2, and surah endings and the like that
        // do not fill the line; a surah's last line that does is justified).
        let centred = centred_lines.contains(&li);
        model.lines.push(LineRec {
            kind: LineKind::Ayah,
            align: if centred { LineAlign::Center } else { LineAlign::Justify },
            surah: 0,
            glyph_start: start,
            glyph_count: model.glyphs.len() as u16 - start,
            advance: adv,
            font_id: page,
        });
    }
    Ok(model)
}

pub fn run(data_root: &Path, pages: &[u16], out: &Path, with_ayahs: bool) -> Result<()> {
    let dir = DataDir::new(data_root);
    let chapters = dir.load_chapters()?;
    let juzs = dir.load_juzs()?;
    anyhow::ensure!(chapters.len() == 114, "expected 114 chapters");

    let hafs_bytes = dir.load_font(FONT_ID_HAFS)?;
    let names_bytes = dir.load_font(FONT_ID_SURAH_NAMES)?;
    let basmalah_bytes = dir.load_font(FONT_ID_BASMALAH)?;
    let hafs_shaper = Shaper::new(&hafs_bytes)?;
    let names_face = ttf_parser::Face::parse(&names_bytes, 0)?;
    let basmalah_face = ttf_parser::Face::parse(&basmalah_bytes, 0)?;
    let ornaments_face = ttf_parser::Face::parse(ORNAMENTS_TTF, 0)?;
    for c in [quran_pack::ORNAMENT_FRAME, quran_pack::ORNAMENT_RING] {
        anyhow::ensure!(ornaments_face.glyph_index(c).is_some(), "ornaments font has no U+{:04X}", c as u32);
    }

    // The device numbers ayah rings from this table, so it must agree with the data.
    for c in &chapters {
        anyhow::ensure!(quran_pack::SURAH_AYAHS.get(c.id as usize - 1) == Some(&c.verses_count), "surah {}: {} ayahs, quran_pack::SURAH_AYAHS disagrees", c.id, c.verses_count);
    }

    let mut model = PackModel::default();
    model.fonts.push(font_rec(FONT_ID_HAFS, FontKind::Hafs, hafs_shaper.face()));
    model.fonts.push(font_rec(FONT_ID_SURAH_NAMES, FontKind::SurahNames, &names_face));
    model.fonts.push(font_rec(FONT_ID_BASMALAH, FontKind::Basmalah, &basmalah_face));
    model.fonts.push(font_rec(FONT_ID_ORNAMENTS, FontKind::Ornaments, &ornaments_face));

    // Surah table.
    let mut first_ayah = 0u16;
    for c in &chapters {
        model.surahs.push(SurahRec {
            id: c.id,
            first_page: c.pages[0],
            last_page: c.pages[1],
            first_ayah,
            ayah_count: c.verses_count,
            name_glyph: surah_name_glyph(&names_face, c.id),
            bismillah_pre: c.bismillah_pre,
            name: c.name_simple.chars().filter(|c| c.is_ascii()).take(quran_pack::SURAH_NAME_LEN - 1).collect(),
        });
        first_ayah += c.verses_count;
    }
    anyhow::ensure!(first_ayah == quran_pack::AYAH_COUNT, "ayah total {first_ayah}");

    let mut ayah_page: BTreeMap<u16, u16> = BTreeMap::new(); // ayah index → page
    let mut notdef = 0usize;
    let mut total_glyphs = 0usize;
    let mut used_fonts: BTreeSet<u16> = [FONT_ID_HAFS, FONT_ID_SURAH_NAMES, FONT_ID_BASMALAH].into();

    for &page in pages {
        let verses = dir.load_page_merged(page)?;
        let font_bytes = dir.load_font(page)?;
        let page_shaper = Shaper::new(&font_bytes).with_context(|| format!("page font {page}"))?;
        model.fonts.push(font_rec(page, FontKind::Page, page_shaper.face()));
        used_fonts.insert(page);

        // Next page's data is needed only when a surah starts there (its header
        // may spill onto this page); `fetch` caches it automatically.
        let next_starts_surah = chapters.iter().any(|c| c.pages[0] == page + 1);
        let next_verses = if next_starts_surah {
            Some(dir.load_page_merged(page + 1).with_context(|| format!("page {} starts a surah; its data is needed to build page {page}", page + 1))?)
        } else {
            None
        };
        let centred = dir.qul_centred_lines(page)?;
        // A page whose plain font lacks a glyph also gets its tajweed font.
        let companion_bytes = if missing_codes(&verses, page, page_shaper.face()).is_empty() {
            None
        } else {
            let id = quran_pack::companion_font_id(page);
            used_fonts.insert(id);
            Some(dir.load_font(id).with_context(|| format!("page {page}'s font lacks glyphs; its tajweed font is needed"))?)
        };
        let companion = companion_bytes.as_deref().map(|b| ttf_parser::Face::parse(b, 0)).transpose()?;
        if let Some(face) = &companion {
            // Companion glyphs are drawn at the line's page-font scale.
            anyhow::ensure!(
                i32::from(face.units_per_em()) == page_shaper.face().units_per_em(),
                "page {page}: the tajweed font has {} units per em, the page font {}; its glyphs would be drawn at the wrong size",
                face.units_per_em(),
                page_shaper.face().units_per_em()
            );
            model.fonts.push(font_rec(quran_pack::companion_font_id(page), FontKind::PageCompanion, face));
        }
        let fonts = PageFonts { page: &page_shaper, companion: companion.as_ref(), names: &names_face, basmalah: &basmalah_face };
        let pm = build_page(page, &verses, &chapters, &fonts, &centred, next_verses.as_deref())?;
        notdef += pm.glyphs.iter().filter(|g| g.glyph_id == 0).count();
        total_glyphs += pm.glyphs.len();
        model.pages.push(pm);

        for v in verses.iter().filter(|v| v.page_number == page) {
            // Ayahs spanning two pages are listed under both; keep the first.
            if ayah_page.contains_key(&v.ayah_index()) {
                continue;
            }
            ayah_page.insert(v.ayah_index(), v.page_number);
            if with_ayahs {
                let run = hafs_run(&hafs_shaper, &v.text_qpc_hafs, v.ayah_index())
                    .with_context(|| format!("shaping ayah {}", v.verse_key))?;
                notdef += run.iter().filter(|g| g.glyph_id == 0).count();
                total_glyphs += run.len();
                model.ayahs.push((
                    v.ayah_index(),
                    AyahModel { surah: v.surah() as u8, ayah: v.verse_number, page: v.page_number, glyphs: run },
                ));
            }
        }
    }

    // Juz table: first page is known only when that page was fetched.
    // The API lists every juz twice; keep the first of each number.
    let mut seen = BTreeSet::new();
    for j in juzs.iter().filter(|j| seen.insert(j.juz_number)) {
        let first_ayah = (j.first_verse_id - 1) as u16;
        model.juzs.push(JuzRec { id: j.juz_number, first_page: ayah_page.get(&first_ayah).copied().unwrap_or(0), first_ayah });
    }

    model.juzs.sort_by_key(|j| j.id);
    anyhow::ensure!(model.juzs.len() == 30, "expected 30 juz, got {}", model.juzs.len());

    // Write the pack.
    let bytes = model.serialize();
    fs::create_dir_all(out.join("fonts/qpc_v4"))?;
    fs::create_dir_all(out.join("fonts/qpc_v4_tajweed"))?;
    fs::write(out.join("pack.idx"), &bytes.idx)?;
    fs::write(out.join("pages.bin"), &bytes.pages)?;
    fs::write(out.join("ayahs.bin"), &bytes.ayahs)?;
    for id in &used_fonts {
        let dest = out.join(data::pack_font_path(*id));
        if !dest.exists() {
            fs::copy(dir.font(*id), &dest)?;
        }
    }
    // Written every time: it lives in this repository, not in the data cache.
    fs::write(out.join(data::pack_font_path(FONT_ID_ORNAMENTS)), ORNAMENTS_TTF)?;
    // Fonts an earlier build left in `out` that this pack does not use (the
    // 1421H pack's `fonts/qpc_v2/`, say) would end up on a card.
    let keep: BTreeSet<std::path::PathBuf> = used_fonts.iter().chain([&FONT_ID_ORNAMENTS]).map(|id| out.join(data::pack_font_path(*id))).collect();
    // Never through a symlink, so nothing outside `out` is touched: a
    // symlinked `fonts/` is left alone, and `DirEntry::file_type` does not
    // follow links (a stale link is removed, not its target). A link the
    // kept fonts are reached through (`fonts/qpc_v4` pointing at the data
    // cache, say) stays.
    let fonts_root = out.join("fonts");
    let mut stale = 0;
    let mut dirs = vec![];
    if fs::symlink_metadata(&fonts_root)?.file_type().is_symlink() {
        eprintln!("build: {} is a symlink; not removing fonts of earlier builds there", fonts_root.display());
    } else {
        dirs.push(fonts_root);
    }
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(&d)? {
            let e = e?;
            let p = e.path();
            let ft = e.file_type()?;
            if ft.is_dir() {
                dirs.push(p);
            } else if ft.is_symlink() && keep.iter().any(|k| k.starts_with(&p)) {
                continue;
            } else if !keep.contains(&p) {
                fs::remove_file(&p)?;
                stale += 1;
            }
        }
    }
    for d in ["fonts/qpc_v2", "fonts/qpc_v4_tajweed"] {
        let _ = fs::remove_dir(out.join(d)); // only when empty
    }

    if stale > 0 {
        eprintln!("build: removed {stale} fonts of an earlier build from {}", out.join("fonts").display());
    }
    eprintln!(
        "build: {} pages, {} ayahs, {} glyphs → {} (idx {} B, pages {} B, ayahs {} B)",
        model.pages.len(),
        model.ayahs.len(),
        total_glyphs,
        out.display(),
        bytes.idx.len(),
        bytes.pages.len(),
        bytes.ayahs.len()
    );
    if notdef > 0 {
        bail!("{notdef} .notdef glyphs produced; pack is not trustworthy");
    }
    Ok(())
}
