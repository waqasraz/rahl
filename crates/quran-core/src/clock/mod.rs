//! The sleep-screen clock: the time in a pointed arch, the day, the Hijri
//! and Gregorian dates and a short dhikr inside a geometric border.
//!
//! Everything comes from [`assets`] (shaped on the PC, embedded in the
//! firmware) and [`crate::vector`] shapes, so a face draws from a [`Face`]
//! alone: no pack, no card. The caller works out the local time and the
//! dates (see `crate::time`, `crate::hijri`).
//!
//! Gray is used for the ornaments only. The time sits in [`Layout::time`],
//! a box of white paper that holds nothing else, so a device can redraw
//! just that box once a minute with a fast black-and-white update (the
//! X4's 4-tone gray needs a second, slower pass); [`planes`] therefore makes
//! the box pure black and white.

pub mod assets;

use alloc::vec::Vec;

use ab_glyph_rasterizer::Rasterizer;

use crate::canvas::Canvas;
use crate::output::{to_tones, Planes, ToneBands, ToneCurve};
use crate::vector::{self, Mode, Path};

use assets::{Assets, Run};

/// What a face shows. The caller fills it from the clock and calendars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Face {
    pub hour: u8,
    pub minute: u8,
    /// 0 = Sunday … 6 = Saturday.
    pub weekday: u8,
    pub day: u8,
    pub month: u8,
    pub year: i32,
    pub hijri_day: u8,
    pub hijri_month: u8,
    pub hijri_year: u16,
    /// 24-hour time; else 12-hour with AM / PM.
    pub h24: bool,
    /// Arabic-Indic digits for the time.
    pub arabic_digits: bool,
    pub battery: Option<u8>,
    /// The page being read, shown small at the bottom.
    pub page: Option<u16>,
}

/// The clock settings a face depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Prefs {
    pub h24: bool,
    pub arabic_digits: bool,
    /// Days added to the calculated Hijri date.
    pub hijri_adjust: i8,
}

/// The face at `utc` (Unix seconds) in time zone `tz`.
pub fn face_at(utc: i64, tz: &crate::time::Tz, p: &Prefs, battery: Option<u8>, page: Option<u16>) -> Face {
    let local = tz.local(utc);
    let (offset, _) = tz.offset_at(utc);
    let days = crate::time::days_of(utc + offset as i64);
    let h = crate::hijri::from_days_adjusted(days, p.hijri_adjust);
    Face {
        hour: local.hour,
        minute: local.minute,
        weekday: local.weekday,
        day: local.date.day,
        month: local.date.month,
        year: local.date.year,
        hijri_day: h.day,
        hijri_month: h.month,
        hijri_year: h.year,
        h24: p.h24,
        arabic_digits: p.arabic_digits,
        battery,
        page,
    }
}

/// An axis-aligned box in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

/// Edge pixels a bezel hides, as in `LayoutConfig`'s insets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Insets {
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub left: u32,
}

/// Ink levels of the face, chosen to land on the X4's tones.
pub(crate) const BLACK: u8 = 255;
/// Dark gray: the English labels and fine lines.
pub(crate) const DARK: u8 = 170;
/// Light gray: the bands behind the ornaments.
pub(crate) const LIGHT: u8 = 70;

/// The visible part of a screen and the size factor ornaments are drawn
/// at: what the border, the star lattice and the dividers need (shared by
/// the clock and the reading-progress screen).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Size factor against the X4's visible area.
    pub s: f32,
}

impl Area {
    /// A length on the X4 → pixels here.
    pub fn px(&self, v: f32) -> f32 {
        v * self.s
    }
}

/// Where everything goes for one screen size. Positions are in pixels;
/// sizes scale with the visible area so the X4 (480×800 behind a bezel)
/// and the Kobo (600×800) get the same composition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    /// Visible area.
    vx: f32,
    vy: f32,
    vw: f32,
    vh: f32,
    /// Size factor against the X4's 464×786 visible area.
    s: f32,
    cx: f32,
    /// The box the time is drawn in (white paper, nothing else).
    pub time: Rect,
}

