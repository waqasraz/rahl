//! `audit`: check that a full pack shows the Quran completely and correctly.
//!
//! Complements `verify` (.notdef) and `tools/verify_hb.py` (shaping) with
//! checks those cannot see:
//!
//! 1. Mode A text: every word of all 6236 ayahs appears exactly once, in
//!    reading order, on the page and line the source data gives (the
//!    quran.com words on QUL's 1441H lines), and every line starts and ends
//!    where quran-qcf4's independent 1441H layout has it.
//! 2. Surah openings: 114 headers in order, each followed by its basmalah
//!    (all but surahs 1 and 9) and then the surah's first word.
//! 3. Mode B: every ayah present with the right surah/ayah numbers and word
//!    count, and no dotted circle (◌) from an invalid mark sequence.
//! 4. Indexes: surah and juz tables point at the page of their first word.
//! 5. Rendering, for the full and both half-page views: no glyph outside
//!    the screen, no ink of one line touching the next, and how small
//!    marks survive the 4-tone and 1-bit outputs.
//!
//! Sections 1–4 and off-screen glyphs fail the run; margin overhang, line
//! contacts and mark survival are reported with examples (crops in `<out>/`)
//! for review.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use quran_core::app::{App, Persisted, Sideways};
use quran_core::output::{ToneBands, ToneCurve};
use quran_core::{layout_page, Canvas, GlyphRasterizer, LayoutConfig};
use quran_pack::{AyahData, LineKind, PackIndex, PageData, AYAH_COUNT, FONT_ID_HAFS, GLYPH_AYAH_END, NO_AYAH, PAGE_COUNT};
use ttf_parser::{Face, GlyphId};

use crate::data::{DataDir, Verse};
use crate::verify::FontSet;

/// Collects failures and notes, printing the first few of each kind.
#[derive(Default)]
struct Report {
    fails: BTreeMap<&'static str, usize>,
    notes: BTreeMap<&'static str, usize>,
}

impl Report {
    const SHOW: usize = 8;
    fn fail(&mut self, kind: &'static str, msg: String) {
        let n = self.fails.entry(kind).or_default();
        *n += 1;
        if *n <= Self::SHOW {
            eprintln!("FAIL {kind}: {msg}");
        }
    }
    fn note(&mut self, kind: &'static str, msg: String) {
        let n = self.notes.entry(kind).or_default();
        *n += 1;
        if *n <= Self::SHOW {
            eprintln!("note {kind}: {msg}");
        }
    }
}

/// One item in Mode A reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Header(u16),
    Basmalah(u16),
    /// Global ayah index, word position, page, 1-based line.
    Word(u16, u16, u16, u8),
}

fn all_verses(dir: &DataDir) -> Result<Vec<Verse>> {
    let mut by_id: BTreeMap<u32, Verse> = BTreeMap::new();
    for p in 1..=PAGE_COUNT {
        for v in dir.load_page(p)? {
            by_id.entry(v.id).or_insert(v);
        }
    }
    let mut verses: Vec<Verse> = by_id.into_values().collect();
    dir.assign_lines(&mut verses)?;
    Ok(verses)
}

/// One Mode A line of quran-qcf4's page data, reduced to what both layouts
/// share (their word numbering differs where one splits a word).
#[derive(Debug, PartialEq, Eq)]
enum Qcf4Line {
    Header(u16),
    Basmalah,
    /// First and last verse key, whether the last item is an ayah-end
    /// marker, and how many ayah-end markers the line has.
    Ayah(String, String, bool, usize),
}

