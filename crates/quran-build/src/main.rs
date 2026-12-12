//! `quran-build`: PC build tool for the Quran render pack.
//!
//! ```text
//! quran-build fetch  --pages 1-3            # download data + fonts into data/
//! quran-build build  --pages 1-3 --out out/pack
//! quran-build verify --pack out/pack --out out/verify
//! quran-build hadith --out out/pack --previews out/hadith     # sleep-screen cards
//! quran-build dump-shaping --pages 1-3 --out out/shaping.json   # for tools/verify_hb.py
//! quran-build audit  --pack out/pack_all --out out/audit       # completeness + rendering checks
//! quran-build clock-assets                    # the sleep clock's type → crates/quran-core/assets/clock.bin
//! ```

mod audit;
mod build;
mod clock;
mod data;
mod dump;
mod fetch;
mod glyphs;
mod hadith;
mod shape;
mod verify;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "quran-build", about = "Build and verify the Quran render pack")]
struct Cli {
    /// Local cache for downloaded API data and fonts.
    #[arg(long, global = true, default_value = "data")]
    data: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Download word/glyph data and fonts (cached; re-run is cheap).
    Fetch {
        /// Page range, e.g. `1-3` or `1,2,50,604` or `all`.
        #[arg(long, default_value = "1-3")]
        pages: String,
    },
    /// Shape with rustybuzz and write the render pack.
    Build {
        #[arg(long, default_value = "1-3")]
        pages: String,
        /// Output directory mirroring the microSD layout (`/quran`).
        #[arg(long, default_value = "out/pack")]
        out: PathBuf,
        /// Also build Mode B ayah runs for the ayahs on the selected pages.
        #[arg(long, default_value_t = true)]
        ayahs: bool,
    },
    /// Render every page/ayah in the pack to PNG and check for .notdef glyphs.
    Verify {
        #[arg(long, default_value = "out/pack")]
        pack: PathBuf,
        #[arg(long, default_value = "out/verify")]
        out: PathBuf,
        /// Restrict to a page range (default: every page in the pack).
        #[arg(long)]
        pages: Option<String>,
    },
    /// Check a full pack: every word in order, surah openings, Mode B,
    /// indexes, clipping, line contacts and mark survival.
    Audit {
        #[arg(long, default_value = "out/pack_all")]
        pack: PathBuf,
        /// Crops of flagged marks are written here.
        #[arg(long, default_value = "out/audit")]
        out: PathBuf,
        /// 1-bit threshold to evaluate (ink after the default tone curve).
        #[arg(long, default_value_t = 110)]
        onebit_threshold: u8,
    },
    /// Build the sleep-screen cards (Sahih al-Bukhari) next to the pack.
    Hadith {
        /// Pack directory to write `hadith.bin` and `hadith/` into.
        #[arg(long, default_value = "out/pack")]
        out: PathBuf,
        /// Also render a few cards to PNG in this directory.
        #[arg(long)]
        previews: Option<PathBuf>,
        /// Stop after this many cards (0 = all that fit).
        #[arg(long, default_value_t = 0)]
        max: usize,
        /// Card width in pixels (600 for the Kobo, 480 for the X4 family; any
        /// size other than 600×800 is written as `hadith_WxH.bin`).
        #[arg(long, default_value_t = 600)]
        width: u16,
        /// Card height in pixels.
        #[arg(long, default_value_t = 800)]
        height: u16,
    },
    /// Shape the sleep clock's strings and keep the glyphs they use
    /// (committed as crates/quran-core/assets/clock.bin).
    ClockAssets {
        #[arg(long, default_value = "crates/quran-core/assets/clock.bin")]
        out: PathBuf,
    },
    /// Write a `.glf` beside every `.ttf` of a pack, for the original X4
    /// (ESP32-C3), which reads fonts a glyph at a time.
    Glyphs {
        #[arg(long, default_value = "out/pack_all")]
        pack: PathBuf,
    },
    /// Dump rustybuzz shaping results as JSON for `tools/verify_hb.py`.
    DumpShaping {
        #[arg(long, default_value = "1-3")]
        pages: String,
        #[arg(long, default_value = "out/shaping.json")]
        out: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Fetch { pages } => fetch::run(&cli.data, &parse_pages(&pages)?),
        Cmd::Build { pages, out, ayahs } => build::run(&cli.data, &parse_pages(&pages)?, &out, ayahs),
        Cmd::Verify { pack, out, pages } => {
            let pages = pages.map(|p| parse_pages(&p)).transpose()?;
            verify::run(&pack, &out, pages.as_deref())
        }
        Cmd::Audit { pack, out, onebit_threshold } => audit::run(&cli.data, &pack, &out, onebit_threshold),
        Cmd::Hadith { out, previews, max, width, height } => hadith::run(&cli.data, &out, previews.as_deref(), max, width, height),
        Cmd::ClockAssets { out } => clock::run(&cli.data, &out),
        Cmd::Glyphs { pack } => glyphs::run(&pack),
        Cmd::DumpShaping { pages, out } => dump::run(&cli.data, &parse_pages(&pages)?, &out),
    }
}

/// Parse `1-3`, `1,2,50`, `1-3,604` or `all` into a sorted page list.
pub fn parse_pages(spec: &str) -> Result<Vec<u16>> {
    let mut pages = Vec::new();
    if spec.trim().eq_ignore_ascii_case("all") {
        return Ok((1..=quran_pack::PAGE_COUNT).collect());
    }
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((a, b)) = part.split_once('-') {
            let a: u16 = a.trim().parse()?;
            let b: u16 = b.trim().parse()?;
            anyhow::ensure!(a >= 1 && b <= quran_pack::PAGE_COUNT && a <= b, "bad page range {part}");
            pages.extend(a..=b);
        } else {
            let p: u16 = part.parse()?;
            anyhow::ensure!((1..=quran_pack::PAGE_COUNT).contains(&p), "bad page {part}");
            pages.push(p);
        }
    }
    pages.sort_unstable();
    pages.dedup();
    anyhow::ensure!(!pages.is_empty(), "no pages selected");
    Ok(pages)
}
