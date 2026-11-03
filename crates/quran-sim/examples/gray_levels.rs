//! How faithfully the X4's four tones show a page, given the panel's gray
//! levels: `cargo run --release -p quran-sim --example gray_levels -- [png-dir]`
//!
//! For eight pages, the ink the tones show (at the measured levels) is
//! compared with the ink the tone curve asks for, after a Gaussian blur
//! standing in for the eye (RMS ×1000 over the text area), along with the
//! total ink shown and how many faint edge pixels (ink < 30 %) survive.
use std::path::PathBuf;

use quran_core::fontstore::{FontLoader, FontStore};
use quran_core::output::{diffuse_tones, GrayLevels, ToneCurve};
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

/// Separable Gaussian blur of a `w` × `h` image (edges clamped): the eye
/// at reading distance.
fn blur(v: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let r = (sigma * 3.0).ceil() as i32;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let s: f32 = k.iter().sum();
    let pass = |src: &[f32], horiz: bool| -> Vec<f32> {
        let mut out = vec![0.0; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0.0;
                for (j, kv) in k.iter().enumerate() {
                    let d = j as i32 - r;
                    let (sx, sy) = if horiz { ((x as i32 + d).clamp(0, w as i32 - 1), y as i32) } else { (x as i32, (y as i32 + d).clamp(0, h as i32 - 1)) };
                    acc += kv / s * src[sy as usize * w + sx as usize];
                }
                out[y * w + x] = acc;
            }
        }
        out
    };
    pass(&pass(v, true), false)
}

/// Render the pages and print the comparison table.
fn main() {
    let png_dir = std::env::args().nth(1).map(PathBuf::from);
    let pack = PathBuf::from("out/pack_all");
    let idx_bytes = std::fs::read(pack.join("pack.idx")).unwrap();
    let pages_bin = std::fs::read(pack.join("pages.bin")).unwrap();
    let idx = PackIndex::parse(&idx_bytes).unwrap();
    let mut loader = Disk(pack.clone(), idx.fonts().map(|f| (f.id, f.path)).collect());
    let cfg = LayoutConfig::x4_full();
    let (w, h) = (cfg.width as usize, cfg.height as usize);
    let real = GrayLevels::default();
    let curve = ToneCurve::default().with_ink(quran_core::output::Ink::Dark);
    let lut = curve.lut();
    let (mut err, mut want, mut got, mut faint, mut faint_kept) = (0.0f64, 0.0f64, 0.0f64, 0usize, 0usize);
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
        let ideal: Vec<f32> = c.data.iter().map(|&v| lut[v as usize] as f32 / 255.0).collect();
        // Optional: render against other levels (e.g. OLD=1 for the old
        // evenly spaced guess), still shown at the measured ones.
        let render = if std::env::var("OLD").is_ok() { GrayLevels::from_percent(33, 67) } else { real };
        let tones = diffuse_tones(&c, &curve, &render);
        let ink = real.ink();
        let shown: Vec<f32> = tones.iter().map(|&t| ink[t as usize] as f32 / 255.0).collect();
        let (bi, bs) = (blur(&ideal, w, h, 1.0), blur(&shown, w, h, 1.0));
        let mut n = 0;
        let mut e = 0.0f64;
        for i in 0..w * h {
            if bi[i] > 0.01 || bs[i] > 0.01 {
                e += ((bi[i] - bs[i]) as f64).powi(2);
                n += 1;
            }
            if ideal[i] > 0.0 && ideal[i] < 0.3 {
                faint += 1;
                faint_kept += usize::from(tones[i] != 0);
            }
        }
        err += (e / n as f64).sqrt() * 1000.0;
        want += ideal.iter().map(|&v| v as f64).sum::<f64>();
        got += shown.iter().map(|&v| v as f64).sum::<f64>();
        if let Some(d) = &png_dir {
            std::fs::create_dir_all(d).unwrap();
            let lum: Vec<u8> = tones.iter().map(|&t| real.lum()[t as usize]).collect();
            image::GrayImage::from_raw(w as u32, h as u32, lum).unwrap().save(d.join(format!("p{p}.png"))).unwrap();
        }
    }
    println!("blur RMS {:.1}  ink shown {:.0}%  faint pixels kept {:.0}%", err / PAGES.len() as f64, got / want * 100.0, faint_kept as f64 / faint.max(1) as f64 * 100.0);
}
