//! `quran-build hadith`: sleep-screen cards from Sahih al-Bukhari.
//!
//! Downloads the Arabic text and the English translation (fawazahmed0's
//! hadith-api mirror of sunnah.com) and the Amiri typeface (SIL OFL), shapes
//! every hadith word by word with rustybuzz, breaks lines, justifies, and
//! writes `hadith.bin` next to the Quran pack. Only hadiths that fit on one
//! screen in both languages are kept.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use quran_core::hadith::{Cards, Writer, FONT_ID_BASE};
use quran_core::output::{to_gray, ToneCurve};
use quran_core::fonts::Glyphs;
use quran_core::{Canvas, FontSource, GlyphCache};
use ttf_parser::Face;

use crate::fetch;
use crate::shape::{ShapedGlyph, Shaper};

const ARA_URL: &str = "https://cdn.jsdelivr.net/gh/fawazahmed0/hadith-api@1/editions/ara-bukhari.json";
const ENG_URL: &str = "https://cdn.jsdelivr.net/gh/fawazahmed0/hadith-api@1/editions/eng-bukhari.json";
const FONT_URL: &str = "https://github.com/google/fonts/raw/main/ofl/amiri/Amiri-Regular.ttf";
const LICENSE_URL: &str = "https://github.com/google/fonts/raw/main/ofl/amiri/OFL.txt";
/// Path of the font inside the pack directory (what the device loads).
const FONT_PACK_PATH: &str = "hadith/Amiri-Regular.ttf";

#[derive(serde::Deserialize)]
struct Edition {
    metadata: Metadata,
    hadiths: Vec<Hadith>,
}

#[derive(serde::Deserialize)]
struct Metadata {
    #[serde(default)]
    sections: BTreeMap<String, String>,
}

#[derive(serde::Deserialize)]
struct Hadith {
    hadithnumber: serde_json::Value,
    text: String,
    #[serde(default)]
    reference: Option<Reference>,
}

#[derive(serde::Deserialize, Clone, Copy)]
struct Reference {
    book: u32,
    #[allow(dead_code)]
    hadith: u32,
}

/// Page geometry in pixels / ems.
#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    pub width: u16,
    pub height: u16,
    pub margin: f32,
    pub header_em: f32,
    pub ar_em: f32,
    /// Baseline-to-baseline distance as a multiple of the em.
    pub ar_lead: f32,
    pub en_em: f32,
    pub en_lead: f32,
    pub foot_em: f32,
}

impl Geometry {
    pub fn kobo_mini() -> Self {
        Geometry { width: 600, height: 800, margin: 36.0, header_em: 14.0, ar_em: 29.0, ar_lead: 1.85, en_em: 18.5, en_lead: 1.45, foot_em: 13.5 }
    }

    /// The Kobo geometry scaled to another panel width (the X4 family is
    /// 480×800): margins and type sizes follow the width, leading stays.
    pub fn for_size(width: u16, height: u16) -> Self {
        let base = Self::kobo_mini();
        let s = width as f32 / base.width as f32;
        Geometry {
            width,
            height,
            margin: (base.margin * s).round(),
            header_em: (base.header_em * s * 2.0).round() / 2.0,
            ar_em: (base.ar_em * s * 2.0).round() / 2.0,
            ar_lead: base.ar_lead,
            en_em: (base.en_em * s * 2.0).round() / 2.0,
            en_lead: base.en_lead,
            foot_em: (base.foot_em * s * 2.0).round() / 2.0,
        }
    }

    /// File name next to the pack: `hadith.bin` for the original 600×800
    /// cards, `hadith_WxH.bin` for any other panel, so one pack directory
    /// can carry cards for several devices.
    pub fn file_name(&self) -> String {
        if self.width == 600 && self.height == 800 {
            "hadith.bin".to_string()
        } else {
            format!("hadith_{}x{}.bin", self.width, self.height)
        }
    }
}

/// One shaped word: glyphs positioned from the word's left edge.
struct Word {
    /// (glyph id, x from word start, dy) — all in px.
    glyphs: Vec<(u16, f32, i16)>,
    width: f32,
    has_notdef: bool,
}

struct Typesetter<'a> {
    shaper: Shaper<'a>,
    face: Face<'a>,
}

impl<'a> Typesetter<'a> {
    fn new(font: &'a [u8]) -> Result<Self> {
        Ok(Typesetter { shaper: Shaper::new(font)?, face: Face::parse(font, 0).context("ttf-parser could not parse font")? })
    }

    fn scale(&self, em_px: f32) -> f32 {
        em_px / self.face.units_per_em() as f32
    }

