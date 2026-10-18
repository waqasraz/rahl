//! Source data model: quran.com API v4 JSON (cached on disk by `fetch`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

pub const API_BASE: &str = "https://api.quran.com/api/v4";
pub const FONT_PAGE_URL: &str = "https://quran.com/fonts/quran/hafs/v2/ttf/p{N}.ttf";
pub const FONT_HAFS_URL: &str = "https://quran.com/fonts/quran/hafs/uthmanic_hafs/UthmanicHafs1Ver18.ttf";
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
