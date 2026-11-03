//! `quran-build clock-assets`: the clock face's type, built once on the PC
//! and committed as `crates/quran-core/assets/clock.bin`.
//!
//! The sleep-screen clock draws day and month names, the Hijri date in
//! Arabic, digits and a short dhikr. Shaping Arabic needs HarfBuzz, which
//! the devices do not have, so every string the face can show is shaped
//! here with rustybuzz, and only the glyph outlines those strings use are
//! kept (about 300 of Amiri's 6700). The firmware embeds the file, so the
//! clock draws without the card, which the X4's once-a-minute wake-ups
//! never mount.
//!
//! Fonts (SIL Open Font License 1.1, see `crates/quran-core/assets/CLOCK-NOTICE`): Amiri
//! Regular and Bold (text, the large time) and Aref Ruqaa Bold (the
//! Arabic day name). File layout: see `quran_core::clock::assets`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

use crate::fetch;
use crate::shape::{ShapedGlyph, Shaper};

const FONTS: [(&str, &str); 3] = [
    ("Amiri-Regular.ttf", "https://github.com/google/fonts/raw/main/ofl/amiri/Amiri-Regular.ttf"),
    ("Amiri-Bold.ttf", "https://github.com/google/fonts/raw/main/ofl/amiri/Amiri-Bold.ttf"),
    ("ArefRuqaa-Bold.ttf", "https://github.com/google/fonts/raw/main/ofl/arefruqaa/ArefRuqaa-Bold.ttf"),
];
const LICENSES: [(&str, &str); 2] = [
    ("Amiri-OFL.txt", "https://github.com/google/fonts/raw/main/ofl/amiri/OFL.txt"),
    ("ArefRuqaa-OFL.txt", "https://github.com/google/fonts/raw/main/ofl/arefruqaa/OFL.txt"),
];
const REGULAR: usize = 0;
const BOLD: usize = 1;
const RUQAA: usize = 2;

/// Units per em of every outline in the file (all three fonts use 1000).
const UPEM: u16 = 1000;

const DAYS_AR: [&str; 7] = ["الأحد", "الاثنين", "الثلاثاء", "الأربعاء", "الخميس", "الجمعة", "السبت"];
const DAYS_EN: [&str; 7] = ["SUNDAY", "MONDAY", "TUESDAY", "WEDNESDAY", "THURSDAY", "FRIDAY", "SATURDAY"];
const HIJRI_AR: [&str; 12] = ["محرم", "صفر", "ربيع الأول", "ربيع الآخر", "جمادى الأولى", "جمادى الآخرة", "رجب", "شعبان", "رمضان", "شوال", "ذو القعدة", "ذو الحجة"];
const HIJRI_EN: [&str; 12] = [
    "Muḥarram",
    "Ṣafar",
    "Rabīʿ al-Awwal",
    "Rabīʿ al-Ākhir",
    "Jumādā al-Ūlā",
    "Jumādā al-Ākhirah",
    "Rajab",
    "Shaʿbān",
    "Ramaḍān",
    "Shawwāl",
    "Dhū al-Qaʿdah",
    "Dhū al-Ḥijjah",
];
const MONTHS_EN: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// One remembrance a day, by weekday (Sunday first); Friday's is the prayer
/// upon the Prophet ﷺ, which is especially recommended on that day.
const DHIKR: [(&str, &str); 7] = [
    ("سُبْحَانَ اللَّهِ وَبِحَمْدِهِ", "Glory be to Allah, and praise be to Him"),
    ("الْحَمْدُ لِلَّهِ", "All praise is due to Allah"),
    ("لَا إِلَٰهَ إِلَّا اللَّهُ", "There is no god but Allah"),
    ("اللَّهُ أَكْبَرُ", "Allah is the Greatest"),
    ("أَسْتَغْفِرُ اللَّهَ وَأَتُوبُ إِلَيْهِ", "I seek Allah’s forgiveness and turn to Him"),
    ("اللَّهُمَّ صَلِّ عَلَىٰ مُحَمَّدٍ", "O Allah, send blessings upon Muhammad"),
    ("لَا حَوْلَ وَلَا قُوَّةَ إِلَّا بِاللَّهِ", "There is no might nor power except with Allah"),
];