    fn space(&self, em_px: f32) -> f32 {
        self.face
            .glyph_index(' ')
            .and_then(|g| self.face.glyph_hor_advance(g))
            .map(|a| a as f32 * self.scale(em_px))
            .unwrap_or(em_px * 0.25)
    }

    fn word_from(&self, shaped: &[ShapedGlyph], em_px: f32, tracking: f32) -> Word {
        let s = self.scale(em_px);
        let mut glyphs = Vec::with_capacity(shaped.len());
        let mut pen = 0.0f32;
        let mut has_notdef = false;
        for g in shaped {
            if g.glyph_id == 0 {
                has_notdef = true;
            }
            glyphs.push((g.glyph_id as u16, pen + g.x_offset as f32 * s, (-(g.y_offset as f32) * s).round() as i16));
            pen += g.x_advance as f32 * s + tracking;
        }
        Word { glyphs, width: (pen - tracking).max(0.0), has_notdef }
    }

    fn word_rtl(&self, text: &str, em_px: f32) -> Word {
        self.word_from(&self.shaper.shape_rtl(text), em_px, 0.0)
    }

    fn word_ltr(&self, text: &str, em_px: f32, tracking: f32) -> Word {
        self.word_from(&self.shaper.shape_ltr(text), em_px, tracking)
    }
}

/// Greedy line breaking over word widths. `None` when a word is wider than
/// the measure.
fn break_lines(words: &[Word], avail: f32, space: f32) -> Option<Vec<Vec<usize>>> {
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut cur_w = 0.0f32;
    for (i, w) in words.iter().enumerate() {
        if w.width > avail {
            return None;
        }
        let add = if cur.is_empty() { w.width } else { space + w.width };
        if !cur.is_empty() && cur_w + add > avail {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0.0;
        }
        cur_w += if cur.is_empty() { w.width } else { space + w.width };
        cur.push(i);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    Some(lines)
}

/// Place broken lines between `x0` and `x1`, justified except for the last
/// line (and lines whose gaps would grow past 1.5 spaces). Returns, per
/// line, glyphs as (glyph id, absolute x, dy).
fn place(words: &[Word], lines: &[Vec<usize>], rtl: bool, x0: f32, x1: f32, space: f32) -> Vec<Vec<(u16, f32, i16)>> {
    let mut out = Vec::with_capacity(lines.len());
    for (li, line) in lines.iter().enumerate() {
        let total: f32 = line.iter().map(|&i| words[i].width).sum();
        let gaps = line.len().saturating_sub(1) as f32;
        let last = li + 1 == lines.len();
        let mut extra = if last || gaps == 0.0 { 0.0 } else { ((x1 - x0) - total - gaps * space) / gaps };
        if extra > 1.5 * space || extra < 0.0 {
            extra = 0.0;
        }
        let mut glyphs = Vec::new();
        let step = space + extra;
        if rtl {
            let mut pen = x1;
            for &i in line {
                pen -= words[i].width;
                glyphs.extend(words[i].glyphs.iter().map(|&(g, x, dy)| (g, pen + x, dy)));
                pen -= step;
            }
        } else {
            let mut pen = x0;
            for &i in line {
                glyphs.extend(words[i].glyphs.iter().map(|&(g, x, dy)| (g, pen + x, dy)));
                pen += words[i].width + step;
            }
        }
        out.push(glyphs);
    }
    out
}

/// Strip control/junk characters and collapse whitespace.
fn clean(text: &str) -> String {
    let mut s = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fffc}' | '\u{fffd}' | '\u{feff}' => {}
            c if c.is_whitespace() => s.push(' '),
            c => s.push(c),
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The English texts in the hadith-api mirror lose their last characters:
/// the final full stop and, when the hadith ends inside a quotation, the
/// closing quote mark (7456 of 7580 Bukhari texts end without punctuation
/// and 4337 have an odd number of `"`); the narrator line also lacks the
/// space after the colon (`Narrated \`Aisha:Allah's Messenger`). Put them
/// back so the card does not read as cut off.
fn repair_english(text: &str) -> String {
    let mut s = String::with_capacity(text.len() + 3);
    let mut fixed_colon = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        s.push(c);
        if c == ':' && !fixed_colon {
            fixed_colon = true;
            if let Some(&n) = chars.peek() {
                if n.is_alphabetic() || matches!(n, '`' | '\'' | '"' | '(') {
                    s.push(' ');
                }
            }
        }
    }
    if s.is_empty() {
        return s;
    }
    let unbalanced = s.matches('"').count() % 2 == 1;
    // A balanced closing quote with no stop before it is also an ending
    // the mirror ate; put the stop inside the quotation.
    let ends_quote = !unbalanced && s.ends_with('"');
    if ends_quote {
        s.pop();
    }
    if !s.ends_with(['.', '?', '!']) {
        s.push('.');
    }
    if unbalanced || ends_quote {
        s.push('"');
    }
    s
}