impl Layout {
    pub fn new(width: u32, height: u32, insets: Insets) -> Layout {
        let vx = insets.left as f32;
        let vy = insets.top as f32;
        let vw = (width - insets.left - insets.right) as f32;
        let vh = (height - insets.top - insets.bottom) as f32;
        let s = (vw / 464.0).min(vh / 786.0);
        let cx = vx + vw / 2.0;
        let mut l = Layout { width, height, vx, vy, vw, vh, s, cx, time: Rect::default() };
        let (a, _, _) = l.arch();
        let top = l.y(TIME_BASE) - l.px(TIME_EM) * 0.78;
        let bottom = l.y(AMPM_BASE) + l.px(6.0);
        // The arch's inner edge, less a margin, bounds the box sideways.
        let half = a - l.px(ARCH_RIM + 8.0);
        l.time = Rect { x: (cx - half) as i32, y: top as i32, w: (2.0 * half) as i32, h: (bottom - top) as i32 };
        l
    }

    /// A length on the X4 → pixels here.
    fn px(&self, v: f32) -> f32 {
        v * self.s
    }

    /// A y position designed on the X4 (0 = top of the visible area, 786
    /// = bottom) → pixels here, spreading extra height evenly.
    fn y(&self, v: f32) -> f32 {
        self.vy + v * self.vh / 786.0
    }

    /// Outer half-width, springing line and base of the arch.
    fn arch(&self) -> (f32, f32, f32) {
        (self.px(178.0).min(self.vw / 2.0 - self.px(46.0)), self.y(ARCH_SPRING), self.y(ARCH_BASE))
    }

    fn area(&self) -> Area {
        Area { x: self.vx, y: self.vy, w: self.vw, h: self.vh, s: self.s }
    }
}

// Vertical positions on the X4's visible area (see Layout::y).
const ARCH_SPRING: f32 = 262.0;
const ARCH_BASE: f32 = 452.0;
const DAY_AR_BASE: f32 = 164.0;
const DAY_EN_BASE: f32 = 196.0;
const TIME_BASE: f32 = 352.0;
const TIME_EM: f32 = 150.0;
const AMPM_BASE: f32 = 398.0;
const DIVIDER: f32 = 482.0;
const HIJRI_AR_BASE: f32 = 540.0;
const HIJRI_EN_BASE: f32 = 574.0;
const GREG_BASE: f32 = 604.0;
const DHIKR_AR_BASE: f32 = 664.0;
const DHIKR_EN_BASE: f32 = 704.0;
const FOOTER_BASE: f32 = 744.0;
/// Width of the arch's rim (outer rule + band + inner rule), X4 pixels.
const ARCH_RIM: f32 = 12.0;

/// Text drawing over the assets.
pub(crate) struct Pen<'a> {
    pub a: &'a Assets<'a>,
    r: Rasterizer,
}

impl<'a> Pen<'a> {
    pub fn new(a: &'a Assets<'a>) -> Self {
        Pen { a, r: Rasterizer::new(1, 1) }
    }

