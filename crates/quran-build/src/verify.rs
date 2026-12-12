//! `verify`: render every page and ayah in a pack to PNG via `quran-core`,
//! fail on .notdef glyphs, and write contact sheets for visual checks.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use quran_core::output::{to_1bit, to_gray, ToneCurve};
use quran_core::reflow::{reflow, ReflowConfig};
use quran_core::fonts::Glyphs;
use quran_core::{Canvas, FontSource, GlyphRasterizer, LayoutConfig};
use quran_pack::{AyahData, GlyphRec, PackIndex, PageData, FONT_ID_HAFS};
use ttf_parser::{Face, GlyphId};

pub struct FontSet<'a> {
    pub faces: HashMap<u16, Face<'a>>,
}

impl FontSource for FontSet<'_> {
    fn face(&self, font_id: u16) -> Option<&dyn Glyphs> {
        self.faces.get(&font_id).map(|f| f as &dyn Glyphs)
    }
}

fn save_png(path: &Path, w: usize, h: usize, lum: Vec<u8>) -> Result<()> {
    let img = image::GrayImage::from_raw(w as u32, h as u32, lum).context("image size")?;
    img.save(path).with_context(|| format!("writing {}", path.display()))
}

/// Side-by-side sheet: gray | 1-bit, separated by a mid-gray gutter.
fn contact_sheet(w: usize, h: usize, gray: &[u8], bw: &[u8]) -> (usize, Vec<u8>) {
    let gutter = 16;
    let sw = w * 2 + gutter;
    let mut out = vec![128u8; sw * h];
    for y in 0..h {
        out[y * sw..y * sw + w].copy_from_slice(&gray[y * w..(y + 1) * w]);
        out[y * sw + w + gutter..(y + 1) * sw].copy_from_slice(&bw[y * w..(y + 1) * w]);
    }
    (sw, out)
}

