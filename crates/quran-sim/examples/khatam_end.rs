//! Render the khatam ending, every frame, for a few endings, as the X4
//! (portrait and sideways) and the Kobo show it:
//! `cargo run --release -p quran-sim --example khatam_end -- [out/khatam] [endings]`
//!
//! Each ending gets a strip of its frames (`<device>_<n>_strip.png`) and its
//! finished screen on its own (`<device>_<n>.png`).
use std::path::PathBuf;

use quran_core::app::{App, Caps, Event, Persisted, Screen};
use quran_core::fontstore::{FontLoader, FontStore};
use quran_core::{Canvas, GlyphCache, LayoutConfig};
use quran_pack::PackIndex;

/// Font files from the pack directory, by id.
struct Disk(PathBuf, Vec<(u16, String)>);
impl FontLoader for Disk {
    fn load(&mut self, id: u16) -> Option<Vec<u8>> {
        std::fs::read(self.0.join(&self.1.iter().find(|(i, _)| *i == id)?.1)).ok()
    }
}

fn lum(c: &Canvas) -> Vec<u8> {
    c.data.iter().map(|&v| 255 - v).collect()
}

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "out/khatam".into()));
    let endings: u32 = std::env::args().nth(2).and_then(|n| n.parse().ok()).unwrap_or(4);
    std::fs::create_dir_all(&out).unwrap();
    let pack = PathBuf::from("out/pack_all");
    let idx_bytes = std::fs::read(pack.join("pack.idx")).unwrap();
    let ayahs_bin = std::fs::read(pack.join("ayahs.bin")).unwrap();
    let idx = PackIndex::parse(&idx_bytes).unwrap();
    let mut loader = Disk(pack.clone(), idx.fonts().map(|f| (f.id, f.path)).collect());
    let mut store = FontStore::new(4);
    for id in quran_pack::SHARED_FONTS {
        store.ensure(id, true, &mut loader);
    }
    let faces = store.faces();
    let mut cache = GlyphCache::new(32 << 20);

    let devices: [(&str, LayoutConfig, bool); 3] = [
        ("x4", LayoutConfig::x4_full(), false),
        ("x4side", LayoutConfig::x4_full(), true),
        ("kobo", LayoutConfig::kobo_mini(), false),
    ];
    for (tag, cfg, side) in devices {
        for n in 0..endings {
            let mut state = Persisted::default();
            state.progress.completed = 1 + n as u16;
            state.progress.last_done = Some((20_760, Some(20 + 7 * n as u16)));
            if side {
                state.settings.sideways = quran_core::app::Sideways::Left;
            }
            let mut app = App::new(state);
            app.cfg = cfg;
            app.caps = Caps { sideways: true, ..Caps::default() };
            app.entropy = 0x5EED_0000 + n * 7919;
            app.now = Some(1_795_000_000 + n as i64 * 86_400);
            // Open it from Reading progress (its preview row), then make it
            // a real one.
            app.screen = Screen::Progress { cursor: 0 };
            while !matches!(app.screen, Screen::KhatamEnd { .. }) {
                app.handle(Event::Up, &idx);
                app.handle(Event::Select, &idx);
            }
            if let Screen::KhatamEnd { seed, step, .. } = app.screen {
                app.screen = Screen::KhatamEnd { seed, step, preview: false };
                if std::env::var("ART").is_ok() {
                    eprintln!("{tag} {n}: {:#?}", quran_core::progress::finale::Art::new(seed));
                }
            }
            let mut frames = Vec::new();
            loop {
                if let Some((a, loc)) = app.wanted_ayah(&idx) {
                    app.give_ayah(a, &ayahs_bin[loc.offset as usize..(loc.offset + loc.len) as usize]);
                }
                let (w, h) = app.screen_size();
                let mut c = Canvas::new(w as usize, h as usize);
                app.render(&idx, None, &faces, &mut c, &mut cache).unwrap();
                frames.push(c);
                if app.frame_delay().is_none() {
                    break;
                }
                app.animate();
            }
            let last = frames.last().unwrap();
            let (w, h) = (last.width as u32, last.height as u32);
            image::GrayImage::from_raw(w, h, lum(last)).unwrap().save(out.join(format!("{tag}_{n}.png"))).unwrap();
            // The frames side by side, at half size.
            let (hw, hh) = (w / 2, h / 2);
            let mut strip = image::GrayImage::from_pixel(hw * frames.len() as u32 + 4 * frames.len() as u32, hh, image::Luma([128]));
            for (i, f) in frames.iter().enumerate() {
                let img = image::GrayImage::from_raw(w, h, lum(f)).unwrap();
                let small = image::imageops::resize(&img, hw, hh, image::imageops::FilterType::Triangle);
                image::imageops::replace(&mut strip, &small, (i as u32 * (hw + 4)) as i64, 0);
            }
            strip.save(out.join(format!("{tag}_{n}_strip.png"))).unwrap();
            println!("{tag} ending {n}: {} frames", frames.len());
        }
    }
}
