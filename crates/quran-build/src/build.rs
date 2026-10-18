//! `build`: shape every selected page/ayah and write the render pack.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use quran_pack::{
    AyahModel, FontKind, FontRec, GlyphRec, JuzRec, LineAlign, LineKind, LineRec, PackModel, PageModel, SurahRec,
    FONT_ID_HAFS, FONT_ID_SURAH_NAMES, GLYPH_AYAH_END, GLYPH_BREAK_BEFORE, GLYPH_SPACE, GLYPH_WORD_START,
    LINES_PER_PAGE, NO_AYAH,
};
use rustybuzz::ttf_parser;

use crate::data::{self, Chapter, DataDir, Verse};
use crate::shape::{to_logical, ShapedGlyph, Shaper};

/// Basmalah in the KFGQPC HAFS encoding (identical to quran.com's
/// `text_qpc_hafs` for 1:1 without the ayah number).
pub const BASMALAH_HAFS: &str = "بِسۡمِ ٱللَّهِ ٱلرَّحۡمَٰنِ ٱلرَّحِيمِ";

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

/// Build one Mode-A page.
pub fn build_page<'v>(
    page: u16,
    verses: &'v [Verse],
    chapters: &[Chapter],
    page_shaper: &Shaper<'_>,
    hafs_shaper: &Shaper<'_>,
    names_face: &ttf_parser::Face<'_>,
    last_ayah_of_surah: &BTreeMap<u16, u16>,
    next_page: Option<&'v [Verse]>,
) -> Result<PageModel> {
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

    let mut model = PageModel { page, font_id: page, lines: Vec::with_capacity(15), glyphs: Vec::new() };

    for li in 1..=LINES_PER_PAGE {
        let start = model.glyphs.len() as u16;
        if let Some(&(kind, surah)) = special.get(&li) {
            match kind {
                LineKind::SurahHeader => {
                    let gid = surah_name_glyph(names_face, surah);
                    let adv = names_face.glyph_hor_advance(ttf_parser::GlyphId(gid)).unwrap_or(0) as i32;
                    if gid != 0 {
                        model.glyphs.push(GlyphRec {
                            font_id: FONT_ID_SURAH_NAMES,
                            glyph_id: gid,
                            x_advance: clamp_i16(adv, "name advance")?,
                            x_offset: 0,
                            y_offset: 0,
                            flags: GLYPH_WORD_START,
                            ayah: NO_AYAH,
                            cluster: 0,
                        });
                    }
                    model.lines.push(LineRec {
                        kind,
                        align: LineAlign::Center,
                        surah,
                        glyph_start: start,
                        glyph_count: (gid != 0) as u16,
                        advance: if gid != 0 { adv } else { 0 },
                        font_id: FONT_ID_SURAH_NAMES,
                    });
                }
                LineKind::Basmalah => {
                    let run = hafs_run(hafs_shaper, BASMALAH_HAFS, NO_AYAH)?;
                    let adv: i32 = run.iter().map(|g| g.x_advance as i32).sum();
                    model.glyphs.extend(run);
                    model.lines.push(LineRec {
                        kind,
                        align: LineAlign::Center,
                        surah,
                        glyph_start: start,
                        glyph_count: model.glyphs.len() as u16 - start,
                        advance: adv,
                        font_id: FONT_ID_HAFS,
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

        // Shape the whole line as one RTL run so GPOS kerning between word
        // glyphs is applied exactly as a browser would.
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
        let logical: Vec<ShapedGlyph> = to_logical(page_shaper.shape_rtl(&text));
        let mut prev_word = usize::MAX;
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
        let adv: i32 = logical.iter().map(|g| g.x_advance).sum();

        // Surah-final lines are centred, not justified. Pages 1–2 (the
        // ornamental opening pages) are centred throughout, as on quran.com.
        let last = words.last().unwrap();
        let ends_surah = last.word.char_type_name == "end"
            && last_ayah_of_surah.get(&last.verse.surah()) == Some(&last.verse.verse_number);
        let centred = ends_surah || page <= 2;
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
    let hafs_shaper = Shaper::new(&hafs_bytes)?;
    let names_face = ttf_parser::Face::parse(&names_bytes, 0)?;

    let last_ayah_of_surah: BTreeMap<u16, u16> = chapters.iter().map(|c| (c.id, c.verses_count)).collect();

    let mut model = PackModel::default();
    model.fonts.push(font_rec(FONT_ID_HAFS, FontKind::Hafs, hafs_shaper.face()));
    model.fonts.push(font_rec(FONT_ID_SURAH_NAMES, FontKind::SurahNames, &names_face));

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
    let mut used_fonts: BTreeSet<u16> = [FONT_ID_HAFS, FONT_ID_SURAH_NAMES].into();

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
        let pm = build_page(page, &verses, &chapters, &page_shaper, &hafs_shaper, &names_face, &last_ayah_of_surah, next_verses.as_deref())?;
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
    fs::create_dir_all(out.join("fonts/qpc_v2"))?;
    fs::write(out.join("pack.idx"), &bytes.idx)?;
    fs::write(out.join("pages.bin"), &bytes.pages)?;
    fs::write(out.join("ayahs.bin"), &bytes.ayahs)?;
    for id in &used_fonts {
        let dest = out.join(data::pack_font_path(*id));
        if !dest.exists() {
            fs::copy(dir.font(*id), &dest)?;
        }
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
