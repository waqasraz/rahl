//! Bold ink: how much weight it adds against how many small gaps it fills
//! (between harakat and letters, inside small loops), on the X4's tones:
//! `cargo run --release -p quran-sim --example bold_weight -- [pack] [png-dir]`
//!
//! "weight" is the ink shown relative to Normal. A "gap" is a paper pixel of
//! the Normal page with ink (dark gray or black) within two pixels on both
//! opposite sides; "filled" is the share of those that Bold turns dark gray
//! or black.
use std::path::PathBuf;

use quran_core::fontstore::{FontLoader, FontStore};
use quran_core::output::{diffuse_tones, GrayLevels, Ink, Tone, ToneCurve, TONE_LUM};
use quran_core::{layout_page, Canvas, GlyphCache, LayoutConfig};
use quran_pack::{PackIndex, PageData};

/// Font files from the pack directory, by id.
struct Disk(PathBuf, Vec<(u16, String)>);
impl FontLoader for Disk {
    /// Read font `id`'s file.
    fn load(&mut self, id: u16) -> Option<Vec<u8>> {
        std::fs::read(self.0.join(&self.1.iter().find(|(i, _)| *i == id)?.1)).ok()
    }
}

const PAGES: [u16; 8] = [2, 50, 187, 300, 417, 453, 520, 600];

/// The Bold of before: the whole canvas dilated to 60% of the darkest
/// neighbour, no gap guard.
fn old_embolden(c: &mut Canvas) {
    let (w, h) = (c.width, c.height);
    let src = c.data.clone();
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            let m = src[i - 1].max(src[i + 1]).max(src[i - w]).max(src[i + w]);
            let g = (m as u16 * 153 / 255) as u8;
            if g > c.data[i] {
                c.data[i] = g;
            }
        }
    }
}

/// Indices of paper pixels with dark-gray-or-black ink within two pixels on
/// both opposite sides: the narrow gaps Bold should keep.
fn gaps(t: &[Tone], w: usize, h: usize) -> Vec<usize> {
    let ink = |x: i32, y: i32| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && t[y as usize * w + x as usize] >= 2;
    let mut out = Vec::new();
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if t[y as usize * w + x as usize] != 0 {
                continue;
            }
            let side = |dx: i32, dy: i32| (1..=2).any(|k| ink(x + dx * k, y + dy * k));
            if (side(-1, 0) && side(1, 0)) || (side(0, -1) && side(0, 1)) {
                out.push(y as usize * w + x as usize);
            }
        }
    }
    out
}

/// Render the pages at each ink setting and print weight and gaps filled.
fn main() {
    let pack = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "out/pack_all".into()));
    let png_dir = std::env::args().nth(2).map(PathBuf::from);
    let idx_bytes = std::fs::read(pack.join("pack.idx")).unwrap();
    let pages_bin = std::fs::read(pack.join("pages.bin")).unwrap();
    let idx = PackIndex::parse(&idx_bytes).unwrap();
    let mut loader = Disk(pack.clone(), idx.fonts().map(|f| (f.id, f.path)).collect());
    let cfg = LayoutConfig::x4_full();
    let base = ToneCurve::default();
    let old_curve = ToneCurve { gamma: base.gamma * 0.6, contrast: base.contrast * 1.4, dark: false };
    let (w, h) = (cfg.width as usize, cfg.height as usize);
    // (label, glyph bold growth, canvas-wide old dilation, curve)
    let dark = base.with_ink(Ink::Dark);
    let mut variants: Vec<(String, u8, bool, ToneCurve)> = vec![
        ("dark".into(), 0, false, dark),
        ("old bold".into(), 0, true, old_curve),
        ("bold".into(), quran_core::cache::BOLD_GROW, false, base.with_ink(Ink::Bold)),
    ];
    if std::env::var("SWEEP").is_ok() {
        for g in [60u8, 80, 100, 120, 153] {
            variants.push((format!("g{g} dark"), g, false, dark));
            variants.push((format!("g{g} oldcurve"), g, false, old_curve));
        }
    }
    let mut tot = vec![(0.0f64, 0usize, 0usize); variants.len()];
    let mut normal_ink = 0.0f64;
    for &p in &PAGES {
        let mut store = FontStore::new(4);
        for id in quran_pack::SHARED_FONTS {
            store.ensure(id, true, &mut loader);
        }
        store.ensure_page(p, &mut loader);
        let faces = store.faces();
        let loc = idx.page_loc(p).unwrap();
        let page = PageData::parse(&pages_bin[loc.offset as usize..(loc.offset + loc.len) as usize]).unwrap();
        let layout = layout_page(&page, &faces, &cfg).unwrap();
        let mut c = Canvas::new(w, h);
        layout.draw_cached(&faces, &mut c, &mut GlyphCache::new(64 << 20));
        let normal = diffuse_tones(&c, &base, &GrayLevels::default());
        let shown = |t: &[Tone]| t.iter().map(|&v| (255 - TONE_LUM[v as usize]) as f64).sum::<f64>();
        normal_ink += shown(&normal);
        let gap = gaps(&normal, w, h);
        for (i, (label, glyph_bold, old, curve)) in variants.iter().enumerate() {
            let mut cache = GlyphCache::new(64 << 20);
            cache.set_bold_grow(*glyph_bold);
            let mut c = Canvas::new(w, h);
            layout.draw_cached(&faces, &mut c, &mut cache);
            if *old {
                old_embolden(&mut c);
            }
            let t = diffuse_tones(&c, curve, &GrayLevels::default());
            tot[i].0 += shown(&t);
            tot[i].1 += gap.len();
            tot[i].2 += gap.iter().filter(|&&j| t[j] >= 2).count();
            if let Some(d) = &png_dir {
                std::fs::create_dir_all(d).unwrap();
                let lum: Vec<u8> = t.iter().map(|&v| TONE_LUM[v as usize]).collect();
                image::GrayImage::from_raw(w as u32, h as u32, lum).unwrap().save(d.join(format!("p{p}_{}.png", label.replace(' ', "_")))).unwrap();
            }
        }
        if let Some(d) = &png_dir {
            let lum: Vec<u8> = normal.iter().map(|&v| TONE_LUM[v as usize]).collect();
            image::GrayImage::from_raw(w as u32, h as u32, lum).unwrap().save(d.join(format!("p{p}_normal.png"))).unwrap();
        }
    }
    println!("{:<14} {:>8} {:>13}", "ink", "weight", "gaps filled");
    for (i, v) in variants.iter().enumerate() {
        println!("{:<14} {:>7.0}% {:>12.1}%", v.0, tot[i].0 / normal_ink * 100.0, tot[i].2 as f64 / tot[i].1.max(1) as f64 * 100.0);
    }
}
