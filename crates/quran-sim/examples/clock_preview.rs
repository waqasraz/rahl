//! Render the sleep clock to PNGs as the X4 (4 tones, behind its bezel)
//! and the Kobo (16 grays) show it:
//! `cargo run -p quran-sim --example clock_preview -- out/clock`
use std::path::PathBuf;

use quran_core::clock::{self, assets, Face, Insets, Layout};
use quran_core::output::{tones_to_lum, to_gray, GrayLevels, ToneCurve};
use quran_core::Canvas;

fn save(path: &PathBuf, w: u32, h: u32, lum: Vec<u8>) {
    image::GrayImage::from_raw(w, h, lum).unwrap().save(path).unwrap();
    println!("{}", path.display());
}

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "out/clock".into()));
    std::fs::create_dir_all(&out).unwrap();
    let a = assets::embedded().expect("clock.bin");
    let faces = [
        ("fri", Face { hour: 22, minute: 42, weekday: 5, day: 30, month: 10, year: 2026, hijri_day: 19, hijri_month: 5, hijri_year: 1448, h24: false, arabic_digits: false, battery: Some(82), page: Some(453) }),
        ("ar", Face { hour: 9, minute: 5, weekday: 1, day: 16, month: 2, year: 2026, hijri_day: 28, hijri_month: 8, hijri_year: 1447, h24: false, arabic_digits: true, battery: Some(35), page: Some(12) }),
        ("24h", Face { hour: 0, minute: 0, weekday: 3, day: 1, month: 12, year: 2027, hijri_day: 1, hijri_month: 9, hijri_year: 1448, h24: true, arabic_digits: false, battery: None, page: None }),
    ];
    for (name, f) in faces {
        let (w, h) = (480u32, 800u32);
        let insets = Insets { top: 10, right: 8, bottom: 4, left: 8 };
        let l = Layout::new(w, h, insets);
        let mut c = Canvas::new(w as usize, h as usize);
        clock::draw(&mut c, &a, &f, &l);
        let p = clock::planes(&c, &l);
        let mut lum = tones_to_lum(&p.tones(), &GrayLevels::default());
        // Show the bezel as dark so the visible area is obvious.
        for y in 0..h as usize {
            for x in 0..w as usize {
                if !(10..796).contains(&y) || !(8..472).contains(&x) {
                    lum[y * w as usize + x] = 40;
                }
            }
        }
        save(&out.join(format!("x4_{name}.png")), w, h, lum);
        let (w, h) = (600u32, 800u32);
        let l = Layout::new(w, h, Insets::default());
        let mut c = Canvas::new(w as usize, h as usize);
        clock::draw(&mut c, &a, &f, &l);
        save(&out.join(format!("kobo_{name}.png")), w, h, to_gray(&c, &ToneCurve::default(), 16));
    }
}
