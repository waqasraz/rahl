//! `quran-build glyphs`: a `.glf` beside every `.ttf` of a pack, for the
//! original Xteink X4 (ESP32-C3), which reads fonts a glyph at a time (see
//! `quran_core::glf`). The fonts themselves stay; the C3's card needs only
//! the `.glf` files (`deploy/x4/make_sd.py --glyphs-only`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use ttf_parser::Face;

fn ttfs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for e in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let e = e?;
        let p = e.path();
        // Following links: `fonts/qpc_v4` may point at the data cache.
        if p.is_dir() {
            ttfs(&p, out)?;
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ttf")) {
            out.push(p);
        }
    }
    Ok(())
}

pub fn run(pack: &Path) -> Result<()> {
    if !pack.join("pack.idx").exists() {
        bail!("{}: no pack.idx (build the pack first)", pack.display());
    }
    let mut fonts = Vec::new();
    ttfs(pack, &mut fonts)?;
    fonts.sort();
    let (mut ttf_bytes, mut glf_bytes, mut biggest_index) = (0usize, 0usize, 0usize);
    for p in &fonts {
        let ttf = fs::read(p).with_context(|| format!("reading {}", p.display()))?;
        let face = Face::parse(&ttf, 0).with_context(|| format!("parsing {}", p.display()))?;
        let glf = quran_core::glf::encode(&face);
        let dest = p.with_extension("glf");
        // A linked font directory is the data cache's: write beside it all
        // the same, the .glf is derived from the font next to it.
        fs::write(&dest, &glf).with_context(|| format!("writing {}", dest.display()))?;
        ttf_bytes += ttf.len();
        glf_bytes += glf.len();
        biggest_index = biggest_index.max(face.number_of_glyphs() as usize * 16);
    }
    eprintln!(
        "glyphs: {} fonts, {} MB of .ttf → {} MB of .glf (largest index {} KB)",
        fonts.len(),
        ttf_bytes / 1_000_000,
        glf_bytes / 1_000_000,
        biggest_index / 1024
    );
    Ok(())
}