fn qcf4_lines(dir: &DataDir, page: u16) -> Result<Option<BTreeMap<u8, Qcf4Line>>> {
    let path = dir.qcf4_json(page);
    if !path.exists() {
        return Ok(None);
    }
    let v: serde_json::Value = serde_json::from_slice(&fs::read(&path)?).with_context(|| format!("parsing {}", path.display()))?;
    let mut out = BTreeMap::new();
    for line in v["lines"].as_array().context("lines")? {
        let n = line["line"].as_u64().context("line")? as u8;
        let words = line["words"].as_array().context("words")?;
        let kind = |w: &serde_json::Value| w["type"].as_str().unwrap_or("").to_string();
        let Some(first) = words.first() else { continue };
        let l = match kind(first).as_str() {
            "surah_header" => Qcf4Line::Header(first["sura"].as_u64().unwrap_or(0) as u16),
            "bismillah" => Qcf4Line::Basmalah,
            _ => {
                let ws: Vec<&serde_json::Value> = words.iter().filter(|w| matches!(kind(w).as_str(), "word" | "end")).collect();
                let key = |w: &serde_json::Value| w["verse_key"].as_str().unwrap_or("").to_string();
                let (Some(a), Some(b)) = (ws.first(), ws.last()) else { continue };
                Qcf4Line::Ayah(key(a), key(b), kind(b) == "end", ws.iter().filter(|w| kind(w) == "end").count())
            }
        };
        out.insert(n, l);
    }
    Ok(Some(out))
}

fn verse_label(verses: &[Verse], ayah: u16) -> String {
    verses.get(ayah as usize).map(|v| v.verse_key.clone()).unwrap_or_else(|| format!("#{ayah}"))
}