/// Weekdays for the reading-progress screen's dates ("Friday 18 December").
const DAYS_TITLE: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// The reading-progress screen's hadith: Sahih al-Bukhari 6464 (ʿAʾishah),
/// the clause «وَأَنَّ أَحَبَّ الأَعْمَالِ أَدْوَمُهَا إِلَى اللَّهِ، وَإِنْ قَلَّ»
/// on its own (so أَحَبُّ, not أَحَبَّ after أَنَّ), with the English of the
/// translation the hadith cards use (data/hadith/eng-bukhari.json), on two
/// lines.
const HADITH_AR: &str = "أَحَبُّ الأَعْمَالِ أَدْوَمُهَا إِلَى اللَّهِ وَإِنْ قَلَّ";
const HADITH_EN: [&str; 2] = ["“The most beloved deed to Allah is the most regular", "and constant, even if it were little.”"];
const HADITH_SRC: &str = "Ṣaḥīḥ al-Bukhārī 6464";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    Ltr,
    Rtl,
}

struct Spec {
    key: String,
    font: usize,
    text: String,
    dir: Dir,
    /// Extra space after each glyph, in thousandths of an em.
    tracking: i32,
}

fn spec(key: impl Into<String>, font: usize, text: impl Into<String>, dir: Dir, tracking: i32) -> Spec {
    Spec { key: key.into(), font, text: text.into(), dir, tracking }
}

/// Every string the face can draw.
fn specs() -> Vec<Spec> {
    let mut v = Vec::new();
    let arabic_digit = |d: u32| char::from_u32(0x0660 + d).unwrap().to_string();
    for d in 0..10u32 {
        v.push(spec(format!("big.{d}"), BOLD, d.to_string(), Dir::Ltr, 0));
        v.push(spec(format!("bigar.{d}"), BOLD, arabic_digit(d), Dir::Ltr, 0));
        v.push(spec(format!("num.{d}"), REGULAR, d.to_string(), Dir::Ltr, 0));
        v.push(spec(format!("numar.{d}"), REGULAR, arabic_digit(d), Dir::Ltr, 0));
    }
    v.push(spec("big.colon", BOLD, ":", Dir::Ltr, 0));
    for i in 0..7 {
        v.push(spec(format!("day.ar.{i}"), RUQAA, DAYS_AR[i], Dir::Rtl, 0));
        v.push(spec(format!("dayb.ar.{i}"), BOLD, DAYS_AR[i], Dir::Rtl, 0));
        v.push(spec(format!("day.en.{i}"), REGULAR, DAYS_EN[i], Dir::Ltr, 180));
        v.push(spec(format!("dk.ar.{i}"), REGULAR, DHIKR[i].0, Dir::Rtl, 0));
        v.push(spec(format!("dk.en.{i}"), REGULAR, DHIKR[i].1, Dir::Ltr, 0));
    }
    for m in 0..12 {
        v.push(spec(format!("hm.ar.{}", m + 1), REGULAR, HIJRI_AR[m], Dir::Rtl, 0));
        v.push(spec(format!("hm.en.{}", m + 1), REGULAR, HIJRI_EN[m], Dir::Ltr, 0));
        v.push(spec(format!("gm.en.{}", m + 1), REGULAR, MONTHS_EN[m], Dir::Ltr, 0));
    }
    v.push(spec("ah.ar", REGULAR, "هـ", Dir::Rtl, 0));
    v.push(spec("ah.en", REGULAR, "AH", Dir::Ltr, 60));
    v.push(spec("am", REGULAR, "AM", Dir::Ltr, 120));
    v.push(spec("pm", REGULAR, "PM", Dir::Ltr, 120));
    v.push(spec("am.ar", REGULAR, "صباحًا", Dir::Rtl, 0));
    v.push(spec("pm.ar", REGULAR, "مساءً", Dir::Rtl, 0));
    v.push(spec("sp", REGULAR, " ", Dir::Ltr, 0));
    v.push(spec("comma", REGULAR, ",", Dir::Ltr, 0));
    v.push(spec("dot", REGULAR, "·", Dir::Ltr, 0));
    v.push(spec("pct", REGULAR, "%", Dir::Ltr, 0));
    v.push(spec("page", REGULAR, "Page", Dir::Ltr, 0));
    v.push(spec("juz", REGULAR, "Juz", Dir::Ltr, 0));
    // The reading-progress screen (quran_core::progress::face), after the
    // clock's strings so their glyphs keep their places in the file.
    for (i, day) in DAYS_TITLE.iter().enumerate() {
        v.push(spec(format!("wd.en.{i}"), REGULAR, *day, Dir::Ltr, 0));
    }
    v.push(spec("big.pct", BOLD, "%", Dir::Ltr, 0));
    v.push(spec("kh.ar", RUQAA, "الختمة", Dir::Rtl, 0));
    v.push(spec("kh.done.ar", RUQAA, "تقبّل الله", Dir::Rtl, 0));
    v.push(spec("kh.read.ar", RUQAA, "اقرأ", Dir::Rtl, 0));
    v.push(spec("hd.ar", REGULAR, HADITH_AR, Dir::Rtl, 0));
    v.push(spec("hd.en.1", REGULAR, HADITH_EN[0], Dir::Ltr, 0));
    v.push(spec("hd.en.2", REGULAR, HADITH_EN[1], Dir::Ltr, 0));
    v.push(spec("hd.src", REGULAR, HADITH_SRC, Dir::Ltr, 0));
    v
}

