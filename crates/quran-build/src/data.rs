//! Source data model: quran.com API v4 JSON (cached on disk by `fetch`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

pub const API_BASE: &str = "https://api.quran.com/api/v4";
pub const FONT_PAGE_URL: &str = "https://quran.com/fonts/quran/hafs/v2/ttf/p{N}.ttf";
pub const FONT_HAFS_URL: &str = "https://quran.com/fonts/quran/hafs/uthmanic_hafs/UthmanicHafs1Ver18.ttf";
/// QUL layout viewer for "Mushaf Al Madinah V2 (1421H print)" (layout 1).
pub const QUL_LAYOUT_URL: &str = "https://qul.tarteel.ai/mushaf_layouts/1";
pub const FONT_SURAH_NAMES_URL: &str = "https://static.qurancdn.com/fonts/quran/surah-names/v2/sura_names.ttf";

/// Paths inside the pack directory (and the microSD card).
pub fn pack_font_path(font_id: u16) -> String {
    match font_id {
        quran_pack::FONT_ID_HAFS => "fonts/hafs.ttf".to_string(),
        quran_pack::FONT_ID_SURAH_NAMES => "fonts/surah_names.ttf".to_string(),
        p => format!("fonts/qpc_v2/p{p:03}.ttf"),
    }
}

pub struct DataDir {
    pub root: PathBuf,
}

impl DataDir {
    pub fn new(root: &Path) -> Self {
        DataDir { root: root.to_path_buf() }
    }
    pub fn chapters_json(&self) -> PathBuf {
        self.root.join("api/chapters.json")
    }
    pub fn juzs_json(&self) -> PathBuf {
        self.root.join("api/juzs.json")
    }
    /// QUL's "Mushaf Al Madinah V2 (1421H print)" page (HTML), the
    /// reference for which line each word sits on.
    pub fn qul_html(&self, page: u16) -> PathBuf {
        self.root.join(format!("qul_v2/p{page:03}.html"))
    }

    /// QUL's glyph codes for each line of `page` (line number → codes in
    /// reading order). `None` when the page has not been fetched.
    pub fn load_qul_lines(&self, page: u16) -> Result<Option<std::collections::BTreeMap<u8, String>>> {
        let p = self.qul_html(page);
        if !p.exists() {
            return Ok(None);
        }
        let html = fs::read_to_string(&p)?;
        Ok(Some(parse_qul_lines(&html)))
    }

    /// Tanzil Uthmani text (quran.com `quran/verses/uthmani`), used only to
    /// cross-check our KFGQPC text with an independent source.
    pub fn tanzil_json(&self) -> PathBuf {
        self.root.join("api/tanzil_uthmani.json")
    }
    pub fn page_json(&self, page: u16) -> PathBuf {
        self.root.join(format!("api/pages/p{page:03}.json"))
    }
    /// Local path of a font; mirrors the pack layout.
    pub fn font(&self, font_id: u16) -> PathBuf {
        self.root.join(pack_font_path(font_id))
    }