pub fn run(data_root: &Path, pack_dir: &Path, out: &Path, onebit_threshold: u8) -> Result<()> {
    let dir = DataDir::new(data_root);
    let chapters = dir.load_chapters()?;
    let verses = all_verses(&dir)?;
    let idx_bytes = fs::read(pack_dir.join("pack.idx")).with_context(|| format!("reading {}/pack.idx", pack_dir.display()))?;
    let pages_bin = fs::read(pack_dir.join("pages.bin"))?;
    let ayahs_bin = fs::read(pack_dir.join("ayahs.bin"))?;
    let idx = PackIndex::parse(&idx_bytes)?;
    let mut font_bytes = BTreeMap::new();
    for f in idx.fonts() {
        font_bytes.insert(f.id, fs::read(pack_dir.join(&f.path)).with_context(|| format!("font {}", f.path))?);
    }
    let mut fonts = FontSet { faces: Default::default() };
    for (id, b) in &font_bytes {
        fonts.faces.insert(*id, Face::parse(b, 0)?);
    }
    fs::create_dir_all(out)?;
    let mut r = Report::default();

    let page_data = |p: u16| -> Option<PageData<'_>> {
        let loc = idx.page_loc(p).ok().filter(|l| l.len > 0)?;
        PageData::parse(&pages_bin[loc.offset as usize..(loc.offset + loc.len) as usize]).ok()
    };

    // ---- 1 & 2: Mode A reading order -------------------------------------
    if verses.len() != AYAH_COUNT as usize {
        r.fail("source", format!("{} ayahs in source data, expected {AYAH_COUNT}", verses.len()));
    }
    let mut expected: Vec<Item> = Vec::new();
    for v in &verses {
        if v.verse_number == 1 {
            let s = v.surah();
            expected.push(Item::Header(s));
            if chapters.iter().any(|c| c.id == s && c.bismillah_pre) {
                expected.push(Item::Basmalah(s));
            }
        }
        let mut ws: Vec<_> = v.words.iter().collect();
        ws.sort_by_key(|w| w.position);
        for w in ws {
            expected.push(Item::Word(v.ayah_index(), w.position, w.page_number, w.line_number));
        }
    }
    let mut actual: Vec<Item> = Vec::new();
    for p in 1..=PAGE_COUNT {
        let Some(pd) = page_data(p) else {
            r.fail("pages", format!("page {p} missing from pack"));
            continue;
        };
        for li in 0..pd.line_count() {
            let line = pd.line(li)?;
            match line.kind {
                LineKind::SurahHeader => {
                    // سورة + the surah's name.
                    let gs: Vec<_> = pd.line_glyphs(&line).collect();
                    if gs.len() != 2 || gs.iter().any(|g| g.glyph_id == 0) {
                        r.fail("headers", format!("page {p} line {}: surah {} name glyphs missing", li + 1, line.surah));
                    }
                    actual.push(Item::Header(line.surah));
                }
                LineKind::Basmalah => actual.push(Item::Basmalah(line.surah)),
                LineKind::Ayah => {
                    for g in pd.line_glyphs(&line).filter(|g| g.is_word_start()) {
                        if g.ayah == NO_AYAH {
                            r.fail("text", format!("page {p} line {}: word without ayah", li + 1));
                            continue;
                        }
                        actual.push(Item::Word(g.ayah, g.cluster, p, li + 1));
                    }
                }
                LineKind::Empty => {}
            }
        }
    }
    let describe = |it: &Item| match *it {
        Item::Header(s) => format!("surah {s} header"),
        Item::Basmalah(s) => format!("surah {s} basmalah"),
        Item::Word(a, pos, p, l) => format!("{} word {pos} (page {p} line {l})", verse_label(&verses, a)),
    };
    let n = expected.len().max(actual.len());
    for i in 0..n {
        match (expected.get(i), actual.get(i)) {
            (Some(e), Some(a)) if e == a => {}
            (e, a) => {
                r.fail(
                    "order",
                    format!(
                        "item {i}: expected {}, pack has {}",
                        e.map(describe).unwrap_or("nothing".into()),
                        a.map(describe).unwrap_or("nothing".into())
                    ),
                );
                // One divergence usually shifts everything after it.
                if r.fails["order"] >= Report::SHOW {
                    break;
                }
            }
        }
    }
    let words = expected.iter().filter(|i| matches!(i, Item::Word(..))).count();
    let headers = actual.iter().filter(|i| matches!(i, Item::Header(..))).count();
    let basmalahs = actual.iter().filter(|i| matches!(i, Item::Basmalah(..))).count();
    eprintln!("mode A: {words} words + {headers} headers + {basmalahs} basmalahs compared in reading order");

    // ---- 1b: every line's glyphs vs QUL (KFGQPC V4, 1441H print) ---------
    // The build puts words on QUL's lines; this checks the pack holds them
    // glyph for glyph. QUL's word numbering differs in places (it splits a
    // few words that quran.com keeps whole), so compare glyph sequences.
    let mut qul_lines = 0;
    for p in 1..=PAGE_COUNT {
        let Some(pd) = page_data(p) else { continue };
        let Some(qul) = dir.load_qul_lines(p)? else {
            r.fail("qul-missing", format!("page {p}: no QUL layout cached; run `quran-build fetch`"));
            continue;
        };
        let face = fonts.faces.get(&p).context("page font")?;
        let companion = fonts.faces.get(&quran_pack::companion_font_id(p));
        // What a QUL glyph code should become: the page font's glyph, or the
        // companion font's (see `build::companion_glyphs`).
        let expect = |c: char| -> Vec<(u16, u16)> {
            if let Some(g) = face.glyph_index(c) {
                return vec![(p, g.0)];
            }
            match companion.and_then(|f| crate::build::companion_glyphs(f, c)) {
                Some((_, gs)) => gs.into_iter().map(|g| (quran_pack::companion_font_id(p), g)).collect(),
                None => vec![(p, 0)],
            }
        };
        for li in 0..pd.line_count() {
            let line = pd.line(li)?;
            if line.kind != LineKind::Ayah {
                continue;
            }
            let ours: Vec<(u16, u16)> = pd.line_glyphs(&line).map(|g| (g.font_id, g.glyph_id)).collect();
            let theirs: Vec<(u16, u16)> = qul.get(&(li + 1)).map(|codes| codes.chars().flat_map(expect).collect()).unwrap_or_default();
            if ours == theirs {
                qul_lines += 1;
            } else {
                r.fail("qul-line", format!("page {p} line {}: {} glyphs, QUL has {} (first difference at {})", li + 1, ours.len(), theirs.len(), ours.iter().zip(&theirs).take_while(|(a, b)| a == b).count()));
            }
        }
        // Lines QUL has text on that we leave empty or use for headers.
        for (&l, codes) in &qul {
            let kind = pd.line(l.saturating_sub(1)).map(|x| x.kind).ok();
            if !codes.is_empty() && kind != Some(LineKind::Ayah) {
                r.fail("qul-line", format!("page {p} line {l}: QUL has words, pack line is {kind:?}"));
            }
        }
    }
    eprintln!("QUL 1441H layout: {qul_lines} lines match glyph for glyph");

    // ---- 1c: every line vs quran-qcf4 (an independent 1441H layout) ------
    let key = |ayah: u16| verses.get(ayah as usize).map(|v| v.verse_key.clone()).unwrap_or_default();
    let mut qcf4_match = 0;
    for p in 1..=PAGE_COUNT {
        let Some(pd) = page_data(p) else { continue };
        let Some(theirs) = qcf4_lines(&dir, p)? else {
            r.fail("qcf4-missing", format!("page {p}: no quran-qcf4 data cached; run `quran-build fetch`"));
            continue;
        };
        for li in 0..pd.line_count() {
            let line = pd.line(li)?;
            let ours = match line.kind {
                LineKind::Empty => None,
                LineKind::SurahHeader => Some(Qcf4Line::Header(line.surah)),
                LineKind::Basmalah => Some(Qcf4Line::Basmalah),
                LineKind::Ayah => {
                    let words: Vec<_> = pd.line_glyphs(&line).filter(|g| g.is_word_start()).collect();
                    match (words.first(), words.last()) {
                        (Some(a), Some(b)) => Some(Qcf4Line::Ayah(key(a.ayah), key(b.ayah), b.flags & GLYPH_AYAH_END != 0, words.iter().filter(|g| g.flags & GLYPH_AYAH_END != 0).count())),
                        _ => None,
                    }
                }
            };
            let theirs = theirs.get(&(li + 1));
            if ours.as_ref() == theirs {
                qcf4_match += ours.is_some() as usize;
            } else {
                r.fail("qcf4-line", format!("page {p} line {}: pack {ours:?}, quran-qcf4 {theirs:?}", li + 1));
            }
        }
    }
    eprintln!("quran-qcf4 1441H layout: {qcf4_match} lines agree");

    // ---- 3: Mode B -------------------------------------------------------
    let hafs = fonts.faces.get(&FONT_ID_HAFS).context("HAFS font")?;
    let dotted = hafs.glyph_index('\u{25CC}').map(|g| g.0);
    let check_dotted = |r: &mut Report, gid: u16, what: String| {
        if gid == 0 {
            r.fail("notdef", what);
        } else if Some(gid) == dotted {
            r.fail("dotted-circle", what);
        }
    };
    if idx.ayah_count() != AYAH_COUNT {
        r.fail("mode-b", format!("{} ayahs in pack", idx.ayah_count()));
    }
    for (i, v) in verses.iter().enumerate().take(idx.ayah_count() as usize) {
        let ai = idx.ayah_idx(i as u16)?;
        if ai.loc.len == 0 {
            r.fail("mode-b", format!("{} missing", v.verse_key));
            continue;
        }
        if ai.surah as u16 != v.surah() || ai.ayah != v.verse_number {
            r.fail("mode-b", format!("{} stored as {}:{}", v.verse_key, ai.surah, ai.ayah));
        }
        let ad = AyahData::parse(&ayahs_bin[ai.loc.offset as usize..(ai.loc.offset + ai.loc.len) as usize])?;
        let starts = ad.glyphs().filter(|g| g.is_word_start()).count();
        // Text is "word word … word\u{a0}number": the number is glued to the last word.
        let tokens = v.text_qpc_hafs.split(' ').filter(|t| !t.is_empty()).count();
        if starts != tokens {
            r.fail("mode-b", format!("{}: {starts} words shaped, text has {tokens}", v.verse_key));
        }
        for g in ad.glyphs() {
            check_dotted(&mut r, g.glyph_id, format!("{} cluster {}", v.verse_key, g.cluster));
        }
    }
    for p in 1..=PAGE_COUNT {
        let Some(pd) = page_data(p) else { continue };
        for line in pd.lines().filter(|l| l.kind == LineKind::Basmalah) {
            for g in pd.line_glyphs(&line) {
                if g.font_id == FONT_ID_HAFS {
                    check_dotted(&mut r, g.glyph_id, format!("page {p} basmalah"));
                } else if g.glyph_id == 0 {
                    r.fail("notdef", format!("page {p} basmalah"));
                }
            }
        }
    }

    // ---- 4: surah and juz tables ----------------------------------------
    let first_word_page = |ayah: u16| verses.get(ayah as usize).and_then(|v| v.words.iter().find(|w| w.position == 1)).map(|w| w.page_number);
    for s in 1..=quran_pack::SURAH_COUNT {
        let rec = idx.surah(s)?;
        if Some(rec.first_page) != first_word_page(rec.first_ayah) {
            r.fail("index", format!("surah {s}: first_page {} but its first word is on {:?}", rec.first_page, first_word_page(rec.first_ayah)));
        }
        if rec.name_glyph == 0 {
            r.fail("index", format!("surah {s}: no name glyph"));
        }
    }
    for j in 1..=quran_pack::JUZ_COUNT {
        let rec = idx.juz(j)?;
        if Some(rec.first_page) != first_word_page(rec.first_ayah) {
            r.fail("index", format!("juz {j}: first_page {} but its first word is on {:?}", rec.first_page, first_word_page(rec.first_ayah)));
        }
    }

    // ---- 5: rendering ------------------------------------------------------
    // The X4 sideways view shows a page in thirds of five lines, laid out
    // as the device does it (the app folds the bezel insets, turned with the
    // device, into the margins), in both directions.
    let side = |turn: Sideways, third: u8| {
        let mut app = App::new(Persisted::from_text("ink=normal\n"));
        app.cfg = LayoutConfig::x4_full();
        app.caps.sideways = true;
        app.state.settings.sideways = turn;
        app.state.settings.third = third;
        app.layout_config()
    };
    let views = [
        ("full", LayoutConfig::x4_full()),
        ("top", LayoutConfig::x4_half(true)),
        ("bottom", LayoutConfig::x4_half(false)),
        ("left 1-5", side(Sideways::Left, 0)),
        ("left 6-10", side(Sideways::Left, 1)),
        ("left 11-15", side(Sideways::Left, 2)),
        ("right 1-5", side(Sideways::Right, 0)),
        ("right 6-10", side(Sideways::Right, 1)),
        ("right 11-15", side(Sideways::Right, 2)),
    ];
    let linear = ToneCurve { gamma: 1.0, contrast: 1.0, dark: false };
    let tone_lut = ToneBands::default().lut(&linear);
    let onebit_curve = ToneCurve::default();
    let onebit_lut = onebit_curve.lut();
    let mut raster = GlyphRasterizer::new();
    let mut stats = MarkStats::default();
    let mut overhang = (0.0f32, String::new());
    let mut crops: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (vname, cfg) in &views {
        let (w, h) = (cfg.width as usize, cfg.height as usize);
        let mut page = Canvas::new(w, h);
        let mut lines: Vec<Canvas> = (0..cfg.line_count).map(|_| Canvas::new(w, h)).collect();
        let col = (cfg.margin_left as f32 - 1.0, (cfg.width - cfg.margin_right) as f32 + 1.0);
        for p in 1..=PAGE_COUNT {
            let Some(pd) = page_data(p) else { continue };
            let layout = layout_page(&pd, &fonts, cfg).map_err(|e| anyhow::anyhow!("page {p} layout: {e:?}"))?;
            page.clear();
            lines.iter_mut().for_each(Canvas::clear);
            for g in &layout.glyphs {
                let face = fonts.faces.get(&g.font_id).context("font")?;
                if let Some(bb) = face.glyph_bounding_box(GlyphId(g.glyph_id)) {
                    let x0 = g.x + bb.x_min as f32 * g.scale;
                    let x1 = g.x + bb.x_max as f32 * g.scale;
                    let y0 = g.y - bb.y_max as f32 * g.scale;
                    let y1 = g.y - bb.y_min as f32 * g.scale;
                    if x0 < 0.0 || x1 > w as f32 || y0 < 0.0 || y1 > h as f32 {
                        r.fail("off-screen", format!("{vname} page {p} line {}: glyph spans x {x0:.0}..{x1:.0}, y {y0:.0}..{y1:.0}", g.line + 1));
                    } else if x0 < col.0 || x1 > col.1 {
                        let (side, by) = if x0 < col.0 { ("left", col.0 + 1.0 - x0) } else { ("right", x1 - col.1 + 1.0) };
                        r.note("into-margin", format!("{vname} page {p} line {}: ink {by:.1} px into the {side} margin", g.line + 1));
                        if by > overhang.0 {
                            overhang = (by, format!("{vname} page {p} line {}, {side}, font {} glyph {}", g.line + 1, g.font_id, g.glyph_id));
                        }
                    }
                }
                // At the glyph's own ink (the chrome is lighter), as the device draws it.
                raster.draw_ink(&mut page, face, GlyphId(g.glyph_id), g.scale, g.x, g.y, g.ink);
                let slot = (g.line - cfg.first_line) as usize;
                raster.draw_ink(&mut lines[slot], face, GlyphId(g.glyph_id), g.scale, g.x, g.y, g.ink);
            }
            // Ink of adjacent lines touching (both ≥ 25 % coverage on one pixel).
            for i in 1..lines.len() {
                let (a, b) = (&lines[i - 1].data, &lines[i].data);
                let touching = a.iter().zip(b).filter(|(x, y)| **x >= 64 && **y >= 64).count();
                if touching > 0 {
                    r.note("line-contact", format!("{vname} page {p}: lines {} and {} touch ({touching} px)", cfg.first_line as usize + i, cfg.first_line as usize + i + 1));
                }
            }
            if *vname == "full" {
                stats.page(&page, &tone_lut, &onebit_lut, onebit_threshold, |kind, bbox| {
                    let n = crops.entry(kind).or_default();
                    if *n < 8 {
                        *n += 1;
                        let _ = save_crop(&page, bbox, &out.join(format!("{kind}_p{p:03}_{}x{}.png", bbox.0, bbox.1)));
                    }
                    r.note(kind, format!("page {p} at ({}, {}) size {}×{}", bbox.0, bbox.1, bbox.2 - bbox.0 + 1, bbox.3 - bbox.1 + 1));
                });
            }
        }
    }
    eprintln!("largest overhang into a side margin: {:.1} px ({})", overhang.0, overhang.1);
    eprintln!(
        "marks (full view): {} ink shapes; 4-tone: {} only light gray; 1-bit: {} vanish, {} break apart",
        stats.shapes, stats.x4_faint, stats.onebit_lost, stats.onebit_split
    );

    eprintln!("audit summary:");
    for (k, n) in &r.notes {
        eprintln!("  note {k}: {n}");
    }
    for (k, n) in &r.fails {
        eprintln!("  FAIL {k}: {n}");
    }
    anyhow::ensure!(r.fails.is_empty(), "audit failed ({} problems)", r.fails.values().sum::<usize>());
    eprintln!("audit: OK");
    Ok(())
}