/// Outline commands in font units, as stored (see the format docs).
struct Recorder {
    ops: Vec<u8>,
}

impl Recorder {
    fn op(&mut self, op: u8, pts: &[(f32, f32)]) {
        self.ops.push(op);
        for &(x, y) in pts {
            self.ops.extend_from_slice(&(x.round() as i16).to_le_bytes());
            self.ops.extend_from_slice(&(y.round() as i16).to_le_bytes());
        }
    }
}

impl OutlineBuilder for Recorder {
    fn move_to(&mut self, x: f32, y: f32) {
        self.op(0, &[(x, y)]);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.op(1, &[(x, y)]);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.op(2, &[(x1, y1), (x, y)]);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.op(3, &[(x1, y1), (x2, y2), (x, y)]);
    }
    fn close(&mut self) {}
}

struct Shaped {
    key: String,
    rtl: bool,
    ascent: i16,
    descent: i16,
    advance: i32,
    /// (index into the glyph table, x, y) in font units from the run's
    /// left edge and baseline (y up).
    glyphs: Vec<(u16, i32, i16)>,
}

pub fn run(data_root: &Path, out: &Path) -> Result<()> {
    let dir = data_root.join("fonts").join("clock");
    fs::create_dir_all(&dir)?;
    let agent = fetch::agent();
    let mut blobs = Vec::new();
    for (name, url) in FONTS {
        let path = dir.join(name);
        fetch::download_if_missing(&agent, url, &path, name)?;
        blobs.push(fs::read(&path)?);
    }
    for (name, url) in LICENSES {
        fetch::download_if_missing(&agent, url, &dir.join(name), name)?;
    }
    let shapers: Vec<Shaper> = blobs.iter().map(|b| Shaper::new(b)).collect::<Result<_>>()?;
    let faces: Vec<Face> = blobs.iter().map(|b| Face::parse(b, 0).context("ttf-parser")).collect::<Result<_>>()?;
    for (f, (name, _)) in faces.iter().zip(FONTS) {
        if f.units_per_em() != UPEM {
            bail!("{name}: {} units per em; the file format assumes {UPEM}", f.units_per_em());
        }
    }

    // (font, glyph id) → index in the file's glyph table.
    let mut table: BTreeMap<(usize, u16), u16> = BTreeMap::new();
    let mut order: Vec<(usize, u16)> = Vec::new();
    let mut shaped = Vec::new();
    for s in specs() {
        let glyphs: Vec<ShapedGlyph> = match s.dir {
            Dir::Ltr => shapers[s.font].shape_ltr(&s.text),
            Dir::Rtl => shapers[s.font].shape_rtl(&s.text),
        };
        if glyphs.iter().any(|g| g.glyph_id == 0) {
            bail!("{}: {:?} has a glyph the font lacks", s.key, s.text);
        }
        let face = &faces[s.font];
        let mut pen = 0i32;
        let mut out = Vec::new();
        for (i, g) in glyphs.iter().enumerate() {
            let gid = g.glyph_id as u16;
            let idx = *table.entry((s.font, gid)).or_insert_with(|| {
                order.push((s.font, gid));
                (order.len() - 1) as u16
            });
            out.push((idx, pen + g.x_offset, g.y_offset as i16));
            pen += g.x_advance;
            if i + 1 < glyphs.len() {
                pen += s.tracking;
            }
        }
        shaped.push(Shaped {
            key: s.key,
            rtl: s.dir == Dir::Rtl,
            ascent: face.ascender(),
            descent: face.descender(),
            advance: pen,
            glyphs: out,
        });
    }

    // Glyph outlines.
    let mut index = Vec::new();
    let mut data = Vec::new();
    for &(font, gid) in &order {
        let face = &faces[font];
        let mut rec = Recorder { ops: Vec::new() };
        let bbox = face.outline_glyph(GlyphId(gid), &mut rec);
        let (x0, y0, x1, y1) = bbox.map(|b| (b.x_min, b.y_min, b.x_max, b.y_max)).unwrap_or((0, 0, 0, 0));
        if rec.ops.len() > u16::MAX as usize {
            bail!("glyph {gid} of font {font} is too complex");
        }
        index.push((data.len() as u32, rec.ops.len() as u16, [x0, y0, x1, y1]));
        data.extend_from_slice(&rec.ops);
    }

    // Assemble: header, glyph index, glyph data, string index, strings.
    const HEADER: usize = 16;
    const GLYPH_REC: usize = 16;
    let glyph_data_off = HEADER + index.len() * GLYPH_REC;
    let strings_off = glyph_data_off + data.len();
    let mut strings = Vec::new();
    let mut string_index = Vec::new();
    let strings_data_off = strings_off + shaped.len() * 4;
    for s in &shaped {
        string_index.push((strings_data_off + strings.len()) as u32);
        let key = s.key.as_bytes();
        strings.push(key.len() as u8);
        strings.extend_from_slice(key);
        strings.push(s.rtl as u8);
        strings.extend_from_slice(&s.ascent.to_le_bytes());
        strings.extend_from_slice(&s.descent.to_le_bytes());
        strings.extend_from_slice(&s.advance.to_le_bytes());
        strings.extend_from_slice(&(s.glyphs.len() as u16).to_le_bytes());
        for &(g, x, y) in &s.glyphs {
            strings.extend_from_slice(&g.to_le_bytes());
            strings.extend_from_slice(&x.to_le_bytes());
            strings.extend_from_slice(&y.to_le_bytes());
        }
    }
    let mut file = Vec::new();
    file.extend_from_slice(b"MCLK");
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&(index.len() as u16).to_le_bytes());
    file.extend_from_slice(&(shaped.len() as u16).to_le_bytes());
    file.extend_from_slice(&UPEM.to_le_bytes());
    file.extend_from_slice(&(strings_off as u32).to_le_bytes());
    for (off, len, b) in &index {
        file.extend_from_slice(&((glyph_data_off as u32) + off).to_le_bytes());
        file.extend_from_slice(&len.to_le_bytes());
        for v in b {
            file.extend_from_slice(&v.to_le_bytes());
        }
        file.extend_from_slice(&[0, 0]);
    }
    file.extend_from_slice(&data);
    for off in &string_index {
        file.extend_from_slice(&off.to_le_bytes());
    }
    file.extend_from_slice(&strings);

    // Check the file reads back the way the device will read it.
    let assets = quran_core::clock::assets::Assets::parse(&file).context("generated clock.bin does not parse")?;
    for s in &shaped {
        let run = assets.string(&s.key).with_context(|| format!("{} missing after write", s.key))?;
        if run.advance != s.advance || run.len() != s.glyphs.len() {
            bail!("{} reads back differently", s.key);
        }
    }

    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
        // The fonts' licences travel with what was taken from them.
        fs::copy(dir.join("Amiri-OFL.txt"), parent.join("OFL-Amiri.txt"))?;
        fs::copy(dir.join("ArefRuqaa-OFL.txt"), parent.join("OFL-ArefRuqaa.txt"))?;
    }
    fs::write(out, &file)?;
    println!("{}: {} strings, {} glyphs, {} KiB", out.display(), shaped.len(), index.len(), file.len() / 1024);
    Ok(())
}
