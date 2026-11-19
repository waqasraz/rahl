//! Render the Memorize sleep screen to PNGs at the X4's, the Kobo Mini's and
//! the Glo HD's sizes, for a learner part way up Juz Amma:
//! `cargo run -p quran-sim --example hifz_preview -- out/hifz [pack dir]`
use std::path::PathBuf;

use quran_core::app::{App, Persisted, SleepScreen};
use quran_core::hifz::{Catalog, Day, Grade, Hifz, Reward, WordRef};
use quran_core::output::{planes_by, to_gray, tones_to_lum, GrayLevels, ToneBands, ToneCurve, ToneMethod};
use quran_core::{Canvas, LayoutConfig};
use quran_pack::PackIndex;

/// 2026-11-07.
const TODAY: Day = 20_764;

/// Part way up Juz Amma; with `quran`, the whole Quran from Al-Baqarah,
/// Juz Amma known from before and Al-Baqarah's first pages learned.
fn learner(cat: &Catalog, quran: bool) -> Hifz {
    let mut h = Hifz { goal: Some((TODAY - 40, TODAY + 140)), name: "Yusuf".into(), ..Hifz::default() };
    let part = |s: u8, a: u16| *cat.containing(s, a).unwrap();
    if quran {
        h.first = 1;
        h.downward = false;
        let juz30: Vec<&quran_core::hifz::Part> = cat.parts.iter().filter(|p| p.juz == 30).collect();
        h.add_known(&juz30, Some(TODAY - 20));
        for a in [1, 6, 17, 25, 30, 38] {
            let p = part(2, a);
            h.listened(&p, &[], true, Some(TODAY - 3));
        }
        h.listened(&part(1, 1), &[], true, Some(TODAY - 30));
        h.set_lesson(cat, 2, 49, 52, Some(TODAY));
    } else {
        for (s, level, ago) in [(114, 5, 3), (113, 5, 20), (112, 5, 40), (111, 4, 9), (110, 4, 2), (109, 3, 7), (108, 3, 1), (107, 2, 5), (106, 1, 1), (105, 0, 0)] {
            let p = part(s, 1);
            h.listened(&p, &[], true, Some(TODAY - ago - 1));
            if s == 107 {
                h.listened(&p, &[WordRef { ayah: 3, word: 2 }], false, None);
            }
            for _ in 1..level {
                h.review(p.key(), Grade::Good, Some(TODAY - ago));
            }
        }
        h.mark_ready(&part(104, 1), Some(TODAY - 1));
        h.set_lesson(cat, 103, 1, 2, Some(TODAY - 2));
        h.lesson_learned(cat, Some(TODAY - 2));
        h.set_lesson(cat, 103, 3, 3, Some(TODAY));
    }
    h.days = vec![TODAY - 6, TODAY - 5, TODAY - 3, TODAY - 1];
    h.rewards.push(Reward { at: 12, text: "Bike ride with Baba".into() });
    // A near goal set five days ago: three surahs, or five pages, in three weeks.
    if let Some(s) = h.stretches(cat).get(if quran { 3 } else { 2 }) {
        h.set_target(s, TODAY - 5, 21);
    }
    h
}

/// Write a luminance frame as a PNG and say where.
fn save(path: &PathBuf, w: usize, h: usize, lum: Vec<u8>) {
    image::GrayImage::from_raw(w as u32, h as u32, lum).unwrap().save(path).unwrap();
    println!("{}", path.display());
}

/// Render the sleep screen for each learner and panel into the directory
/// given (out/hifz by default).
fn main() {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "out/hifz".into()));
    let pack = PathBuf::from(std::env::args().nth(2).unwrap_or_else(|| "out/pack_all".into()));
    std::fs::create_dir_all(&out).unwrap();
    let idx_bytes = std::fs::read(pack.join("pack.idx")).expect("pack.idx");
    let idx = PackIndex::parse(&idx_bytes).unwrap();
    let cat = Catalog::from_pack(&idx);
    for quran in [false, true] {
        let mut state = Persisted { hifz: learner(&cat, quran), ..Persisted::default() };
        state.settings.sleep_screen = SleepScreen::Hifz;
        let mut app = App::new(state);
        // Noon UTC on TODAY.
        app.now = Some(TODAY as i64 * 86_400 + 43_200);
        app.battery = Some(64);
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
            let set = if quran { "quran" } else { "juz_amma" };
            save(&out.join(format!("hifz_sleep_{set}_{name}.png")), w, h, lum);
        }
    }
}