pub fn run(pack_dir: &Path, out: &Path, pages: Option<&[u16]>) -> Result<()> {
    let idx_bytes = fs::read(pack_dir.join("pack.idx")).with_context(|| format!("reading {}/pack.idx", pack_dir.display()))?;
    let pages_bin = fs::read(pack_dir.join("pages.bin"))?;
    let ayahs_bin = fs::read(pack_dir.join("ayahs.bin"))?;
    let idx = PackIndex::parse(&idx_bytes)?;

    // Load every font the pack references.
    let mut font_bytes: HashMap<u16, Vec<u8>> = HashMap::new();
    for f in idx.fonts() {
        let p = pack_dir.join(&f.path);
        font_bytes.insert(f.id, fs::read(&p).with_context(|| format!("reading {}", p.display()))?);
    }
    let mut fonts = FontSet { faces: HashMap::new() };
    for (id, bytes) in &font_bytes {
        fonts.faces.insert(*id, Face::parse(bytes, 0).with_context(|| format!("parsing font {id}"))?);
    }

    fs::create_dir_all(out)?;
    let cfg = LayoutConfig::x4_full();
    let curve = ToneCurve::default();
    let mut canvas = Canvas::new(cfg.width as usize, cfg.height as usize);
    let mut raster = GlyphRasterizer::new();

    let mut notdef = 0usize;
    let mut rendered = 0usize;
    let mut slowest_ms = 0.0f64;
    let mut total_ms = 0.0f64;

    let selected: Vec<u16> = match pages {
        Some(p) => p.to_vec(),
        None => (1..=idx.page_count()).filter(|&p| idx.page_loc(p).map(|l| l.len > 0).unwrap_or(false)).collect(),
    };

    for &page in &selected {
        let loc = idx.page_loc(page)?;
        if loc.len == 0 {
            eprintln!("page {page}: not in pack, skipped");
            continue;
        }
        let pd = PageData::parse(&pages_bin[loc.offset as usize..(loc.offset + loc.len) as usize])?;
        for g in (0..pd.glyph_count()).filter_map(|i| pd.glyph(i).ok()) {
            if g.glyph_id == 0 {
                notdef += 1;
                eprintln!("page {page}: .notdef glyph (font {}, ayah {}, cluster {})", g.font_id, g.ayah, g.cluster);
            }
        }

        canvas.clear();
        let t0 = Instant::now();
        let layout = quran_core::render_page(&pd, &fonts, &cfg, &mut canvas, &mut raster)?;
        let ms = t0.elapsed().as_secs_f64() * 1e3;
        slowest_ms = slowest_ms.max(ms);
        total_ms += ms;

        let gray = to_gray(&canvas, &curve, 16);
        let bw = to_1bit(&canvas, &curve, 110);
        save_png(&out.join(format!("p{page:03}_gray.png")), canvas.width, canvas.height, gray.clone())?;
        save_png(&out.join(format!("p{page:03}_1bit.png")), canvas.width, canvas.height, bw.clone())?;
        let (sw, sheet) = contact_sheet(canvas.width, canvas.height, &gray, &bw);
        save_png(&out.join(format!("p{page:03}_sheet.png")), sw, canvas.height, sheet)?;
        eprintln!("page {page}: {} glyphs, em {:.1}px, render {:.2} ms", layout.glyphs.len(), layout.em_px, ms);
        rendered += 1;
    }

    // Mode B: reflow each present ayah at a reading size into a 480-wide column.
    let hafs = fonts.face(FONT_ID_HAFS).context("HAFS font missing from pack")?;
    let upem = hafs.units_per_em();
    let mut ayahs_rendered = 0;
    let mut ayah_sheet = Canvas::new(cfg.width as usize, cfg.height as usize);
    let mut sheet_no = 0;
    let em_px = 34.0f32;
    let line_h = em_px * 1.9;
    let mut y = 20.0 + em_px * 1.2;
    let flush_sheet = |c: &mut Canvas, n: &mut usize| -> Result<()> {
        let gray = to_gray(c, &curve, 16);
        save_png(&out.join(format!("ayahs_{n:03}.png")), c.width, c.height, gray)?;
        *n += 1;
        c.clear();
        Ok(())
    };
    for i in 0..idx.ayah_count() {
        let ai = idx.ayah_idx(i)?;
        if ai.loc.len == 0 {
            continue;
        }
        if let Some(p) = pages {
            if !p.contains(&ai.page) {
                continue;
            }
        }
        let ad = AyahData::parse(&ayahs_bin[ai.loc.offset as usize..(ai.loc.offset + ai.loc.len) as usize])?;
        let glyphs: Vec<GlyphRec> = ad.glyphs().collect();
        for g in &glyphs {
            if g.glyph_id == 0 {
                notdef += 1;
                eprintln!("ayah {}:{}: .notdef glyph at cluster {}", ai.surah, ai.ayah, g.cluster);
            }
        }
        let rcfg = ReflowConfig {
            em_px,
            units_per_em: upem,
            right: (cfg.width - cfg.margin_right) as f32,
            left: cfg.margin_left as f32,
            first_baseline: y,
            line_height: line_h,
            justify: true,
        };
        let r = reflow(&glyphs, &rcfg, 0);
        let needed = r.line_count as f32 * line_h;
        if y + needed > cfg.height as f32 && y > em_px * 2.0 {
            flush_sheet(&mut ayah_sheet, &mut sheet_no)?;
            y = 20.0 + em_px * 1.2;
            let rcfg = ReflowConfig { first_baseline: y, ..rcfg };
            let r = reflow(&glyphs, &rcfg, 0);
            for g in &r.glyphs {
                raster.draw(&mut ayah_sheet, hafs, GlyphId(g.glyph_id), g.scale, g.x, g.y);
            }
            y += r.line_count as f32 * line_h;
        } else {
            for g in &r.glyphs {
                raster.draw(&mut ayah_sheet, hafs, GlyphId(g.glyph_id), g.scale, g.x, g.y);
            }
            y += needed;
        }
        ayahs_rendered += 1;
    }
    if ayahs_rendered > 0 {
        flush_sheet(&mut ayah_sheet, &mut sheet_no)?;
    }

    eprintln!(
        "verify: {rendered} pages ({} sheets of ayahs, {ayahs_rendered} ayahs) → {}; render avg {:.2} ms, max {:.2} ms",
        sheet_no,
        out.display(),
        if rendered > 0 { total_ms / rendered as f64 } else { 0.0 },
        slowest_ms
    );
    if notdef > 0 {
        bail!("{notdef} .notdef glyphs found");
    }
    Ok(())
}
