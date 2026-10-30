//! `dump-shaping`: emit rustybuzz results as JSON for `tools/verify_hb.py`.

use std::fs;
use std::path::Path;

use anyhow::Result;
use serde::Serialize;

use crate::build::BASMALAH_HAFS;
use crate::data::{self, DataDir};
use crate::shape::{ShapedGlyph, Shaper};

#[derive(Serialize)]
struct Item {
    /// Font path relative to the data dir.
    font: String,
    label: String,
    text: String,
    /// Visual order, as HarfBuzz emits.
    glyphs: Vec<ShapedGlyph>,
    /// OpenType features set or cleared, HarfBuzz syntax.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    features: Vec<String>,
}

pub fn run(data_root: &Path, pages: &[u16], out: &Path) -> Result<()> {
    let dir = DataDir::new(data_root);
    let hafs_bytes = dir.load_font(quran_pack::FONT_ID_HAFS)?;
    let hafs = Shaper::new(&hafs_bytes)?;
    let hafs_path = data::pack_font_path(quran_pack::FONT_ID_HAFS);

    let mut items = vec![Item {
        font: hafs_path.clone(),
        label: "basmalah".into(),
        text: BASMALAH_HAFS.into(),
        glyphs: hafs.shape_rtl(BASMALAH_HAFS),
        features: vec![],
    }];

    for &page in pages {
        let verses = dir.load_page_merged(page)?;
        let font_bytes = dir.load_font(page)?;
        let shaper = Shaper::new(&font_bytes)?;
        let font = data::pack_font_path(page);
        let mut lines: std::collections::BTreeMap<u8, String> = Default::default();
        for v in &verses {
            for w in v.words.iter().filter(|w| w.page_number == page) {
                lines.entry(w.line_number).or_default().push_str(&crate::build::page_font_codes(&w.code_v2));
            }
            if v.page_number != page {
                continue; // spanning ayah already dumped under its first page
            }
            items.push(Item {
                font: hafs_path.clone(),
                label: format!("ayah {}", v.verse_key),
                text: v.text_qpc_hafs.clone(),
                glyphs: hafs.shape_rtl(&v.text_qpc_hafs),
                features: vec![],
            });
        }
        for (line, text) in lines {
            let features = crate::shape::PAGE_LINE_FEATURES;
            items.push(Item {
                font: font.clone(),
                label: format!("page {page} line {line}"),
                text: text.clone(),
                glyphs: shaper.shape_rtl_with(&text, features),
                features: features.iter().map(|f| f.to_string()).collect(),
            });
        }
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(out, serde_json::to_vec_pretty(&items)?)?;
    eprintln!("dump-shaping: {} items → {}", items.len(), out.display());
    Ok(())
}
