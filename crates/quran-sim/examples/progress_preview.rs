//! Render the reading-progress sleep screen to PNGs in its states, as the
//! X4 (4 tones, behind its bezel; also sideways) and the Kobo (16 grays)
//! show it: `cargo run -p quran-sim --example progress_preview -- out/progress`
use std::path::PathBuf;

use quran_core::clock::{assets, Insets};
use quran_core::output::{tones_to_lum, GrayLevels};
use quran_core::progress::face::{self, Facts, Layout};
use quran_core::progress::{Day, Progress, JUZ_FIRSTS};
use quran_core::Canvas;

fn save(path: &PathBuf, w: u32, h: u32, lum: Vec<u8>) {
    image::GrayImage::from_raw(w, h, lum).unwrap().save(path).unwrap();
    println!("{}", path.display());
}

/// 2026-11-03.
const TODAY: Day = 20_760;

/// `days` of reading ending `ago` days before today, `per_day` khatam
/// pages a day from page 1 (some days a few pages of review too, a day off
/// now and then).
fn reader(days: i32, per_day: u16, review: bool, ago: i32) -> Progress {
    let mut p = Progress::default();
    p.start_khatam(1, Some(TODAY - ago - days));
    for d in 0..days {
        let day = TODAY - ago - days + d;
        if d % 9 == 4 {
            continue;
        }
        let n = per_day + (d % 3) as u16;
        for _ in 0..n {
            let next = p.khatam.unwrap().next;
            p.read(next, Some(day));
        }
        if review && d % 2 == 0 {
            for page in 582..586 {
                p.read(page, Some(day));
            }
        }
    }
    p
}

/// Render each state at the X4's and the Kobo's sizes into the directory
/// given (out/progress by default).
fn main() {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "out/progress".into()));
    std::fs::create_dir_all(&out).unwrap();
    let a = assets::embedded().expect("clock.bin");

    let mut today_too = reader(30, 9, true, 0);
    for _ in 0..6 {
        let next = today_too.khatam.unwrap().next;
        today_too.read(next, Some(TODAY));
    }
    let mut done = reader(40, 14, false, 0);
    done.move_khatam(600, None);
    for page in 600..=604 {
        done.read(page, Some(TODAY - 1));
    }
    done.completed = 3;
    let lapsed = reader(20, 6, false, 21);
    let mut casual = Progress::default();
    for d in [-6, -5, -3, -1] {
        for page in 293..297 {
            casual.read(page, Some(TODAY + d));
        }
    }
    let surah = |p: &Progress| p.khatam.map(|k| if k.next < 300 { "Al-Kahf" } else { "Ya-Sin" }.to_string());
    let states: Vec<(&str, Progress, Option<Day>, bool)> = vec![
        ("reading", today_too.clone(), Some(TODAY), false),
        ("goal", Progress { goal: 10, ..today_too.clone() }, Some(TODAY), false),
        ("goalmet", Progress { goal: 5, ..today_too.clone() }, Some(TODAY), false),
        ("morning", reader(30, 9, true, 0), Some(TODAY), false),
        ("lapsed", lapsed, Some(TODAY), false),
        ("done", done, Some(TODAY), false),
        ("casual", casual, Some(TODAY), false),
        ("fresh", Progress::default(), Some(TODAY), false),
        ("noclock", today_too, None, false),
    ];
    for (name, p, today, celebrate) in states {
        let facts = Facts { summary: p.summary(today), juz: JUZ_FIRSTS, surah: surah(&p), hijri_adjust: 0, celebrate, live: false };
        // The X4: 4 tones behind its bezel, portrait and sideways.
        for (tag, w, h, insets) in [
            ("x4", 480u32, 800u32, Insets { top: 10, right: 8, bottom: 4, left: 8 }),
            ("x4side", 800, 480, Insets { top: 8, right: 4, bottom: 8, left: 10 }),
        ] {
            let l = Layout::new(w, h, insets);
            let mut c = Canvas::new(w as usize, h as usize);
            face::draw(&mut c, &a, &l, &facts);
            let mut lum = tones_to_lum(&face::planes(&c).tones(), &GrayLevels::default());
            // Show the bezel as dark so the visible area is obvious.
            for y in 0..h as usize {
                for x in 0..w as usize {
                    if y < insets.top as usize || y >= (h - insets.bottom) as usize || x < insets.left as usize || x >= (w - insets.right) as usize {
                        lum[y * w as usize + x] = 40;
                    }
                }
            }
            save(&out.join(format!("{tag}_{name}.png")), w, h, lum);
        }
        let (w, h) = (600u32, 800u32);
        let l = Layout::new(w, h, Insets::default());
        let mut c = Canvas::new(w as usize, h as usize);
        face::draw(&mut c, &a, &l, &facts);
        save(&out.join(format!("kobo_{name}.png")), w, h, face::gray16(&c));
    }
}
