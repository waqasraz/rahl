//! How close the glyph cache's subpixel snapping comes to exact placement,
//! and what each setting costs in cache memory:
//! `cargo run --release -p quran-sim --example glyph_phases -- [pack] [png-dir]`
//!
//! Every page is rendered once exactly (each glyph at its float origin) and
//! once through a fresh cache per setting. Errors are RMS ×1000 over ink,
//! on raw coverage and on what the X4 shows (error-diffused 4 tones, then a
//! Gaussian blur standing in for the eye), as in docs/eink-antialiasing.md.
use std::path::PathBuf;

use quran_core::fontstore::{FontLoader, FontStore};
use quran_core::output::{diffuse_tones, GrayLevels, ToneCurve, TONE_LUM};
use quran_core::{layout_page, Canvas, GlyphCache, GlyphRasterizer, LayoutConfig};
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

/// Separable Gaussian blur of a `w` × `h` image (edges clamped): the eye
/// at reading distance.
fn blur(v: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let r = (sigma * 3.0).ceil() as i32;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let s: f32 = k.iter().sum();
    let k: Vec<f32> = k.iter().map(|x| x / s).collect();
    let pass = |src: &[f32], horiz: bool| -> Vec<f32> {
        let mut out = vec![0.0; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0.0;
                for (j, kv) in k.iter().enumerate() {
                    let d = j as i32 - r;
                    let (sx, sy) = if horiz { ((x as i32 + d).clamp(0, w as i32 - 1), y as i32) } else { (x as i32, (y as i32 + d).clamp(0, h as i32 - 1)) };
                    acc += kv * src[sy as usize * w + sx as usize];
                }
                out[y * w + x] = acc;
            }
        }
        out
    };
    pass(&pass(v, true), false)
}

/// Ink 0..1 the X4 shows for a coverage canvas.
fn shown(c: &Canvas) -> Vec<f32> {
    diffuse_tones(c, &ToneCurve::default(), &GrayLevels::default()).iter().map(|&t| (255 - TONE_LUM[t as usize]) as f32 / 255.0).collect()
}

/// RMS difference ×1000 over the pixels `mask` selects.
fn rms(a: &[f32], b: &[f32], mask: &[bool]) -> f64 {
    let (mut s, mut n) = (0.0f64, 0usize);
    for i in 0..a.len() {
        if mask[i] {
            s += ((a[i] - b[i]) as f64).powi(2);
            n += 1;
        }
    }
    (s / n.max(1) as f64).sqrt() * 1000.0
}

/// Render the pages and print the comparison table.
fn main() {
    let pack = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "out/pack_all".into()));
    let png_dir = std::env::args().nth(2).map(PathBuf::from);
    let idx_bytes = std::fs::read(pack.join("pack.idx")).unwrap();
    let pages_bin = std::fs::read(pack.join("pages.bin")).unwrap();
    let idx = PackIndex::parse(&idx_bytes).unwrap();
    let mut loader = Disk(pack.clone(), idx.fonts().map(|f| (f.id, f.path)).collect());
    let cfg = LayoutConfig::x4_full();
    // (label, x phases, y phases); origins snap to the nearest phase.
    let variants: [(&str, u8, u8); 6] = [
        ("x/4, y whole px", 4, 1),
        ("x/4, y/2", 4, 2),
        ("x/4, y/4 (default)", 4, 4),
        ("x/8, y whole px", 8, 1),
        ("x/8, y/2", 8, 2),
        ("x/2, y/2", 2, 2),
    ];
    let mut caches: Vec<GlyphCache> = variants.iter().map(|v| GlyphCache::with_phases(1 << 30, v.1, v.2)).collect();
    let mut sums = vec![[0.0f64; 2]; variants.len()];
    let mut r = GlyphRasterizer::new();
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
        let (w, h) = (cfg.width as usize, cfg.height as usize);
        let mut exact = Canvas::new(w, h);
        layout.draw(&faces, &mut exact, &mut r);
        let ex: Vec<f32> = exact.data.iter().map(|&c| c as f32 / 255.0).collect();
        let ex_seen = blur(&ex.iter().map(|&c| ToneCurve::default().lut()[(c * 255.0) as usize] as f32 / 255.0).collect::<Vec<_>>(), w, h, 1.0);
        // Score where there is ink nearby (either render), not on blank paper.
        let near = blur(&ex, w, h, 2.0);
        for (i, cache) in caches.iter_mut().enumerate() {
            let mut c = Canvas::new(w, h);
            layout.draw_cached(&faces, &mut c, cache);
            let got: Vec<f32> = c.data.iter().map(|&v| v as f32 / 255.0).collect();
            let mask: Vec<bool> = near.iter().zip(&got).map(|(&n, &g)| n > 0.01 || g > 0.0).collect();
            sums[i][0] += rms(&got, &ex, &mask);
            sums[i][1] += rms(&blur(&shown(&c), w, h, 1.0), &ex_seen, &mask);
            if let Some(d) = &png_dir {
                std::fs::create_dir_all(d).unwrap();
                let lum: Vec<u8> = shown(&c).iter().map(|&v| 255 - (v * 255.0) as u8).collect();
                image::GrayImage::from_raw(w as u32, h as u32, lum).unwrap().save(d.join(format!("p{p}_{i}.png"))).unwrap();
            }
        }
    }
    let n = PAGES.len() as f64;
    println!("{:<28} {:>9} {:>11} {:>8} {:>9}", "setting", "coverage", "x4 blur1", "entries", "KiB");
    for (i, v) in variants.iter().enumerate() {
        println!("{:<28} {:>9.1} {:>11.1} {:>8} {:>9}", v.0, sums[i][0] / n, sums[i][1] / n, caches[i].len(), caches[i].used_bytes() / 1024);
    }
}