/// Connected ink shapes (letters, dots, harakat) and how they survive output.
#[derive(Default)]
struct MarkStats {
    shapes: usize,
    x4_faint: usize,
    onebit_lost: usize,
    onebit_split: usize,
}

impl MarkStats {
    /// A shape is an 8-connected region of coverage ≥ 32 whose darkest pixel
    /// is ≥ 96 (clearly visible in the 16-gray reference). `report` gets
    /// (kind, (x0, y0, x1, y1)).
    fn page(&mut self, c: &Canvas, tone: &[u8; 256], ink: &[u8; 256], threshold: u8, mut report: impl FnMut(&'static str, (usize, usize, usize, usize))) {
        let (w, h) = (c.width, c.height);
        let mut label = vec![0u32; w * h];
        let mut next = 0u32;
        let mut stack = Vec::new();
        let mut px = Vec::new();
        for start in 0..w * h {
            if c.data[start] < 32 || label[start] != 0 {
                continue;
            }
            next += 1;
            px.clear();
            stack.push(start);
            label[start] = next;
            while let Some(i) = stack.pop() {
                px.push(i);
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let (nx, ny) = (x + dx, y + dy);
                        if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                            continue;
                        }
                        let j = ny as usize * w + nx as usize;
                        if c.data[j] >= 32 && label[j] == 0 {
                            label[j] = next;
                            stack.push(j);
                        }
                    }
                }
            }
            if px.iter().map(|&i| c.data[i]).max().unwrap_or(0) < 96 {
                continue;
            }
            self.shapes += 1;
            let bbox = px.iter().fold((w, h, 0, 0), |b, &i| (b.0.min(i % w), b.1.min(i / w), b.2.max(i % w), b.3.max(i / w)));
            if px.iter().all(|&i| tone[c.data[i] as usize] <= 1) {
                self.x4_faint += 1;
                report("x4-faint", bbox);
            }
            let kept: Vec<usize> = px.iter().copied().filter(|&i| ink[c.data[i] as usize] >= threshold).collect();
            if kept.is_empty() {
                self.onebit_lost += 1;
                report("1bit-lost", bbox);
            } else if pieces(&kept, w) > 1 {
                self.onebit_split += 1;
                report("1bit-split", bbox);
            }
        }
    }
}