const CLOSING: &[char] = &['،', '؛', ':', '.', '؟', '!', '»', ')', ']', '}', ',', ';', '?'];
const OPENING: &[char] = &['«', '(', '[', '{'];

/// Split into words, attaching free-standing punctuation to its neighbour
/// (the source text puts spaces around commas and quotes). A lone tatweel
/// is the source's dash.
fn tokens_arabic(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut attach_next: Option<String> = None;
    let mut quote_open = false;
    for tok in text.split(' ') {
        let tok = if tok == "ـ" { "–" } else { tok };
        let only = |set: &[char]| tok.chars().all(|c| set.contains(&c));
        let is_quote = tok == "\"";
        if is_quote {
            quote_open = !quote_open;
            if quote_open {
                attach_next = Some(format!("{}{}", attach_next.take().unwrap_or_default(), tok));
                continue;
            }
        }
        if !tok.is_empty() && (only(CLOSING) || (is_quote && !quote_open)) {
            if let Some(prev) = out.last_mut() {
                prev.push_str(tok);
                continue;
            }
        }
        if !tok.is_empty() && only(OPENING) {
            attach_next = Some(format!("{}{}", attach_next.take().unwrap_or_default(), tok));
            continue;
        }
        let mut w = attach_next.take().unwrap_or_default();
        w.push_str(tok);
        if !w.is_empty() {
            out.push(w);
        }
    }
    if let Some(rest) = attach_next {
        out.push(rest);
    }
    out
}

fn fmt_number(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_u64() {
                i.to_string()
            } else {
                let f = n.as_f64().unwrap_or(0.0);
                let s = format!("{f}");
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        }
        serde_json::Value::String(s) => s.clone(),
        _ => "?".into(),
    }
}

fn number_u32(v: &serde_json::Value) -> u32 {
    v.as_f64().map(|f| f.max(0.0) as u32).unwrap_or(0)
}

struct OneFont<'a> {
    id: u16,
    face: Face<'a>,
}

impl FontSource for OneFont<'_> {
    fn face(&self, font_id: u16) -> Option<&dyn Glyphs> {
        (font_id == self.id).then_some(&self.face as &dyn Glyphs)
    }
}

