//! Source data model: quran.com API v4 JSON (cached on disk by `fetch`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

pub const API_BASE: &str = "https://api.quran.com/api/v4";
/// QPC V4 page fonts (KFGQPC, 1441H print, plain black): one per page, the
/// same glyph codes as the API's `code_v2`. QUL also has a tajweed-coloured
/// set under `v4-tajweed/`.
pub const FONT_PAGE_URL: &str = "https://static-cdn.tarteel.ai/qul/fonts/quran_fonts/v4/ttf/p{N}.ttf";
/// The tajweed-coloured V4 page fonts: complete where a plain one is not
/// (fetched only for those pages; see `quran_pack::companion_font_id`).
pub const FONT_PAGE_TAJWEED_URL: &str = "https://static-cdn.tarteel.ai/qul/fonts/quran_fonts/v4-tajweed/ttf/p{N}.ttf";
pub const FONT_HAFS_URL: &str = "https://quran.com/fonts/quran/hafs/uthmanic_hafs/UthmanicHafs1Ver18.ttf";
/// QUL layout viewer for "KFGQPC V4 layout (1441H print)" (layout 19): the
/// line every word sits on.
pub const QUL_LAYOUT_URL: &str = "https://qul.tarteel.ai/mushaf_layouts/19";
/// QUL's V4 surah names (the 1441H calligraphy): name of surah n at
/// U+E000+n, the word سورة at U+E000.
pub const FONT_SURAH_NAMES_URL: &str = "https://static-cdn.tarteel.ai/qul/fonts/surah-names/v4/surah-name-v4.ttf";
/// The 1441H basmalah as four word glyphs (a COLRv0 tajweed font whose base
/// glyphs carry the whole black outline).
pub const FONT_BASMALAH_URL: &str = "https://static-cdn.tarteel.ai/qul/fonts/quran_fonts/bismillah_color/QCF_Bismillah_COLOR-Regular.ttf";
/// quran-qcf4's page data (MIT): an independent 1441H line layout that
/// `audit` compares the pack with.
pub const QCF4_PAGE_URL: &str = "https://cdn.jsdelivr.net/npm/quran-qcf4@1.1.0/pages/{NNN}.json";

