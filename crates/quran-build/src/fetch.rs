//! Download quran.com API data and fonts into the local cache.

use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::data::{self, DataDir};

pub(crate) fn agent() -> ureq::Agent {
    let cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent("quran-reader-build/0.1 (personal offline reader)")
        .build();
    ureq::Agent::new_with_config(cfg)
}

fn get_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>> {
    let mut last_err = None;
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(500 * (1 << attempt)));
        }
        match agent.get(url).call() {
            Ok(mut res) => {
                let body = res.body_mut().with_config().limit(50 * 1024 * 1024).read_to_vec()?;
                return Ok(body);
            }
            Err(e) => last_err = Some(e),
        }
    }
    bail!("GET {url} failed: {}", last_err.unwrap())
}

pub(crate) fn download_if_missing(agent: &ureq::Agent, url: &str, dest: &Path, what: &str) -> Result<bool> {
    if dest.exists() && fs::metadata(dest)?.len() > 0 {
        return Ok(false);
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = get_bytes(agent, url).with_context(|| format!("downloading {what}"))?;
    let tmp = dest.with_extension("part");
    fs::write(&tmp, &bytes)?;
    fs::rename(&tmp, dest)?;
    Ok(true)
}

/// Fetch every page of the `by_page` endpoint (it paginates) and store the
/// flattened verse list.
fn fetch_page_json(agent: &ureq::Agent, dir: &DataDir, page: u16) -> Result<bool> {
    let dest = dir.page_json(page);
    if dest.exists() {
        return Ok(false);
    }
    // The API repeats `line_number` inside each word object, which serde's
    // derived deserializer rejects as a duplicate field, so go through `Value`.
    let mut verses: Vec<VerseOut> = Vec::new();
    let mut next = Some(1u32);
    while let Some(n) = next {
        let url = format!(
            "{}/verses/by_page/{page}?words=true&word_fields=code_v2,line_number,page_number,text_qpc_hafs&fields=text_qpc_hafs&per_page=50&page={n}",
            data::API_BASE
        );
        let body = get_bytes(agent, &url)?;
        let resp: serde_json::Value = serde_json::from_slice(&body).with_context(|| format!("parsing {url}"))?;
        for v in resp["verses"].as_array().context("verses array")? {
            verses.push(VerseOut::from_value(v).with_context(|| format!("verse in {url}"))?);
        }
        next = resp["pagination"]["next_page"].as_u64().map(|n| n as u32);
    }
    anyhow::ensure!(!verses.is_empty(), "page {page}: API returned no verses");
    fs::create_dir_all(dest.parent().unwrap())?;
    fs::write(&dest, serde_json::to_vec(&verses)?)?;
    Ok(true)
}

// Trim the stored JSON to the fields we use (the API payload carries audio
// URLs, translations, etc.).
#[derive(serde::Serialize)]
struct VerseOut {
    id: u32,
    verse_number: u16,
    verse_key: String,
    page_number: u16,
    juz_number: u16,
    text_qpc_hafs: String,
    words: Vec<WordOut>,
}
#[derive(serde::Serialize)]
struct WordOut {
    position: u16,
    char_type_name: String,
    code_v2: String,
    line_number: u8,
    page_number: u16,
    text_qpc_hafs: String,
}
fn str_of(v: &serde_json::Value, k: &str) -> Result<String> {
    Ok(v[k].as_str().with_context(|| format!("field {k}"))?.to_string())
}
fn u64_of(v: &serde_json::Value, k: &str) -> Result<u64> {
    v[k].as_u64().with_context(|| format!("field {k}"))
}

impl VerseOut {
    fn from_value(v: &serde_json::Value) -> Result<Self> {
        let mut words = Vec::new();
        for w in v["words"].as_array().context("words array")? {
            words.push(WordOut {
                position: u64_of(w, "position")? as u16,
                char_type_name: str_of(w, "char_type_name")?,
                code_v2: str_of(w, "code_v2")?,
                line_number: u64_of(w, "line_number")? as u8,
                page_number: u64_of(w, "page_number")? as u16,
                text_qpc_hafs: str_of(w, "text_qpc_hafs")?,
            });
        }
        Ok(VerseOut {
            id: u64_of(v, "id")? as u32,
            verse_number: u64_of(v, "verse_number")? as u16,
            verse_key: str_of(v, "verse_key")?,
            page_number: u64_of(v, "page_number")? as u16,
            juz_number: u64_of(v, "juz_number")? as u16,
            text_qpc_hafs: str_of(v, "text_qpc_hafs")?,
            words,
        })
    }
}

pub fn run(data_root: &Path, pages: &[u16]) -> Result<()> {
    let dir = DataDir::new(data_root);
    let agent = agent();

    let mut n = 0;
    n += download_if_missing(&agent, &format!("{}/chapters", data::API_BASE), &dir.chapters_json(), "chapters")? as u32;
    n += download_if_missing(&agent, &format!("{}/juzs", data::API_BASE), &dir.juzs_json(), "juzs")? as u32;
    n += download_if_missing(&agent, data::FONT_HAFS_URL, &dir.font(quran_pack::FONT_ID_HAFS), "HAFS font")? as u32;
    n += download_if_missing(&agent, data::FONT_SURAH_NAMES_URL, &dir.font(quran_pack::FONT_ID_SURAH_NAMES), "surah names font")? as u32;
    n += download_if_missing(&agent, data::FONT_BASMALAH_URL, &dir.font(quran_pack::FONT_ID_BASMALAH), "basmalah font")? as u32;
    // Independent text (Tanzil Uthmani) for tools/check_text.py.
    n += download_if_missing(&agent, &format!("{}/quran/verses/uthmani", data::API_BASE), &dir.tanzil_json(), "Tanzil text")? as u32;

    // A surah header can sit on the last line of the page before the surah's
    // first page, so `build` needs the next page's word data in that case.
    // Page data is assembled from the neighbours too (see
    // `DataDir::load_page_merged`), so fetch P-1 and P+1 JSON as well.
    for (i, &page) in pages.iter().enumerate() {
        let a = fetch_page_json(&agent, &dir, page)?;
        for p in page.saturating_sub(1)..=(page + 1).min(quran_pack::PAGE_COUNT) {
            if p >= 1 && p != page {
                fetch_page_json(&agent, &dir, p)?;
            }
        }
        // QUL's 1441H layout page: which line each word is on. Its
        // neighbours too, for the same reason as the API data above.
        for p in page.saturating_sub(1)..=(page + 1).min(quran_pack::PAGE_COUNT) {
            let qul = format!("{}?page_number={p}", data::QUL_LAYOUT_URL);
            if p >= 1 && download_if_missing(&agent, &qul, &dir.qul_html(p), &format!("QUL layout page {p}"))? {
                std::thread::sleep(Duration::from_millis(300)); // be polite to QUL
            }
        }
        // Independent 1441H layout for `audit`.
        let qcf4 = data::QCF4_PAGE_URL.replace("{NNN}", &format!("{page:03}"));
        n += download_if_missing(&agent, &qcf4, &dir.qcf4_json(page), &format!("quran-qcf4 page {page}"))? as u32;
        let url = data::FONT_PAGE_URL.replace("{N}", &page.to_string());
        let b = download_if_missing(&agent, &url, &dir.font(page), &format!("page font {page}"))?;
        // A few plain V4 fonts lack a glyph the page uses; the tajweed font
        // for that page has it (`build` takes it from there).
        if !crate::build::missing_page_codes(&dir, page)?.is_empty() {
            let url = data::FONT_PAGE_TAJWEED_URL.replace("{N}", &page.to_string());
            let id = quran_pack::companion_font_id(page);
            n += download_if_missing(&agent, &url, &dir.font(id), &format!("tajweed page font {page}"))? as u32;
        }
        n += (a as u32) + (b as u32);
        if a || b {
            eprintln!("[{}/{}] page {page}: {}{}", i + 1, pages.len(), if a { "data " } else { "" }, if b { "font" } else { "" });
        }
    }
    eprintln!("fetch: {n} new files, cache at {}", data_root.display());
    Ok(())
}