/// Number of 8-connected pieces among `pixels` (indices into a `w`-wide image).
fn pieces(pixels: &[usize], w: usize) -> usize {
    let set: std::collections::HashSet<usize> = pixels.iter().copied().collect();
    let mut seen = std::collections::HashSet::new();
    let mut n = 0;
    for &p in pixels {
        if !seen.insert(p) {
            continue;
        }
        n += 1;
        let mut stack = vec![p];
        while let Some(i) = stack.pop() {
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if set.contains(&j) && seen.insert(j) {
                        stack.push(j);
                    }
                }
            }
        }
    }
    n
}

/// Save a 6× crop around `bbox` (16-gray) for review.
fn save_crop(c: &Canvas, bbox: (usize, usize, usize, usize), path: &Path) -> Result<()> {
    let pad = 12;
    let x0 = bbox.0.saturating_sub(pad);
    let y0 = bbox.1.saturating_sub(pad);
    let x1 = (bbox.2 + pad).min(c.width - 1);
    let y1 = (bbox.3 + pad).min(c.height - 1);
    let k = 6;
    let (cw, ch) = ((x1 - x0 + 1) * k, (y1 - y0 + 1) * k);
    let mut img = image::GrayImage::new(cw as u32, ch as u32);
    for y in 0..ch {
        for x in 0..cw {
            let v = c.get(x0 + x / k, y0 + y / k);
            img.put_pixel(x as u32, y as u32, image::Luma([255 - v]));
        }
    }
    img.save(path)?;
    Ok(())
}