    pub fn load_chapters(&self) -> Result<Vec<Chapter>> {
        let p = self.chapters_json();
        let s = fs::read_to_string(&p).with_context(|| format!("read {}; run `quran-build fetch` first", p.display()))?;
        Ok(serde_json::from_str::<ChaptersResp>(&s)?.chapters)
    }
    pub fn load_juzs(&self) -> Result<Vec<Juz>> {
        let p = self.juzs_json();
        let s = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
        Ok(serde_json::from_str::<JuzsResp>(&s)?.juzs)
    }
    pub fn load_page(&self, page: u16) -> Result<Vec<Verse>> {
        let p = self.page_json(page);
        let s = fs::read_to_string(&p).with_context(|| format!("read {}; run `quran-build fetch --pages {page}`", p.display()))?;
        let mut verses = serde_json::from_str::<Vec<Verse>>(&s)?;
        apply_line_fixes(&mut verses);
        Ok(verses)
    }
    /// Verses carrying words on `page`, assembled from the API data of
    /// pages `page-1 ..= page+1`. The `by_page` endpoint's verse ranges are
    /// off by one around some page boundaries (e.g. 5:77 is listed under
    /// page 121 although all its words are on page 120, and page 121's last
    /// verse is only listed under page 122), so neighbours are merged and
    /// words are filtered by their own `page_number`.
    pub fn load_page_merged(&self, page: u16) -> Result<Vec<Verse>> {
        let mut by_id: std::collections::BTreeMap<u32, Verse> = Default::default();
        for p in page.saturating_sub(1)..=(page + 1).min(quran_pack::PAGE_COUNT) {
            if p == 0 {
                continue;
            }
            let path = self.page_json(p);
            if !path.exists() {
                anyhow::ensure!(p != page, "missing {}; run `quran-build fetch --pages {page}`", path.display());
                continue; // neighbour not cached: only matters at a boundary; the build checks for gaps
            }
            for v in self.load_page(p)? {
                by_id.entry(v.id).or_insert(v);
            }
        }
        Ok(by_id.into_values().filter(|v| v.words.iter().any(|w| w.page_number == page)).collect())
    }

    pub fn load_font(&self, font_id: u16) -> Result<Vec<u8>> {
        let p = self.font(font_id);
        fs::read(&p).with_context(|| format!("read font {}; run `quran-build fetch`", p.display()))
    }
}