pub fn run(data_root: &Path, out: &Path, previews: Option<&Path>, max_cards: usize, width: u16, height: u16) -> Result<()> {
    let agent = fetch::agent();
    let hdir = data_root.join("hadith");
    let fdir = data_root.join("fonts");
    for (url, dest, what) in [
        (ARA_URL, hdir.join("ara-bukhari.json"), "Arabic Bukhari"),
        (ENG_URL, hdir.join("eng-bukhari.json"), "English Bukhari"),
        (FONT_URL, fdir.join("Amiri-Regular.ttf"), "Amiri font"),
        (LICENSE_URL, fdir.join("Amiri-OFL.txt"), "Amiri license"),
    ] {
        if fetch::download_if_missing(&agent, url, &dest, what)? {
            println!("downloaded {what}");
        }
    }
    let ara: Edition = serde_json::from_slice(&fs::read(hdir.join("ara-bukhari.json"))?).context("ara-bukhari.json")?;
    let eng: Edition = serde_json::from_slice(&fs::read(hdir.join("eng-bukhari.json"))?).context("eng-bukhari.json")?;
    if ara.hadiths.len() != eng.hadiths.len() {
        bail!("editions differ in length: {} vs {}", ara.hadiths.len(), eng.hadiths.len());
    }
    let font = fs::read(fdir.join("Amiri-Regular.ttf"))?;
    let ts = Typesetter::new(&font)?;

    let g = Geometry::for_size(width, height);
    let file_name = g.file_name();
    let (w, h) = (g.width as f32, g.height as f32);
    let (x0, x1) = (g.margin, w - g.margin);
    let avail = x1 - x0;
    let header_base = g.margin + g.header_em * 1.1;
    let rule_y = header_base + 13.0;
    let footer_rule_y = h - g.margin - 30.0;
    let footer_base = footer_rule_y + 24.0;
    let content_top = rule_y + 18.0;
    let content_bottom = footer_rule_y - 16.0;

    let mut writer = Writer::new(g.width, g.height);
    writer.add_font(FONT_ID_BASE, ts.face.units_per_em(), FONT_PACK_PATH);

    let header_words: Vec<Word> = "SAHIH AL-BUKHARI".split(' ').map(|t| ts.word_ltr(t, g.header_em, g.header_em * 0.12)).collect();
    let header_space = ts.space(g.header_em) * 1.6;
    let header_w: f32 = header_words.iter().map(|w| w.width).sum::<f32>() + header_space * (header_words.len() - 1) as f32;

    let ar_space = ts.space(g.ar_em);
    let en_space = ts.space(g.en_em);
    let mut kept = 0usize;
    let mut skipped_fit = 0usize;
    let mut skipped_notdef = 0usize;
    let mut skipped_empty = 0usize;
    let total = ara.hadiths.len();
    for (a, e) in ara.hadiths.iter().zip(&eng.hadiths) {
        if max_cards > 0 && kept >= max_cards {
            break;
        }
        let ar_text = clean(&a.text);
        let en_text = repair_english(&clean(&e.text));
        if ar_text.is_empty() || en_text.is_empty() {
            skipped_empty += 1;
            continue;
        }
        let ar_words: Vec<Word> = tokens_arabic(&ar_text).iter().map(|t| ts.word_rtl(t, g.ar_em)).collect();
        let en_words: Vec<Word> = en_text.split(' ').map(|t| ts.word_ltr(t, g.en_em, 0.0)).collect();
        if ar_words.iter().chain(&en_words).any(|w| w.has_notdef) {
            skipped_notdef += 1;
            continue;
        }
        let (Some(ar_lines), Some(en_lines)) = (break_lines(&ar_words, avail, ar_space), break_lines(&en_words, avail, en_space)) else {
            skipped_fit += 1;
            continue;
        };
        // Vertical fit check.
        let ar_first = content_top + g.ar_em * 0.95;
        let ar_last = ar_first + (ar_lines.len() as f32 - 1.0) * g.ar_em * g.ar_lead;
        let sep_y = ar_last + g.ar_em * 0.55 + 14.0;
        let en_first = sep_y + 16.0 + g.en_em * 0.95;
        let en_last = en_first + (en_lines.len() as f32 - 1.0) * g.en_em * g.en_lead;
        if en_last + g.en_em * 0.3 > content_bottom {
            skipped_fit += 1;
            continue;
        }
        // Vertically centre the block in the content area.
        let slack = content_bottom - (en_last + g.en_em * 0.3);
        let shift = (slack * 0.35).floor();

        let number = fmt_number(&a.hadithnumber);
        let book = e.reference.or(a.reference).map(|r| r.book);
        let section = book.and_then(|b| eng.metadata.sections.get(&b.to_string())).cloned().unwrap_or_default();
        let mut footer = match book {
            Some(b) if !section.is_empty() => format!("Hadith {number}  ·  Book {b}: {section}"),
            Some(b) => format!("Hadith {number}  ·  Book {b}"),
            None => format!("Hadith {number}"),
        };
        let mut footer_words: Vec<Word> = footer.split(' ').filter(|t| !t.is_empty()).map(|t| ts.word_ltr(t, g.foot_em, 0.0)).collect();
        let foot_space = ts.space(g.foot_em);
        let footer_w = |ws: &[Word]| ws.iter().map(|w| w.width).sum::<f32>() + foot_space * ws.len().saturating_sub(1) as f32;
        while footer_w(&footer_words) > avail && footer.contains(':') {
            // Too long: drop the section name.
            footer = footer.split(':').next().unwrap().to_string();
            footer_words = footer.split(' ').filter(|t| !t.is_empty()).map(|t| ts.word_ltr(t, g.foot_em, 0.0)).collect();
        }
        if footer_words.iter().any(|w| w.has_notdef) {
            skipped_notdef += 1;
            continue;
        }

        writer.begin_card(number_u32(&a.hadithnumber));
        // Header.
        let hx = (w - header_w) / 2.0;
        let lines = place(&header_words, &[(0..header_words.len()).collect()], false, hx, hx + header_w, header_space);
        writer.line(FONT_ID_BASE, g.header_em, header_base as i16, hx as i16, (hx + header_w) as i16, &lines[0]);
        writer.rule(rule_y as i16, x0 as i16, x1 as i16, 1);
        // Arabic, right-aligned and justified.
        let mut y = ar_first + shift;
        for glyphs in place(&ar_words, &ar_lines, true, x0, x1, ar_space) {
            writer.line(FONT_ID_BASE, g.ar_em, y.round() as i16, x0 as i16, x1 as i16, &glyphs);
            y += g.ar_em * g.ar_lead;
        }
        // Separator ornament.
        let sy = sep_y + shift;
        writer.rule(sy as i16, (w / 2.0 - 30.0) as i16, (w / 2.0 + 30.0) as i16, 1);
        // English.
        let mut y = en_first + shift;
        for glyphs in place(&en_words, &en_lines, false, x0, x1, en_space) {
            writer.line(FONT_ID_BASE, g.en_em, y.round() as i16, x0 as i16, x1 as i16, &glyphs);
            y += g.en_em * g.en_lead;
        }
        // Footer.
        writer.rule(footer_rule_y as i16, x0 as i16, x1 as i16, 1);
        let fw = footer_w(&footer_words);
        let fx = (w - fw) / 2.0;
        let lines = place(&footer_words, &[(0..footer_words.len()).collect()], false, fx, fx + fw, foot_space);
        writer.line(FONT_ID_BASE, g.foot_em, footer_base as i16, fx as i16, (fx + fw) as i16, &lines[0]);
        writer.end_card();
        kept += 1;
    }
    println!("hadiths: {total} total, {kept} cards kept, {skipped_fit} too long, {skipped_notdef} with missing glyphs, {skipped_empty} empty");
    if kept == 0 {
        bail!("no card fitted the screen");
    }

    let bytes = writer.finish();
    fs::create_dir_all(out.join("hadith"))?;
    // Every card file in the pack shares one font file. Glyph ids and
    // positions are baked in, so a different Amiri build must not replace
    // the font under cards that were shaped with the old one.
    let font_path = out.join(FONT_PACK_PATH);
    if fs::read(&font_path).map(|old| old != font).unwrap_or(false) {
        let mut stale: Vec<String> = fs::read_dir(out)?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("hadith") && n.ends_with(".bin") && *n != file_name)
            .collect();
        stale.sort();
        if !stale.is_empty() {
            bail!(
                "{} differs from the cached Amiri font, and {} were shaped with it: rebuild those sizes too (or delete them) before changing the font",
                font_path.display(),
                stale.join(", ")
            );
        }
    }
    fs::write(out.join(&file_name), &bytes)?;
    fs::write(&font_path, &font)?;
    fs::copy(fdir.join("Amiri-OFL.txt"), out.join("hadith/OFL.txt"))?;
    println!("wrote {} ({} bytes) and {}", out.join(&file_name).display(), bytes.len(), out.join(FONT_PACK_PATH).display());

    // Self-check through the device-side reader, and optional previews.
    let cards = Cards::parse(&bytes).map_err(|e| anyhow::anyhow!("re-reading hadith.bin: {e:?}"))?;
    for i in 0..cards.count() {
        cards.card(i).map_err(|e| anyhow::anyhow!("card {i}: {e:?}"))?;
    }
    if let Some(dir) = previews {
        fs::create_dir_all(dir)?;
        let fonts = OneFont { id: FONT_ID_BASE, face: Face::parse(&font, 0).unwrap() };
        let mut cache = GlyphCache::new(8 << 20);
        let n = cards.count();
        let picks = [0, n / 3, n / 2, (2 * n) / 3, n - 1];
        for i in picks {
            let card = cards.card(i).unwrap();
            let mut canvas = Canvas::new(g.width as usize, g.height as usize);
            card.draw(&fonts, &mut canvas, &mut cache);
            let lum = to_gray(&canvas, &ToneCurve::default(), 16);
            let img = image::GrayImage::from_raw(g.width as u32, g.height as u32, lum).context("image size")?;
            let path = dir.join(format!("card_{i:04}_h{}.png", card.number));
            img.save(&path).with_context(|| format!("writing {}", path.display()))?;
            println!("preview {}", path.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::repair_english;

    #[test]
    fn puts_back_what_the_mirror_dropped() {
        assert_eq!(repair_english("Narrated `Aisha:Allah's Messenger said, \"I seek refuge"), "Narrated `Aisha: Allah's Messenger said, \"I seek refuge.\"");
        assert_eq!(repair_english("Narrated Abu Huraira: He said: it was cancelled (made unlawful)"), "Narrated Abu Huraira: He said: it was cancelled (made unlawful).");
        assert_eq!(repair_english("He asked, \"Is it so?"), "He asked, \"Is it so?\"");
        assert_eq!(repair_english("Complete already."), "Complete already.");
        assert_eq!(repair_english("He said, \"Yes.\""), "He said, \"Yes.\"");
        assert_eq!(repair_english("He said, \"Yes\""), "He said, \"Yes.\"");
        assert_eq!(repair_english(""), "");
    }
}