    pub fn run(&self, key: &str) -> Option<Run<'a>> {
        self.a.string(key)
    }

    /// Runs named by `keys`, skipping any the assets lack.
    pub fn runs(&self, keys: &[&str]) -> Vec<Run<'a>> {
        keys.iter().filter_map(|k| self.run(k)).collect()
    }

    /// Digits of `n` (at least `min` of them) from the `prefix.N` strings.
    pub fn number(&self, prefix: &str, n: u32, min: usize) -> Vec<Run<'a>> {
        let mut digits: Vec<u8> = Vec::new();
        let mut v = n;
        loop {
            digits.push((v % 10) as u8);
            v /= 10;
            if v == 0 && digits.len() >= min {
                break;
            }
        }
        digits.reverse();
        let mut key = alloc::string::String::new();
        digits
            .iter()
            .filter_map(|d| {
                key.clear();
                key.push_str(prefix);
                key.push('.');
                key.push((b'0' + d) as char);
                self.run(&key)
            })
            .collect()
    }

    /// Width of `runs` in ems, with `gap` ems between them.
    pub fn width(&self, runs: &[Run<'_>], gap: f32) -> f32 {
        let upem = self.a.units_per_em();
        let total: i32 = runs.iter().map(|r| r.advance).sum();
        total as f32 / upem + gap * runs.len().saturating_sub(1) as f32
    }

    /// Draw `runs` in visual order, centred on `cx`, `em` px per em, with
    /// `gap` ems between runs. Returns the left and right edges.
    #[allow(clippy::too_many_arguments)]
    pub fn centred(&mut self, canvas: &mut Canvas, runs: &[Run<'_>], em: f32, gap: f32, cx: f32, baseline: f32, ink: u8) -> (f32, f32) {
        let w = self.width(runs, gap) * em;
        let mut x = cx - w / 2.0;
        let left = x;
        let upem = self.a.units_per_em();
        for run in runs {
            self.a.draw_run(&mut self.r, canvas, run, em, x, baseline, ink);
            x += run.advance as f32 / upem * em + gap * em;
        }
        (left, left + w)
    }

    /// Draw `runs` starting at `x` (left edge).
    #[allow(clippy::too_many_arguments)]
    pub fn left(&mut self, canvas: &mut Canvas, runs: &[Run<'_>], em: f32, gap: f32, x: f32, baseline: f32, ink: u8) -> f32 {
        let upem = self.a.units_per_em();
        let mut x = x;
        for run in runs {
            self.a.draw_run(&mut self.r, canvas, run, em, x, baseline, ink);
            x += run.advance as f32 / upem * em + gap * em;
        }
        x
    }
}

/// The hour as shown: 0–23, or 1–12.
fn shown_hour(f: &Face) -> u8 {
    if f.h24 {
        f.hour
    } else {
        match f.hour % 12 {
            0 => 12,
            h => h,
        }
    }
}

/// Draw the time and AM / PM into the layout's time box (which is cleared
/// to paper first).
pub fn draw_time(canvas: &mut Canvas, a: &Assets<'_>, f: &Face, l: &Layout) {
    let t = l.time;
    canvas.fill_rect(t.x, t.y, t.w, t.h, 0);
    let mut pen = Pen::new(a);
    let digits = if f.arabic_digits { "bigar" } else { "big" };
    let mut runs = pen.number(digits, shown_hour(f) as u32, if f.h24 { 2 } else { 1 });
    runs.extend(pen.run("big.colon"));
    runs.extend(pen.number(digits, f.minute as u32, 2));
    let mut em = l.px(TIME_EM);
    // Never wider than the box (a wide 12:00 in a narrow arch).
    let w = pen.width(&runs, 0.02);
    if w * em > t.w as f32 {
        em = t.w as f32 / w;
    }
    pen.centred(canvas, &runs, em, 0.02, l.cx, l.y(TIME_BASE), BLACK);
    if !f.h24 {
        let key = match (f.hour < 12, f.arabic_digits) {
            (true, false) => "am",
            (false, false) => "pm",
            (true, true) => "am.ar",
            (false, true) => "pm.ar",
        };
        let runs = pen.runs(&[key]);
        let em = l.px(if f.arabic_digits { 24.0 } else { 18.0 });
        pen.centred(canvas, &runs, em, 0.0, l.cx, l.y(AMPM_BASE), BLACK);
    }
}

/// Draw the whole face onto a cleared canvas of the layout's size.
pub fn draw(canvas: &mut Canvas, a: &Assets<'_>, f: &Face, l: &Layout) {
    border(canvas, &l.area());
    arch(canvas, l);
    let mut pen = Pen::new(a);
    let wd = f.weekday.min(6);
    let key = |p: &str, n: u32| {
        let mut k = alloc::string::String::from(p);
        k.push('.');
        let _ = core::fmt::write(&mut k, format_args!("{n}"));
        k
    };

    // Inside the arch: the day in Ruqaa, then in English capitals.
    let (aw, spring, _) = l.arch();
    let apex = spring - arch_rise(aw);
    vector::star8(l.cx, apex + l.px(42.0), l.px(13.0), core::f32::consts::PI / 8.0).fill(canvas, DARK, Mode::Over);
    vector::star8_ring(canvas, l.cx, apex + l.px(42.0), l.px(13.0), l.px(1.6), core::f32::consts::PI / 8.0, BLACK);
    let day = pen.runs(&[&key("day.ar", wd as u32)]);
    pen.centred(canvas, &day, l.px(54.0), 0.0, l.cx, l.y(DAY_AR_BASE), BLACK);
    let day_en = pen.runs(&[&key("day.en", wd as u32)]);
    pen.centred(canvas, &day_en, l.px(14.0), 0.0, l.cx, l.y(DAY_EN_BASE), DARK);

    draw_time(canvas, a, f, l);

    // Below the arch: a divider, the Hijri date in Arabic and English, the
    // Gregorian date.
    divider(canvas, &l.area(), l.cx, l.y(DIVIDER), l.px(120.0));
    let mut hijri_ar: Vec<Run<'_>> = Vec::new();
    hijri_ar.extend(pen.runs(&["ah.ar"]));
    hijri_ar.extend(pen.number("numar", f.hijri_year as u32, 1));
    hijri_ar.extend(pen.runs(&[&key("hm.ar", f.hijri_month as u32)]));
    hijri_ar.extend(pen.number("numar", f.hijri_day as u32, 1));
    // Visual order, right to left: day, month, year, AH. The year's digits
    // stay together; the other gaps are word spaces.
    let em = l.px(38.0);
    let gaps = [0.18, 0.3, 0.3];
    draw_spaced(&mut pen, canvas, &hijri_ar, &groups(&hijri_ar, f.hijri_year as u32, f.hijri_day as u32), &gaps, em, l.cx, l.y(HIJRI_AR_BASE), BLACK);

    let mut hijri_en = pen.number("num", f.hijri_day as u32, 1);
    let n_day = hijri_en.len();
    hijri_en.extend(pen.runs(&[&key("hm.en", f.hijri_month as u32)]));
    let n_year = pen.number("num", f.hijri_year as u32, 1);
    let year_len = n_year.len();
    hijri_en.extend(n_year);
    hijri_en.extend(pen.runs(&["ah.en"]));
    let groups_en = [n_day, 1, year_len, 1];
    draw_spaced(&mut pen, canvas, &hijri_en, &groups_en, &[0.25, 0.25, 0.25], l.px(19.0), l.cx, l.y(HIJRI_EN_BASE), BLACK);

    let mut greg = pen.number("num", f.day as u32, 1);
    let n_day = greg.len();
    greg.extend(pen.runs(&[&key("gm.en", f.month as u32)]));
    let year = pen.number("num", f.year.max(0) as u32, 1);
    let year_len = year.len();
    greg.extend(year);
    draw_spaced(&mut pen, canvas, &greg, &[n_day, 1, year_len], &[0.25, 0.25], l.px(19.0), l.cx, l.y(GREG_BASE), DARK);

    // The day's dhikr, flanked by small stars.
    let dk = pen.runs(&[&key("dk.ar", wd as u32)]);
    let (x0, x1) = pen.centred(canvas, &dk, l.px(27.0), 0.0, l.cx, l.y(DHIKR_AR_BASE), BLACK);
    let sy = l.y(DHIKR_AR_BASE) - l.px(9.0);
    for x in [x0 - l.px(18.0), x1 + l.px(18.0)] {
        vector::star8(x, sy, l.px(5.5), 0.0).fill(canvas, DARK, Mode::Over);
    }
    let dk_en = pen.runs(&[&key("dk.en", wd as u32)]);
    pen.centred(canvas, &dk_en, l.px(13.5), 0.0, l.cx, l.y(DHIKR_EN_BASE), DARK);

    footer(&mut pen, canvas, f, l);
}

/// Split a run list into its words: lengths of each group of runs that sit
/// together (a number's digits), in the order `runs` holds them.
fn groups(runs: &[Run<'_>], year: u32, day: u32) -> Vec<usize> {
    let digits = |n: u32| if n >= 1000 { 4 } else if n >= 100 { 3 } else if n >= 10 { 2 } else { 1 };
    let v = alloc::vec![1, digits(year), 1, digits(day)];
    debug_assert_eq!(v.iter().sum::<usize>(), runs.len());
    v
}

/// Draw runs centred, with `gaps[i]` ems between group i and group i+1 and
/// no space inside a group.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_spaced(pen: &mut Pen<'_>, canvas: &mut Canvas, runs: &[Run<'_>], groups: &[usize], gaps: &[f32], em: f32, cx: f32, baseline: f32, ink: u8) {
    if groups.iter().sum::<usize>() != runs.len() {
        // Some string is missing from the assets: draw what there is.
        pen.centred(canvas, runs, em, 0.25, cx, baseline, ink);
        return;
    }
    let upem = pen.a.units_per_em();
    let width: f32 = runs.iter().map(|r| r.advance as f32 / upem * em).sum::<f32>() + gaps.iter().take(groups.len().saturating_sub(1)).sum::<f32>() * em;
    let mut x = cx - width / 2.0;
    let mut i = 0;
    for (g, &n) in groups.iter().enumerate() {
        x = pen.left(canvas, &runs[i..i + n], em, 0.0, x, baseline, ink);
        i += n;
        if let Some(gap) = gaps.get(g) {
            x += gap * em;
        }
    }
}

/// Battery on the left, the page being read on the right.
fn footer(pen: &mut Pen<'_>, canvas: &mut Canvas, f: &Face, l: &Layout) {
    let base = l.y(FOOTER_BASE);
    let em = l.px(14.0);
    let inner_l = l.vx + l.px(46.0);
    let inner_r = l.vx + l.vw - l.px(46.0);
    if let Some(pct) = f.battery {
        // A battery outline with a fill to its level.
        let (bw, bh) = (l.px(26.0), l.px(12.0));
        let (bx, by) = (inner_l, base - bh);
        let mut p = Path::rect(bx, by, bw, bh);
        p.fill(canvas, DARK, Mode::Over);
        p = Path::rect(bx + l.px(1.5), by + l.px(1.5), bw - l.px(3.0), bh - l.px(3.0));
        p.fill(canvas, 0, Mode::Over);
        Path::rect(bx + bw, by + bh * 0.3, l.px(2.5), bh * 0.4).fill(canvas, DARK, Mode::Over);
        let fill = (bw - l.px(5.0)) * pct.min(100) as f32 / 100.0;
        Path::rect(bx + l.px(2.5), by + l.px(2.5), fill, bh - l.px(5.0)).fill(canvas, DARK, Mode::Over);
        let mut runs = pen.number("num", pct.min(100) as u32, 1);
        runs.extend(pen.run("pct"));
        pen.left(canvas, &runs, em, 0.0, bx + bw + l.px(9.0), base, DARK);
    }
    if let Some(page) = f.page {
        let mut runs = pen.runs(&["page"]);
        let label = runs.len();
        runs.extend(pen.number("num", page as u32, 1));
        let w = pen.width(&runs, 0.0) * em + 0.25 * em;
        let x = inner_r - w;
        let x = pen.left(canvas, &runs[..label], em, 0.0, x, base, DARK) + 0.25 * em;
        pen.left(canvas, &runs[label..], em, 0.0, x, base, DARK);
    }
}

/// Rise of the pointed arch above its springing line for half-width `a`
/// (two arcs of radius 1.15·a; see [`arch_path`]).
fn arch_rise(a: f32) -> f32 {
    let r = 1.15 * a;
    let c = (a - r) / r;
    r * libm::sqrtf(1.0 - c * c)
}

/// A pointed arch, half-width `a` around `cx`: straight sides from `base`
/// up to `spring`, then two arcs meeting at the apex.
fn arch_path(cx: f32, a: f32, spring: f32, base: f32) -> Path {
    let r = 1.15 * a;
    let alpha = libm::acosf((a - r) / r);
    let two_pi = 2.0 * core::f32::consts::PI;
    let mut p = Path::new();
    p.move_to(cx - a, base);
    p.line_to(cx - a, spring);
    // Left arc: centre right of the left side, from pointing left up to the apex.
    p.arc(cx - a + r, spring, r, core::f32::consts::PI, two_pi - alpha);
    // Right arc: from the apex down to the right side.
    p.arc(cx + a - r, spring, r, core::f32::consts::PI + alpha, two_pi);
    p.line_to(cx + a, base);
    p.close();
    p
}

/// Points every `step` px along the arch's outline at half-width `a`
/// (left side up, over the apex, right side down), ends included.
fn along_arch(cx: f32, a: f32, spring: f32, base: f32, step: f32) -> Vec<(f32, f32)> {
    let r = 1.15 * a;
    let alpha = libm::acosf((a - r) / r);
    let two_pi = 2.0 * core::f32::consts::PI;
    let side = (base - spring).max(0.0);
    // Each arc runs from angle π to 2π − α about its own centre.
    let sweep = two_pi - alpha - core::f32::consts::PI;
    let arc = r * sweep;
    let total = 2.0 * (side + arc);
    let n = libm::roundf(total / step).max(2.0) as usize;
    let mut out = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let d = total * i as f32 / n as f32;
        let p = if d <= side {
            (cx - a, base - d)
        } else if d <= side + arc {
            let phi = core::f32::consts::PI + (d - side) / r;
            let (s, c) = libm::sincosf(phi);
            (cx - a + r + r * c, spring + r * s)
        } else if d <= side + 2.0 * arc {
            // Mirror of the left arc.
            let phi = two_pi - alpha - (d - side - arc) / r;
            let (s, c) = libm::sincosf(phi);
            (cx + a - r - r * c, spring + r * s)
        } else {
            (cx + a, spring + (d - side - 2.0 * arc))
        };
        out.push(p);
    }
    out
}

/// The arch: a black rule, a light band with small white stars all the
/// way round, a thin rule, white inside; a light star lattice fills the
/// spandrels above it.
fn arch(canvas: &mut Canvas, l: &Layout) {
    let (a, spring, base) = l.arch();
    let rim = l.px(ARCH_RIM);
    let rule = l.px(2.4);
    let thin = l.px(1.2);
    // The wall round the arch, from the border down to the plinth (the
    // arch, drawn next, covers the middle).
    let (bx0, by0, bx1, _) = border_inner(&l.area());
    lattice(canvas, &l.area(), (bx0, by0, bx1, base), l.cx);
    // Insetting the springing line too keeps the band an even width round
    // the curve (the arcs shrink about their own centres).
    arch_path(l.cx, a, spring, base).fill(canvas, BLACK, Mode::Over);
    arch_path(l.cx, a - rule, spring, base - rule).fill(canvas, LIGHT, Mode::Over);
    arch_path(l.cx, a - rim + thin, spring, base - rim + thin).fill(canvas, BLACK, Mode::Over);
    arch_path(l.cx, a - rim, spring, base - rim).fill(canvas, 0, Mode::Over);
    let band = rim - rule - thin;
    let mid = rule + band / 2.0;
    let r = band * 0.42;
    let pts = along_arch(l.cx, a - mid, spring, base - mid, band * 1.9);
    // The two ends sit on the plinth; leave them out.
    for &(x, y) in pts.iter().skip(1).take(pts.len().saturating_sub(2)) {
        vector::star8(x, y, r, 0.0).fill(canvas, 0, Mode::Over);
    }
    // The base of the arch: a plinth line wider than the arch.
    let w = a + l.px(16.0);
    Path::rect(l.cx - w, base, 2.0 * w, rule).fill(canvas, BLACK, Mode::Over);
    let w2 = a + l.px(8.0);
    Path::rect(l.cx - w2, base + rule + l.px(2.0), 2.0 * w2, thin).fill(canvas, BLACK, Mode::Over);
}

/// A light lattice of eight-pointed stars and small squares filling the box
/// (`x0`, `y0`, `x1`, `y1`), its columns centred on `cx` so the two sides
/// of an axis match.
pub(crate) fn lattice(canvas: &mut Canvas, a: &Area, (bx0, by0, bx1, bottom): (f32, f32, f32, f32), cx: f32) {
    let (x0, y0) = (bx0 as i32, by0 as i32);
    let (w, h) = ((bx1 - bx0) as i32, (bottom - by0) as i32);
    if w <= 0 || h <= 0 {
        return;
    }
    let mut tile = Canvas::new(w as usize, h as usize);
    let d = a.px(26.0);
    let r = d * 0.36;
    let cols = (w as f32 / d) as i32 + 2;
    let rows = (h as f32 / d) as i32 + 2;
    // Centre the lattice on the axis so both spandrels match.
    let ox = (cx - bx0) - libm::floorf((cx - bx0) / d) * d;
    for j in -1..rows {
        for i in -1..cols {
            let (x, y) = (ox + i as f32 * d, j as f32 * d);
            vector::star8(x, y, r, 0.0).fill(&mut tile, LIGHT, Mode::Over);
            let q = d * 0.13;
            let (mx, my) = (x + d / 2.0, y + d / 2.0);
            let mut p = Path::new();
            p.add_polygon(&[(mx, my - q), (mx + q, my), (mx, my + q), (mx - q, my)]);
            p.fill(&mut tile, LIGHT, Mode::Over);
        }
    }
    for ty in 0..h {
        for tx in 0..w {
            let v = tile.get(tx as usize, ty as usize);
            if v > 0 {
                let (x, y) = ((x0 + tx) as usize, (y0 + ty) as usize);
                if x < canvas.width && y < canvas.height {
                    canvas.data[y * canvas.width + x] = v;
                }
            }
        }
    }
}

/// Two short rules with an eight-pointed star between them, centred on
/// (`cx`, `y`).
pub(crate) fn divider(canvas: &mut Canvas, a: &Area, cx: f32, y: f32, half: f32) {
    let r = a.px(7.0);
    let gap = r + a.px(6.0);
    let t = a.px(1.2);
    Path::rect(cx - half, y - t / 2.0, half - gap, t).fill(canvas, DARK, Mode::Over);
    Path::rect(cx + gap, y - t / 2.0, half - gap, t).fill(canvas, DARK, Mode::Over);
    vector::star8(cx, y, r, 0.0).fill(canvas, BLACK, Mode::Over);
    vector::star8(cx, y, r * 0.45, core::f32::consts::PI / 8.0).fill(canvas, 0, Mode::Over);
    for side in [-1.0f32, 1.0] {
        Path::circle(cx + side * (half + a.px(5.0)), y, a.px(2.0)).fill(canvas, DARK, Mode::Over);
    }
}

/// Outer margin, band width and rule widths of the border.
fn border_parts(a: &Area) -> (f32, f32, f32, f32) {
    (a.px(10.0), a.px(18.0), a.px(2.4), a.px(1.2))
}

/// The paper inside the border: (x0, y0, x1, y1).
pub(crate) fn border_inner(a: &Area) -> (f32, f32, f32, f32) {
    let (m, band, rule, thin) = border_parts(a);
    let o = m + rule + band + thin;
    (a.x + o, a.y + o, a.x + a.w - o, a.y + a.h - o)
}

/// The border: a black rule, a light band carrying a chain of white
/// eight-pointed stars, a thin rule; a star rosette in each corner.
pub(crate) fn border(canvas: &mut Canvas, l: &Area) {
    let (m, band, rule, thin) = border_parts(l);
    let (x0, y0) = (l.x + m, l.y + m);
    let (w, h) = (l.w - 2.0 * m, l.h - 2.0 * m);
    // Screen-sized: filled directly, not through the rasterizer (see fill_rect).
    vector::fill_rect(canvas, x0, y0, w, h, BLACK, Mode::Over);
    vector::fill_rect(canvas, x0 + rule, y0 + rule, w - 2.0 * rule, h - 2.0 * rule, LIGHT, Mode::Over);
    let inner = rule + band;
    vector::fill_rect(canvas, x0 + inner, y0 + inner, w - 2.0 * inner, h - 2.0 * inner, BLACK, Mode::Over);
    vector::fill_rect(canvas, x0 + inner + thin, y0 + inner + thin, w - 2.0 * (inner + thin), h - 2.0 * (inner + thin), 0, Mode::Over);

    // Star chain along the band's centre line, spaced to meet the corners.
    let mid = rule + band / 2.0;
    let r = band * 0.38;
    let cell = band + rule;
    let chain = |canvas: &mut Canvas, ax: f32, ay: f32, bx: f32, by: f32| {
        let len = libm::sqrtf((bx - ax) * (bx - ax) + (by - ay) * (by - ay));
        let n = libm::roundf(len / (band * 1.7)).max(1.0) as usize;
        for i in 0..=n {
            let t = i as f32 / n as f32;
            let (x, y) = (ax + (bx - ax) * t, ay + (by - ay) * t);
            vector::star8(x, y, r, 0.0).fill(canvas, 0, Mode::Over);
            Path::circle(x, y, r * 0.3).fill(canvas, DARK, Mode::Over);
        }
    };
    let (ax, ay, bx, by) = (x0 + mid, y0 + mid, x0 + w - mid, y0 + h - mid);
    chain(canvas, ax + cell, ay, bx - cell, ay);
    chain(canvas, ax + cell, by, bx - cell, by);
    chain(canvas, ax, ay + cell, ax, by - cell);
    chain(canvas, bx, ay + cell, bx, by - cell);
    // Corner rosettes: a black star with a white star and a dark centre.
    for (x, y) in [(ax, ay), (bx, ay), (ax, by), (bx, by)] {
        let rr = band * 0.95;
        vector::star8(x, y, rr, core::f32::consts::PI / 8.0).fill(canvas, BLACK, Mode::Over);
        vector::star8(x, y, rr - l.px(3.0), core::f32::consts::PI / 8.0).fill(canvas, 0, Mode::Over);
        vector::star8(x, y, rr * 0.55, 0.0).fill(canvas, DARK, Mode::Over);
        Path::circle(x, y, rr * 0.16).fill(canvas, 0, Mode::Over);
    }
}

/// The B/W base plane of a canvas holding only the time box (as
/// [`draw_time`] leaves it): packed 1 bpp, MSB first, 1 = white, black
/// where [`planes`] would make it black. Only the box is looked at, which
/// is what keeps a minute update cheap.
pub fn time_bits(canvas: &Canvas, l: &Layout) -> Vec<u8> {
    let (w, h) = (canvas.width, canvas.height);
    let stride = w.div_ceil(8);
    let mut bits = alloc::vec![0xFFu8; stride * h];
    let ink = ToneCurve::default().lut();
    let t = l.time;
    for y in t.y.max(0)..(t.y + t.h).min(h as i32) {
        let row = y as usize * w;
        for x in t.x.max(0)..(t.x + t.w).min(w as i32) {
            if ink[canvas.data[row + x as usize] as usize] >= 128 {
                bits[y as usize * stride + x as usize / 8] &= !(0x80u8 >> (x % 8));
            }
        }
    }
    bits
}

/// 16-level luminance for a face (the Kobo's panel), with the time box in
/// black and white so a minute update can use the fast two-level waveform.
pub fn to_gray16(canvas: &Canvas, l: &Layout) -> Vec<u8> {
    let curve = ToneCurve::default();
    let mut lum = crate::output::to_gray(canvas, &curve, 16);
    let ink = curve.lut();
    let t = l.time;
    let w = canvas.width;
    for y in t.y.max(0)..(t.y + t.h).min(canvas.height as i32) {
        for x in t.x.max(0)..(t.x + t.w).min(w as i32) {
            let i = y as usize * w + x as usize;
            lum[i] = if ink[canvas.data[i] as usize] >= 128 { 0 } else { 255 };
        }
    }
    lum
}

/// X4 panel planes for a face: the usual 4-tone bands, but the time box
/// thresholded to black and white so a minute update needs no gray pass.
pub fn planes(canvas: &Canvas, l: &Layout) -> Planes {
    let curve = ToneCurve::default();
    let mut tones = to_tones(canvas, &curve, &ToneBands::default());
    let ink = curve.lut();
    let t = l.time;
    let w = canvas.width;
    for y in t.y.max(0)..(t.y + t.h).min(canvas.height as i32) {
        for x in t.x.max(0)..(t.x + t.w).min(w as i32) {
            let i = y as usize * w + x as usize;
            tones[i] = if ink[canvas.data[i] as usize] >= 128 { 3 } else { 0 };
        }
    }
    Planes::from_tones(w, canvas.height, &tones)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face() -> Face {
        Face {
            hour: 22,
            minute: 42,
            weekday: 5,
            day: 30,
            month: 10,
            year: 2026,
            hijri_day: 19,
            hijri_month: 5,
            hijri_year: 1448,
            h24: false,
            arabic_digits: false,
            battery: Some(82),
            page: Some(453),
        }
    }

    #[test]
    fn draws_at_both_sizes() {
        let a = assets::embedded().expect("clock.bin");
        for (w, h, insets) in [(480u32, 800u32, Insets { top: 10, right: 8, bottom: 4, left: 8 }), (600, 800, Insets::default())] {
            let l = Layout::new(w, h, insets);
            let mut c = Canvas::new(w as usize, h as usize);
            draw(&mut c, &a, &face(), &l);
            assert!(c.data.iter().filter(|&&v| v > 200).count() > 10_000, "{w}x{h} has ink");
            // Nothing is drawn under the bezel.
            for y in 0..insets.top as usize {
                assert!((0..w as usize).all(|x| c.get(x, y) == 0), "row {y} is under the bezel");
            }
            // The time box holds only the time: no gray paper inside.
            let t = l.time;
            assert!(t.w > 200 && t.h > 80, "{t:?}");
            let p = planes(&c, &l);
            let tones = p.tones();
            for y in t.y..t.y + t.h {
                for x in t.x..t.x + t.w {
                    let tone = tones[y as usize * w as usize + x as usize];
                    assert!(tone == 0 || tone == 3, "gray at {x},{y} inside the time box");
                }
            }
        }
    }

    #[test]
    fn redrawing_the_time_changes_only_the_box() {
        let a = assets::embedded().expect("clock.bin");
        let l = Layout::new(480, 800, Insets::default());
        let mut c = Canvas::new(480, 800);
        draw(&mut c, &a, &face(), &l);
        let before = c.clone();
        let mut f = face();
        f.minute = 43;
        draw_time(&mut c, &a, &f, &l);
        let mut changed = 0;
        for y in 0..800 {
            for x in 0..480 {
                if c.get(x, y) != before.get(x, y) {
                    assert!(l.time.contains(x as i32, y as i32), "{x},{y} changed outside the time box");
                    changed += 1;
                }
            }
        }
        assert!(changed > 100);
        // A full redraw at 22:43 equals the partial one.
        let mut full = Canvas::new(480, 800);
        draw(&mut full, &a, &f, &l);
        assert_eq!(full, c);
    }

    #[test]
    fn time_bits_match_the_planes() {
        let a = assets::embedded().expect("clock.bin");
        let l = Layout::new(480, 800, Insets::default());
        let mut c = Canvas::new(480, 800);
        draw_time(&mut c, &a, &face(), &l);
        assert_eq!(time_bits(&c, &l), planes(&c, &l).base);
    }

    #[test]
    fn hours() {
        let mut f = face();
        for (h, h12) in [(0, 12), (1, 1), (11, 11), (12, 12), (13, 1), (23, 11)] {
            f.hour = h;
            assert_eq!(shown_hour(&f), h12);
        }
        f.h24 = true;
        f.hour = 0;
        assert_eq!(shown_hour(&f), 0);
    }
}