/// Paths inside the pack directory (and the microSD card).
pub fn pack_font_path(font_id: u16) -> String {
    match font_id {
        quran_pack::FONT_ID_HAFS => "fonts/hafs.ttf".to_string(),
        quran_pack::FONT_ID_SURAH_NAMES => "fonts/surah_names_v4.ttf".to_string(),
        quran_pack::FONT_ID_BASMALAH => "fonts/basmalah_v4.ttf".to_string(),
        quran_pack::FONT_ID_ORNAMENTS => "fonts/ornaments.ttf".to_string(),
        c if c > quran_pack::COMPANION_FONT_BASE => format!("fonts/qpc_v4_tajweed/p{:03}.ttf", c - quran_pack::COMPANION_FONT_BASE),
        p => format!("fonts/qpc_v4/p{p:03}.ttf"),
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
    /// QUL's "KFGQPC V4 layout (1441H print)" page (HTML): which line each
    /// word sits on.
    pub fn qul_html(&self, page: u16) -> PathBuf {
        self.root.join(format!("qul_v4/p{page:03}.html"))
    }

    /// Ayah lines QUL's layout centres on `page` (1-based), rather than
    /// justifying them to the full width.
    pub fn qul_centred_lines(&self, page: u16) -> Result<std::collections::BTreeSet<u8>> {
        let p = self.qul_html(page);
        let html = fs::read_to_string(&p).with_context(|| format!("read {}; run `quran-build fetch --pages {page}`", p.display()))?;
        Ok(parse_qul_centred(&html))
    }

    /// quran-qcf4's JSON for `page` (cross-check for `audit`).
    pub fn qcf4_json(&self, page: u16) -> PathBuf {
        self.root.join(format!("qcf4/p{page:03}.json"))
    }

    /// Glyph code → line number for `page`, from QUL's 1441H layout.
    pub fn qul_line_map(&self, page: u16) -> Result<std::collections::HashMap<char, u8>> {
        let lines = self.load_qul_lines(page)?.with_context(|| format!("no QUL layout for page {page}; run `quran-build fetch --pages {page}`"))?;
        let mut map = std::collections::HashMap::new();
        for (line, codes) in lines {
            for c in codes.chars() {
                anyhow::ensure!(map.insert(c, line).is_none(), "page {page}: QUL lists glyph U+{:04X} twice", c as u32);
            }
        }
        Ok(map)
    }

    /// Put every word on its 1441H line (see [`assign_lines`]).
    pub fn assign_lines(&self, verses: &mut [Verse]) -> Result<()> {
        let pages: std::collections::BTreeSet<u16> = verses.iter().flat_map(|v| v.words.iter().map(|w| w.page_number)).collect();
        let mut maps = LineMaps::new();
        for p in pages {
            maps.insert(p, self.qul_line_map(p)?);
        }
        assign_lines(verses, &maps)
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
        Ok(serde_json::from_str::<Vec<Verse>>(&s)?)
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
        let mut verses: Vec<Verse> = by_id.into_values().filter(|v| v.words.iter().any(|w| w.page_number == page)).collect();
        // Words of a spanning ayah on the neighbour pages need those pages'
        // layouts too; keep only this page's words so one page's build
        // does not need its neighbours' QUL data.
        for v in verses.iter_mut() {
            v.words.retain(|w| w.page_number == page);
        }
        self.assign_lines(&mut verses)?;
        Ok(verses)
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

/// Page → glyph code → line, from QUL's 1441H layout.
pub type LineMaps = std::collections::BTreeMap<u16, std::collections::HashMap<char, u8>>;

/// Put every word on its 1441H line. The API's `line_number` is the 1421H
/// print's; QUL's 1441H layout has the same words on each page (glyph codes
/// are unique within a page) but breaks lines differently, so each word goes
/// to the line QUL shows its glyphs on. A word whose glyphs QUL puts on two
/// lines is an error: no word does in the 1441H print.
pub fn assign_lines(verses: &mut [Verse], maps: &LineMaps) -> Result<()> {
    for v in verses.iter_mut() {
        for w in v.words.iter_mut() {
            let map = maps.get(&w.page_number).with_context(|| format!("no QUL layout for page {}", w.page_number))?;
            let mut line = None;
            for c in crate::build::page_font_codes(&w.code_v2).chars() {
                let l = *map.get(&c).with_context(|| format!("{} word {}: glyph U+{:04X} not in QUL's page {}", v.verse_key, w.position, c as u32, w.page_number))?;
                if let Some(prev) = line.filter(|&p| p != l) {
                    anyhow::bail!("{} word {} spans lines {prev} and {l} on page {}", v.verse_key, w.position, w.page_number);
                }
                line = Some(l);
            }
            w.line_number = line.with_context(|| format!("{} word {}: no glyph codes", v.verse_key, w.position))?;
        }
    }
    Ok(())
}

/// Ayah lines a QUL layout page centres: `<div class="line-container"
/// data-line="N"><div class="line line--center ...">`, not counting basmalah
/// lines (always centred).
pub fn parse_qul_centred(html: &str) -> std::collections::BTreeSet<u8> {
    const LINE: &str = "data-line=\"";
    let mut out = std::collections::BTreeSet::new();
    for (i, _) in html.match_indices(LINE) {
        let rest = &html[i + LINE.len()..];
        let Some(q) = rest.find('"') else { continue };
        let Ok(n) = rest[..q].parse::<u8>() else { continue };
        // The class list of the line's first element.
        let Some(c) = rest.find("class=\"") else { continue };
        let classes = &rest[c + 7..];
        let Some(e) = classes.find('"') else { continue };
        let classes = &classes[..e];
        if classes.split_whitespace().any(|c| c == "line--center") && !classes.contains("line--bismillah") {
            out.insert(n);
        }
    }
    out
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

    fn verse(words: Vec<Word>) -> Vec<Verse> {
        vec![Verse { id: 1, verse_number: 37, verse_key: "13:37".into(), page_number: 254, juz_number: 13, text_qpc_hafs: String::new(), words }]
    }

    #[test]
    fn lines_come_from_qul_by_glyph_code() {
        let mut maps = LineMaps::new();
        maps.insert(254, [('\u{fc7e}', 6), ('\u{fc7f}', 6), ('\u{fc80}', 6), ('\u{fc81}', 7)].into_iter().collect());
        // API lines are the 1421H ones; QUL's 1441H lines win.
        let mut v = verse(vec![word(7, "\u{fc7e}", 6), word(8, "\u{fc7f}\u{fc80}", 7), word(9, "\u{fc81}", 7)]);
        assign_lines(&mut v, &maps).unwrap();
        let got: Vec<(u16, u8)> = v[0].words.iter().map(|w| (w.position, w.line_number)).collect();
        assert_eq!(got, vec![(7, 6), (8, 6), (9, 7)]);
        // A rub-el-hizb word is "<marker> <word>": the space is not a glyph.
        let mut v = verse(vec![word(1, "\u{fc7e} \u{fc7f}", 1)]);
        assign_lines(&mut v, &maps).unwrap();
        assert_eq!(v[0].words[0].line_number, 6);
    }

    #[test]
    fn a_word_on_two_lines_or_missing_from_qul_fails() {
        let mut maps = LineMaps::new();
        maps.insert(254, [('\u{fc7f}', 6), ('\u{fc80}', 7)].into_iter().collect());
        assert!(assign_lines(&mut verse(vec![word(8, "\u{fc7f}\u{fc80}", 7)]), &maps).is_err());
        assert!(assign_lines(&mut verse(vec![word(8, "\u{fc99}", 7)]), &maps).is_err());
    }

    #[test]
    fn qul_centred_lines() {
        let html = r#"<div class="line-container" data-line="2"> <div class="line line--center  line--bismillah" id="line-2"></div></div>
            <div class="line-container" data-line="3"> <div class="line " id="line-3"></div></div>
            <div class="line-container" data-line="14"> <div class="line line--center" id="line-14"></div></div>"#;
        assert_eq!(parse_qul_centred(html).into_iter().collect::<Vec<_>>(), vec![14]);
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