#[derive(Deserialize)]
pub struct ChaptersResp {
    pub chapters: Vec<Chapter>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Chapter {
    pub id: u16,
    pub bismillah_pre: bool,
    pub name_simple: String,
    pub verses_count: u16,
    /// `[first_page, last_page]`
    pub pages: Vec<u16>,
}

#[derive(Deserialize)]
pub struct JuzsResp {
    pub juzs: Vec<Juz>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Juz {
    pub juz_number: u16,
    /// Global 1-based verse id.
    pub first_verse_id: u32,
}

#[derive(Deserialize, Clone, Debug)]
#[allow(dead_code)]
pub struct Verse {
    /// Global 1-based verse id (1..=6236).
    pub id: u32,
    pub verse_number: u16,
    pub verse_key: String,
    pub page_number: u16,
    pub juz_number: u16,
    pub text_qpc_hafs: String,
    pub words: Vec<Word>,
}

#[derive(Deserialize, Clone, Debug)]
#[allow(dead_code)]
pub struct Word {
    pub position: u16,
    /// `"word"` or `"end"` (ayah number marker).
    pub char_type_name: String,
    pub code_v2: String,
    pub line_number: u8,
    pub page_number: u16,
    pub text_qpc_hafs: String,
}

impl Verse {
    pub fn surah(&self) -> u16 {
        self.verse_key.split(':').next().and_then(|s| s.parse().ok()).unwrap_or(0)
    }
    /// Global 0-based ayah index used by the pack.
    pub fn ayah_index(&self) -> u16 {
        (self.id - 1) as u16
    }
}

/// Words whose `line_number` in the quran.com API is wrong for the V2
/// (1421H) Mushaf: (verse key, word position, first glyph code to move,
/// correct line). Glyph codes from that index on move to the line; 0 moves
/// the whole word; entries apply in order. Every entry matches QUL's layout glyph for glyph and
/// balances the widths of both lines it touches. `quran-build audit`
/// compares every line with QUL, so a new difference fails there first.
pub const LINE_FIXES: &[(&str, u16, usize, u8)] = &[
    // Ayah-end marker filed on the line above the ayah's last four words.
    ("84:21", 7, 0, 14),
    // Last word of the line belongs at the start of the next line.
    ("2:181", 5, 0, 15),
    ("8:6", 10, 0, 12),
    ("29:33", 11, 0, 6),
    ("36:52", 10, 0, 13),
    // بَعۡدَ مَا is one two-glyph word in the API; the Mushaf writes two words
    // and breaks the line between them: بَعۡدَ ends line 6, مَا starts line 7.
    ("13:37", 8, 0, 6),
    ("13:37", 8, 1, 7),
];

fn apply_line_fixes(verses: &mut [Verse]) {
    for v in verses.iter_mut() {
        for &(_, pos, from, line) in LINE_FIXES.iter().filter(|f| f.0 == v.verse_key) {
            let Some(i) = v.words.iter().position(|w| w.position == pos) else { continue };
            if from == 0 {
                v.words[i].line_number = line;
                continue;
            }
            // Split: the tail of the word's glyph codes becomes its own word
            // (same position) on the next line.
            let codes: Vec<char> = v.words[i].code_v2.chars().filter(|c| *c != ' ').collect();
            if from >= codes.len() {
                continue;
            }
            let mut tail = v.words[i].clone();
            v.words[i].code_v2 = codes[..from].iter().collect();
            tail.code_v2 = codes[from..].iter().collect();
            tail.line_number = line;
            v.words.insert(i + 1, tail);
        }
    }
}

/// Glyph codes per line from a QUL layout page. Each word is a span with
/// `data-location="surah:ayah:word"` whose link text is the word's QCF V2
/// code(s); spans sit inside a `line-container` with `data-line="N"`.
pub fn parse_qul_lines(html: &str) -> std::collections::BTreeMap<u8, String> {
    const LINE: &str = "data-line=\"";
    const LOC: &str = "data-location=\"";
    let mut out: std::collections::BTreeMap<u8, String> = Default::default();
    let mut line = 0u8;
    let mut rest = html;
    loop {
        let (at, is_line) = match (rest.find(LINE), rest.find(LOC)) {
            (Some(a), Some(b)) if a < b => (a, true),
            (_, Some(b)) => (b, false),
            (Some(a), None) => (a, true),
            (None, None) => break,
        };
        rest = &rest[at + if is_line { LINE.len() } else { LOC.len() }..];
        let Some(q) = rest.find('"') else { break };
        if is_line {
            line = rest[..q].parse().unwrap_or(0);
            continue;
        }
        // Link text of this word: between the next `<a ...>` and `</a>`.
        let Some(a) = rest.find("<a ") else { break };
        let Some(gt) = rest[a..].find('>') else { break };
        let body = &rest[a + gt + 1..];
        let Some(end) = body.find("</a>") else { break };
        out.entry(line).or_default().extend(body[..end].chars().filter(|c| !c.is_whitespace()));
        rest = &body[end..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(pos: u16, code: &str, line: u8) -> Word {
        Word { position: pos, char_type_name: "word".into(), code_v2: code.into(), line_number: line, page_number: 254, text_qpc_hafs: String::new() }
    }

    #[test]
    fn split_fix_moves_head_and_tail() {
        let mut v = vec![Verse {
            id: 1, verse_number: 37, verse_key: "13:37".into(), page_number: 254, juz_number: 13,
            text_qpc_hafs: String::new(),
            words: vec![word(7, "\u{fc7e}", 6), word(8, "\u{fc7f}\u{fc80}", 7), word(9, "\u{fc81}", 7)],
        }];
        apply_line_fixes(&mut v);
        let got: Vec<(u16, &str, u8)> = v[0].words.iter().map(|w| (w.position, w.code_v2.as_str(), w.line_number)).collect();
        assert_eq!(got, vec![(7, "\u{fc7e}", 6), (8, "\u{fc7f}", 6), (8, "\u{fc80}", 7), (9, "\u{fc81}", 7)]);
    }

    #[test]
    fn qul_parser_groups_codes_by_line() {
        let html = r#"<div class="line-container" data-line="1"><span data-location="1:1:1"><a href="x">
            ﱁ </a></span><span data-location="1:1:2"><a href="y">ﱂﱃ</a></span></div>
            <div class="line-container" data-line="2"><span data-location="1:2:1"><a href="z">ﱄ</a></span></div>"#;
        let m = parse_qul_lines(html);
        assert_eq!(m.get(&1).map(String::as_str), Some("ﱁﱂﱃ"));
        assert_eq!(m.get(&2).map(String::as_str), Some("ﱄ"));
    }
}
