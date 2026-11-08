//! Render the Memorize sleep screen to PNGs at the X4's, the Kobo Mini's and
//! the Glo HD's sizes, for a learner part way up Juz Amma:
//! `cargo run -p quran-sim --example hifz_preview -- out/hifz [pack dir]`
use std::path::PathBuf;

use quran_core::app::{App, Persisted, SleepScreen};
use quran_core::hifz::{ayah_count, Day, Entry, Hifz, Reward, Stage, WordRef};
use quran_core::output::{planes_by, to_gray, tones_to_lum, GrayLevels, ToneBands, ToneCurve, ToneMethod};
use quran_core::{Canvas, LayoutConfig};
use quran_pack::PackIndex;

/// 2026-11-07.
const TODAY: Day = 20_764;

fn learner() -> Hifz {
    let mut h = Hifz { goal: Some((TODAY - 40, TODAY + 140)), name: "Yusuf".into(), ..Hifz::default() };
    for (s, level, ago) in [(114, 5, 3), (113, 5, 20), (112, 5, 40), (111, 4, 9), (110, 4, 2), (109, 3, 7), (108, 3, 1), (107, 2, 5), (106, 1, 1), (105, 0, 0)] {
        let weak = if s == 107 { vec![WordRef { ayah: 3, word: 2 }] } else { Vec::new() };
        h.entries.push(Entry { surah: s, stage: Stage::Memorized, learned: ayah_count(s), level, last: Some(TODAY - ago), stamped: Some(TODAY - 50), weak });
    }
    h.entries.push(Entry { surah: 104, stage: Stage::Ready, learned: 9, last: Some(TODAY - 1), ..Entry::default() });
    h.entries.push(Entry { surah: 103, stage: Stage::Learning, learned: 2, ..Entry::default() });
    h.entries.sort_by_key(|e| e.surah);
    h.set_lesson(103, 3, 3, Some(TODAY));
    h.days = vec![TODAY - 6, TODAY - 5, TODAY - 3, TODAY - 1];
    h.rewards.push(Reward { at: 12, text: "Bike ride with Baba".into() });
    h
}

fn save(path: &PathBuf, w: usize, h: usize, lum: Vec<u8>) {
    image::GrayImage::from_raw(w as u32, h as u32, lum).unwrap().save(path).unwrap();
    println!("{}", path.display());
}

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "out/hifz".into()));
    let pack = PathBuf::from(std::env::args().nth(2).unwrap_or_else(|| "out/pack_all".into()));
    std::fs::create_dir_all(&out).unwrap();
    let idx_bytes = std::fs::read(pack.join("pack.idx")).expect("pack.idx");
    let idx = PackIndex::parse(&idx_bytes).unwrap();
    let mut state = Persisted { hifz: learner(), ..Persisted::default() };
    state.settings.sleep_screen = SleepScreen::Hifz;
    let mut app = App::new(state);
    // Noon UTC on TODAY.
    app.now = Some(TODAY as i64 * 86_400 + 43_200);
    for (name, cfg) in [("x4", LayoutConfig::x4_full()), ("mini", LayoutConfig::kobo_mini()), ("glohd", LayoutConfig::kobo_glohd())] {
        app.cfg = cfg;
        let (w, h) = (cfg.width as usize, cfg.height as usize);
        let mut c = Canvas::new(w, h);
        assert!(app.draw_sleep_progress(&idx, &mut c));
        let lum = if name == "x4" {
            // The X4's four tones, as its panel shows them.
            let levels = GrayLevels::from_percent(81, 93);
            let planes = planes_by(&c, &ToneCurve::default(), &ToneBands::from_gray_start(64), &levels, ToneMethod::Diffuse);
            tones_to_lum(&planes.tones(), &levels)
        } else {
            to_gray(&c, &ToneCurve::default(), 16)
        };
        save(&out.join(format!("hifz_sleep_{name}.png")), w, h, lum);
    }
}
